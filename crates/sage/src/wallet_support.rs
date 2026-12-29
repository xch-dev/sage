//! What each endpoint does for each kind of wallet. This is what the API's documentation says, and
//! it's also what's enforced before an endpoint does anything.

use sage_wallet::{VaultStatus, WalletError, WalletKind};

use crate::{Error, Result, Sage};

/// What the open wallet is, as far as endpoints are concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletAccess {
    /// A wallet with its seed phrase or secret key.
    SeedPhrase,
    /// A wallet whose secret key is somewhere else.
    PublicKey,
    /// A vault that Sage has enough custody keys for.
    Vault,
    /// A vault whose custody keys are somewhere else.
    ViewOnlyVault,
    /// A list of addresses.
    Watch,
}

/// Why an endpoint doesn't work for a kind of wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    WatchOnly,
    PublicKeyOnly,
    ViewOnlyVault,
    NotVault,
    NoPublicKeys,
}

impl Refusal {
    fn error(self) -> Error {
        match self {
            Self::WatchOnly => WalletError::WatchOnly.into(),
            Self::PublicKeyOnly => Error::NoSigningKey,
            Self::ViewOnlyVault => WalletError::ViewOnlyVault.into(),
            Self::NotVault => WalletError::NotVault.into(),
            Self::NoPublicKeys => Error::VaultPublicKeys,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::WatchOnly => "it only has addresses, and can't sign",
            Self::PublicKeyOnly => "its secret key isn't in Sage",
            Self::ViewOnlyVault => "its custody keys aren't in Sage",
            Self::NotVault => "it isn't a vault",
            Self::NoPublicKeys => "a vault's addresses don't have public keys",
        }
    }
}

/// What an endpoint does for one kind of wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Works,
    /// It works, but differently than for most wallets, or not with every request.
    Differs(&'static str),
    Refused(Refusal),
}

use Support::{Differs, Refused, Works};

/// A row of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointSupport {
    /// It doesn't use the open wallet.
    Global,
    /// It works the same for all wallets.
    All,
    PerWallet {
        seed_phrase: Support,
        public_key: Support,
        vault: Support,
        view_only_vault: Support,
        watch: Support,
    },
}

const UNSIGNED: Support =
    Differs("creates transactions, but can't sign them, so `auto_submit` is refused");

const RECOVERY_PAUSES: Support = Differs(
    "signs as the vault, with its custody keys. Refused while a recovery is running, or if the \
     vault hasn't been synced",
);

/// Endpoints that create a transaction which can be signed later.
const SPEND: EndpointSupport = EndpointSupport::PerWallet {
    seed_phrase: Works,
    public_key: UNSIGNED,
    vault: RECOVERY_PAUSES,
    view_only_vault: Refused(Refusal::ViewOnlyVault),
    watch: Refused(Refusal::WatchOnly),
};

/// Endpoints that always sign.
const SIGN: EndpointSupport = EndpointSupport::PerWallet {
    seed_phrase: Works,
    public_key: Refused(Refusal::PublicKeyOnly),
    vault: RECOVERY_PAUSES,
    view_only_vault: Refused(Refusal::ViewOnlyVault),
    watch: Refused(Refusal::WatchOnly),
};

/// Endpoints about how the open vault is set up, which work without its keys.
const VAULT: EndpointSupport = EndpointSupport::PerWallet {
    seed_phrase: Refused(Refusal::NotVault),
    public_key: Refused(Refusal::NotVault),
    vault: Works,
    view_only_vault: Works,
    watch: Refused(Refusal::NotVault),
};

/// The same as [`EndpointSupport::PerWallet`], for when only vaults and watch wallets differ.
const fn differs(vault: &'static str, watch: Support) -> EndpointSupport {
    EndpointSupport::PerWallet {
        seed_phrase: Works,
        public_key: Works,
        vault: Differs(vault),
        view_only_vault: Differs(vault),
        watch,
    }
}

/// The row of an endpoint, or `None` if it's missing from the table. There's a test which makes sure
/// that none of them are.
pub fn endpoint_support(endpoint: &str) -> Option<EndpointSupport> {
    Some(match endpoint {
        "login"
        | "logout"
        | "resync"
        | "generate_mnemonic"
        | "import_wallet"
        | "import_watch_wallet"
        | "find_vaults"
        | "get_vault_payers"
        | "create_vault"
        | "import_vault"
        | "delete_wallet"
        | "delete_database"
        | "rename_wallet"
        | "set_wallet_emoji"
        | "get_wallet"
        | "get_wallets"
        | "get_key"
        | "get_keys"
        | "add_key"
        | "delete_key"
        | "get_version"
        | "resolve_handle"
        | "get_contacts"
        | "get_contact"
        | "add_contact"
        | "update_contact"
        | "delete_contact"
        | "export_contacts"
        | "import_contacts"
        | "get_peers"
        | "remove_peer"
        | "add_peer"
        | "set_discover_peers"
        | "set_mempool_discovery"
        | "set_target_peers"
        | "get_user_themes"
        | "get_user_theme"
        | "save_user_theme"
        | "delete_user_theme"
        | "get_selected_theme"
        | "set_selected_theme"
        | "get_networks"
        | "get_network"
        | "set_network"
        | "set_splash_node_url"
        | "set_delta_sync"
        | "set_delta_sync_override"
        | "get_xch_usd_price"
        | "get_fee_rate"
        | "combine_offers" => EndpointSupport::Global,

        "get_database_stats"
        | "perform_database_maintenance"
        | "check_address"
        | "get_handle"
        | "get_handles"
        | "lookup_address_handles"
        | "lookup_address_contacts"
        | "get_are_coins_spendable"
        | "get_spendable_coin_count"
        | "get_coins_by_ids"
        | "get_coins"
        | "get_cats"
        | "get_all_cats"
        | "get_token"
        | "get_token_names"
        | "get_dids"
        | "get_minter_did_ids"
        | "get_options"
        | "get_option"
        | "get_pending_transactions"
        | "get_transaction"
        | "get_transactions"
        | "get_nft_collections"
        | "get_nft_collection"
        | "get_nfts"
        | "get_nft"
        | "get_nft_icon"
        | "get_nft_thumbnail"
        | "get_nft_metadata_updater"
        | "get_nft_data"
        | "make_offer_royalties"
        | "view_coin_spends"
        | "submit_transaction"
        | "send_transaction_immediately"
        | "view_offer"
        | "import_offer"
        | "get_offers"
        | "get_offers_for_asset"
        | "get_offer"
        | "submit_offer_to_splash"
        | "delete_offer"
        | "resync_cat"
        | "update_cat"
        | "update_did"
        | "update_option"
        | "update_nft"
        | "update_nft_collection"
        | "redownload_nft"
        | "is_asset_owned"
        | "filter_unlocked_coins" => EndpointSupport::All,

        "send_xch" | "bulk_send_xch" | "combine" | "split" | "auto_combine_xch"
        | "auto_combine_cat" | "issue_cat" | "send_cat" | "bulk_send_cat" | "multi_send"
        | "create_did" | "bulk_mint_nfts" | "transfer_nfts" | "add_nft_uri"
        | "assign_nfts_to_did" | "transfer_dids" | "normalize_dids" | "mint_option"
        | "transfer_options" | "exercise_options" | "cancel_options" | "finalize_clawback"
        | "claim_clawback" | "create_transaction" | "cancel_offer" | "cancel_offers" => SPEND,

        "make_offer"
        | "make_offer_with_royalties"
        | "make_partial_offer"
        | "make_app_partial_offer"
        | "take_offer" => SIGN,

        "sign_coin_spends" => EndpointSupport::PerWallet {
            seed_phrase: Works,
            public_key: Refused(Refusal::PublicKeyOnly),
            vault: Differs(
                "only signs a complete transaction that can be used once, that can't be added to, \
                 and that doesn't change the vault's keys",
            ),
            view_only_vault: Refused(Refusal::ViewOnlyVault),
            watch: Refused(Refusal::WatchOnly),
        },

        "sign_message_with_public_key" | "sign_message_by_address" => EndpointSupport::PerWallet {
            seed_phrase: Works,
            public_key: Refused(Refusal::PublicKeyOnly),
            vault: Refused(Refusal::NoPublicKeys),
            view_only_vault: Refused(Refusal::NoPublicKeys),
            watch: Refused(Refusal::WatchOnly),
        },

        "get_vault"
        | "raise_vault_operation_fee"
        | "cancel_vault_operation"
        | "start_vault_recovery"
        | "continue_vault_recovery"
        | "finish_vault_recovery"
        | "acknowledge_vault_recovery"
        | "add_vault_key"
        | "get_vault_recovery_kit"
        | "get_reserved_coins" => VAULT,

        "take_back_reserved_coins" | "change_vault_keys" | "stop_vault_recovery" => {
            EndpointSupport::PerWallet {
                seed_phrase: Refused(Refusal::NotVault),
                public_key: Refused(Refusal::NotVault),
                vault: Works,
                view_only_vault: Refused(Refusal::ViewOnlyVault),
                watch: Refused(Refusal::NotVault),
            }
        }

        "add_watch_addresses" | "remove_watch_addresses" => EndpointSupport::PerWallet {
            seed_phrase: Differs("refused if the fingerprint is for this kind of wallet"),
            public_key: Differs("refused if the fingerprint is for this kind of wallet"),
            vault: Differs("refused if the fingerprint is for a vault"),
            view_only_vault: Differs("refused if the fingerprint is for a vault"),
            watch: Works,
        },

        "get_wallet_address" => differs(
            "its first address, which never changes",
            Differs("the first address that it watches"),
        ),

        "get_secret_key" => differs(
            "it has no secret of its own. Its keys are separate, and have their own fingerprints",
            Differs("it has no secret"),
        ),

        "get_sync_status" => differs(
            "the unhardened index is how many addresses it has, and the hardened one is 0",
            Differs("both derivation indices are 0"),
        ),

        "get_public_keys" => differs(
            "its addresses have no public keys, so the list is empty",
            Differs("there are none"),
        ),

        "get_derivations" => differs(
            "its addresses, which don't have public keys. It has no hardened ones",
            Differs("there are none"),
        ),

        "increase_derivation_index" => EndpointSupport::PerWallet {
            seed_phrase: Works,
            public_key: Differs("hardened addresses are refused, since they need the secret key"),
            vault: Differs("adds addresses. Hardened ones are refused, since it doesn't have any"),
            view_only_vault: Differs(
                "adds addresses. Hardened ones are refused, since it doesn't have any",
            ),
            watch: Differs("refused, since it only has the addresses that it was given"),
        },

        "set_change_address" => differs(
            "refused, since its change always returns to the vault",
            Differs("has no effect, since it doesn't make change"),
        ),

        "set_network_override" => differs(
            "refused, since a vault only exists on the network that it was created on",
            Works,
        ),

        "set_transaction_expiration" => differs(
            "an expiration can't be turned off, so an hour is used instead",
            Differs("has no effect, since it can't create transactions"),
        ),

        "get_asset_coins" => differs(
            "the puzzles are those of vault coins, which the vault approves instead of a key",
            Refused(Refusal::WatchOnly),
        ),

        "get_asset_balance" => EndpointSupport::PerWallet {
            seed_phrase: Works,
            public_key: Works,
            vault: Works,
            view_only_vault: Differs("nothing is spendable"),
            watch: Differs("nothing is spendable"),
        },

        _ => return None,
    })
}

impl EndpointSupport {
    pub fn for_wallet(self, access: WalletAccess) -> Support {
        match self {
            Self::Global | Self::All => Works,
            Self::PerWallet {
                seed_phrase,
                public_key,
                vault,
                view_only_vault,
                watch,
            } => match access {
                WalletAccess::SeedPhrase => seed_phrase,
                WalletAccess::PublicKey => public_key,
                WalletAccess::Vault => vault,
                WalletAccess::ViewOnlyVault => view_only_vault,
                WalletAccess::Watch => watch,
            },
        }
    }

    /// What the documentation says about it.
    pub fn description(self) -> String {
        match self {
            Self::Global => {
                return "**Wallets**: Doesn't depend on which wallet is open.".to_string();
            }
            Self::All => {
                return "**Wallets**: Works the same for every kind of wallet.".to_string();
            }
            Self::PerWallet { .. } => {}
        }

        let rows = [
            ("Seed phrase", WalletAccess::SeedPhrase),
            ("Public key only", WalletAccess::PublicKey),
            ("Vault", WalletAccess::Vault),
            ("View-only vault", WalletAccess::ViewOnlyVault),
            ("Watch-only", WalletAccess::Watch),
        ]
        .map(|(name, access)| {
            let support = match self.for_wallet(access) {
                Works => "works".to_string(),
                Differs(how) => how.to_string(),
                Refused(refusal) => format!("refused, since {}", refusal.reason()),
            };
            format!("- {name}: {support}")
        });

        format!("**Wallets**:\n\n{}", rows.join("\n"))
    }
}

impl Sage {
    /// What the open wallet is, or `None` if there isn't one.
    pub async fn wallet_access(&self) -> Result<Option<WalletAccess>> {
        let Some(wallet) = &self.wallet else {
            return Ok(None);
        };

        // A vault's custody keys may have changed since login.
        let current;
        let kind = if matches!(wallet.kind, WalletKind::Vault { .. }) {
            current = self.wallet_kind(wallet.fingerprint)?;
            &current
        } else {
            &wallet.kind
        };
        Ok(Some(match kind {
            WalletKind::Bls { .. } if self.keychain.has_secret_key(wallet.fingerprint) => {
                WalletAccess::SeedPhrase
            }
            WalletKind::Bls { .. } => WalletAccess::PublicKey,
            WalletKind::Watch => WalletAccess::Watch,
            WalletKind::Vault { launcher_id, keys } => {
                let mut tx = wallet.db.read_tx().await?;
                let status = VaultStatus::load(&mut tx, *launcher_id).await?;

                // If the vault isn't synced, that's a better reason to refuse something than not
                // knowing which keys it has.
                let is_synced = status.history.current().is_some();

                if status.can_sign_with(keys) || (!is_synced && !keys.is_empty()) {
                    WalletAccess::Vault
                } else {
                    WalletAccess::ViewOnlyVault
                }
            }
        }))
    }

    /// Refuses an endpoint that doesn't work for the open wallet, before it does anything. Whether
    /// the wallet can really sign is checked again when it does.
    pub async fn check_wallet_support(&self, endpoint: &str) -> Result<()> {
        let support = endpoint_support(endpoint)
            .ok_or_else(|| Error::MissingWalletSupport(endpoint.to_string()))?;
        let EndpointSupport::PerWallet { .. } = support else {
            return Ok(());
        };

        // It fails by itself if it needs a wallet and none is open.
        let Some(access) = self.wallet_access().await? else {
            return Ok(());
        };

        match support.for_wallet(access) {
            Works | Differs(_) => Ok(()),
            Refused(refusal) => Err(refusal.error()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn test_every_endpoint_is_in_the_table() {
        let mut endpoints: HashMap<String, bool> =
            serde_json::from_str(include_str!("../../sage-api/endpoints.json"))
                .expect("valid endpoints");
        endpoints.extend(
            serde_json::from_str::<HashMap<String, bool>>(include_str!(
                "../../sage-api/endpoints-tauri.json"
            ))
            .expect("valid endpoints"),
        );

        let missing: Vec<&String> = endpoints
            .keys()
            .filter(|endpoint| endpoint_support(endpoint).is_none())
            .collect();

        assert!(
            missing.is_empty(),
            "decide what these do for each kind of wallet: {missing:?}"
        );
    }

    /// There's no key that a message could be signed with, whether or not Sage has the vault's keys.
    #[test]
    fn test_vaults_dont_sign_messages() {
        for endpoint in ["sign_message_by_address", "sign_message_with_public_key"] {
            let support = endpoint_support(endpoint).expect("in the table");

            for access in [WalletAccess::Vault, WalletAccess::ViewOnlyVault] {
                assert_eq!(
                    support.for_wallet(access),
                    Refused(Refusal::NoPublicKeys),
                    "{endpoint} for {access:?}"
                );
            }
        }
    }

    /// Everything that spends or signs is refused for wallets without keys.
    #[test]
    fn test_wallets_without_keys_never_sign() {
        for endpoint in [
            "send_xch",
            "bulk_send_cat",
            "create_transaction",
            "make_offer",
            "make_partial_offer",
            "make_app_partial_offer",
            "take_offer",
            "cancel_offers",
            "sign_coin_spends",
            "sign_message_by_address",
            "sign_message_with_public_key",
        ] {
            let support = endpoint_support(endpoint).expect("in the table");

            for access in [WalletAccess::Watch, WalletAccess::ViewOnlyVault] {
                assert!(
                    matches!(support.for_wallet(access), Refused(_)),
                    "{endpoint} isn't refused for {access:?}"
                );
            }
        }
    }
}
