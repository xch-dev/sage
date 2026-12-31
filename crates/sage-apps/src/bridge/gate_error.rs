use sage_auth::Refusal;
use sage_wallet_methods::WalletMethod;

use crate::{BridgeCapability, BridgeMethodCapability, BridgeMethodHandleError};

/// Reports a refusal with the codes apps know. `approved` is whether the user had approved the call.
pub(crate) fn gate_error(
    method: &dyn WalletMethod,
    refusal: Refusal,
    approved: bool,
) -> BridgeMethodHandleError {
    match refusal {
        Refusal::PermissionDenied { .. } | Refusal::CallerRevoked => BridgeMethodHandleError::new(
            "permission_denied",
            format!(
                "Permission denied for {}",
                BridgeMethodCapability::Wallet(method.operation())
                    .required()
                    .map_or(method.name(), BridgeCapability::key)
            ),
        ),
        // The gate only asks for approval in a wallet that can sign.
        Refusal::WatchOnly if approved => BridgeMethodHandleError::wallet_changed(),
        Refusal::WatchOnly => BridgeMethodHandleError::new(
            "watch_only",
            "Watch-only wallets can't create or sign transactions",
        ),
        Refusal::WalletChanged => BridgeMethodHandleError::wallet_changed(),
        Refusal::NoWallet | Refusal::WalletNotInScope if approved => {
            BridgeMethodHandleError::wallet_changed()
        }
        Refusal::NoWallet | Refusal::WalletNotInScope => BridgeMethodHandleError::new(
            "app_not_enabled_for_scope",
            "App is not enabled for the current scope",
        ),
        Refusal::ApprovalExpired => BridgeMethodHandleError::new(
            "approval_timeout",
            "Approval expired before it was resolved",
        ),
        Refusal::InvalidRequest(reason) => {
            BridgeMethodHandleError::invalid_request(format!("{}: {reason}", method.name()))
        }
        // Apps can't be paused.
        Refusal::ApprovalInvalid
        | Refusal::CallerPaused
        | Refusal::ServerStopped
        | Refusal::CallerUnavailable(_) => {
            BridgeMethodHandleError::internal_error(format!("{} failed: {refusal}", method.name()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BridgeRegistry, BridgeRegistryKind, WalletGetCoins};

    fn error(refusal: Refusal, approved: bool) -> (&'static str, String) {
        let error = gate_error(&WalletGetCoins, refusal, approved);
        (error.code, error.message)
    }

    #[test]
    fn refusals_have_the_codes_apps_know() {
        let denied = || Refusal::PermissionDenied {
            operation: "get_coins".to_string(),
        };
        assert_eq!(
            error(Refusal::WatchOnly, false),
            (
                "watch_only",
                "Watch-only wallets can't create or sign transactions".to_string()
            )
        );
        assert_eq!(error(Refusal::WatchOnly, true).0, "wallet_changed");
        for approved in [false, true] {
            assert_eq!(
                error(denied(), approved),
                (
                    "permission_denied",
                    "Permission denied for wallet.get_coins".to_string()
                )
            );
            let invalid = Refusal::InvalidRequest("why".to_string());
            assert_eq!(error(invalid, approved).0, "invalid_request");
            assert_eq!(error(Refusal::WalletChanged, approved).0, "wallet_changed");
            assert_eq!(
                error(Refusal::ApprovalExpired, approved).0,
                "approval_timeout"
            );
            assert_eq!(
                error(Refusal::ApprovalInvalid, approved).0,
                "internal_error"
            );
            assert_eq!(
                error(Refusal::CallerRevoked, approved).0,
                "permission_denied"
            );
            let unavailable = Refusal::CallerUnavailable("why".to_string());
            assert_eq!(error(unavailable, approved).0, "internal_error");
        }
        for (approved, code) in [
            (false, "app_not_enabled_for_scope"),
            (true, "wallet_changed"),
        ] {
            assert_eq!(error(Refusal::NoWallet, approved).0, code);
            assert_eq!(error(Refusal::WalletNotInScope, approved).0, code);
        }
    }

    /// What each method needed before the gate checked it.
    #[test]
    fn wallet_methods_need_the_same_capability_as_before() {
        let expected = [
            ("wallet.checkAddress", "wallet.check_address"),
            ("wallet.createOffer", "wallet.create_offer"),
            ("wallet.createPartialOffer", "wallet.create_offer"),
            ("wallet.filterUnlockedCoins", "wallet.filter_unlocked_coins"),
            ("wallet.getAssetBalance", "wallet.get_asset_balance"),
            ("wallet.getAssetCoins", "wallet.get_asset_coins"),
            ("wallet.getCoins", "wallet.get_coins"),
            ("wallet.getCoinsByIds", "wallet.get_coins_by_ids"),
            ("wallet.getContacts", "wallet.get_contacts"),
            ("wallet.getDerivations", "wallet.get_derivations"),
            ("wallet.getHandle", "wallet.resolve_handle"),
            ("wallet.getHandles", "wallet.get_handles"),
            (
                "wallet.getPendingTransactions",
                "wallet.get_pending_transactions",
            ),
            ("wallet.getPublicKeys", "wallet.get_public_keys"),
            ("wallet.getSecretKey", "wallet.get_secret_key"),
            (
                "wallet.getSpendableCoinCount",
                "wallet.get_spendable_coin_count",
            ),
            ("wallet.getSyncStatus", "wallet.get_sync_status"),
            ("wallet.getTokenNames", "wallet.get_token_names"),
            ("wallet.getTransaction", "wallet.get_transaction"),
            ("wallet.getTransactions", "wallet.get_transactions"),
            ("wallet.getVersion", "wallet.get_version"),
            ("wallet.getWallet", "wallet.get_wallet"),
            ("wallet.getXchUsdPrice", "wallet.get_xch_usd_price"),
            ("wallet.lookupAddressContacts", "wallet.get_contacts"),
            ("wallet.lookupAddressHandles", "wallet.get_handles"),
            ("wallet.resolveHandle", "wallet.resolve_handle"),
            ("wallet.sendTransaction", "wallet.send_transaction"),
            ("wallet.sendXch", "wallet.send_xch"),
            ("wallet.signCoinSpends", "wallet.sign_coin_spends"),
            ("wallet.signMessage", "wallet.sign_message"),
        ];
        let registry = BridgeRegistry::new(BridgeRegistryKind::User);
        let mut actual: Vec<_> = registry
            .iter()
            .filter(|(name, _)| name.starts_with("wallet."))
            .map(|(name, method)| {
                let capability = method.capability();
                assert!(
                    matches!(capability, BridgeMethodCapability::Wallet(_)),
                    "{name} skips the gate"
                );
                let Some(BridgeCapability::User(capability)) = capability.required() else {
                    panic!("{name} needs no user capability");
                };
                (name, capability.key())
            })
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }
}
