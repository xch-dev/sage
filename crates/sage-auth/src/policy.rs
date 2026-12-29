use std::any::Any;

// The table names a capability on every row.
#[allow(clippy::enum_glob_use)]
use crate::Capability::*;
use crate::{
    Caller, Capability, RequestFacts, filter_wallet, filter_wallets, hide_handle_history_add,
    hide_handle_history_contact, hide_handle_history_contacts, hide_handle_history_get,
    hide_handle_history_import, hide_handle_history_lookup, hide_handle_history_resolve,
    hide_handle_history_update,
};
use WalletRule::{Active, List, Target};

/// Which wallet an operation concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletRule {
    /// No wallet; works with none logged in.
    None,
    /// The logged-in wallet, which must be in scope.
    Active,
    /// The wallet the request names, or the logged-in one, which must be in scope.
    Target,
    /// Returns several wallets, filtered to those in scope.
    List,
}

#[derive(Debug, Clone, Copy)]
pub enum ApprovalRule {
    Never,
    Always,
    /// Not required if the caller holds `waiver` and `condition` accepts the request.
    Unless {
        waiver: Capability,
        condition: fn(&RequestFacts<'_>) -> bool,
    },
}

impl ApprovalRule {
    pub fn is_required(&self, caller: &Caller, request: &RequestFacts<'_>) -> bool {
        match self {
            Self::Never => false,
            Self::Always => true,
            Self::Unless { waiver, condition } => !(caller.holds(*waiver) && condition(request)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub capability: Capability,
    pub wallet: WalletRule,
    pub approval: ApprovalRule,
    /// Whether the operation needs the wallet's keys.
    pub signs: bool,
    /// Whether [`Capability::WalletPrepareTransactions`] allows it while `auto_submit` is off. Only
    /// for endpoints that then do nothing but build an unsigned transaction.
    pub preparable: bool,
    /// Returns false if the response isn't the type it expects.
    pub filter: Option<fn(&Caller, &mut dyn Any) -> bool>,
}

#[derive(Debug, Clone, Copy)]
pub enum Access {
    OwnerOnly,
    Grant(Policy),
}

impl Policy {
    const fn new(capability: Capability, wallet: WalletRule) -> Self {
        Self {
            capability,
            wallet,
            approval: ApprovalRule::Never,
            signs: false,
            preparable: false,
            filter: None,
        }
    }

    const fn approval(mut self, approval: ApprovalRule) -> Self {
        self.approval = approval;
        self
    }

    const fn signs(mut self) -> Self {
        self.signs = true;
        self
    }

    /// The endpoint must end in `Sage::transact` or `transact_with`, with no side effects before it.
    const fn preparable(mut self) -> Self {
        self.preparable = true;
        self
    }

    /// Whether the caller may run this request because it only prepares a transaction. Handles are
    /// left out: they reveal past addresses, take up space in the list of handles to check again
    /// before submitting, and may need the user to confirm a change.
    pub fn prepares(&self, caller: &Caller, request: &RequestFacts<'_>) -> bool {
        self.preparable
            && caller.holds(WalletPrepareTransactions)
            && request.auto_submit == Some(false)
            && !request.uses_handles()
    }

    const fn filter(mut self, filter: fn(&Caller, &mut dyn Any) -> bool) -> Self {
        self.filter = Some(filter);
        self
    }
}

const fn read(capability: Capability, wallet: WalletRule) -> Access {
    Access::Grant(Policy::new(capability, wallet))
}

const fn read_filtered(
    capability: Capability,
    filter: fn(&Caller, &mut dyn Any) -> bool,
) -> Access {
    Access::Grant(Policy::new(capability, Active).filter(filter))
}

/// Writes need approval each time.
const fn write(capability: Capability, signs: bool) -> Access {
    let policy = Policy::new(capability, Active).approval(ApprovalRule::Always);
    Access::Grant(if signs { policy.signs() } else { policy })
}

/// A write that signs, unless it only prepares a transaction.
const fn write_preparable(capability: Capability) -> Access {
    Access::Grant(
        Policy::new(capability, Active)
            .approval(ApprovalRule::Always)
            .signs()
            .preparable(),
    )
}

const fn write_contacts(filter: fn(&Caller, &mut dyn Any) -> bool) -> Access {
    Access::Grant(
        Policy::new(WalletEditContacts, Active)
            .approval(ApprovalRule::Always)
            .filter(filter),
    )
}

const SEND_XCH: Policy = Policy::new(WalletSendXch, Active)
    .approval(ApprovalRule::Unless {
        waiver: WalletSendXchAutoSubmit,
        condition: |request| request.pays_plain_addresses(),
    })
    .signs()
    .preparable();

/// `Sage` methods that have no endpoint.
pub const HOST_OPERATIONS: &[&str] = &[
    "get_public_keys",
    "get_asset_balance",
    "get_token_names",
    "get_asset_coins",
    "filter_unlocked_coins",
    "make_offer_royalties",
    "make_offer_with_royalties",
    "make_app_partial_offer",
    "sign_message_with_public_key",
    "send_transaction_immediately",
];

/// Operations that share a row, in the order of the spec's appendix.
static TABLE: &[(&[&str], Access)] = &[
    // Reads
    (
        &["get_wallet"],
        Access::Grant(Policy::new(WalletGetWallet, Active).filter(filter_wallet)),
    ),
    (
        &["get_wallets"],
        Access::Grant(Policy::new(WalletGetWallets, List).filter(filter_wallets)),
    ),
    (&["get_wallet_address"], read(WalletGetAddress, Target)),
    (&["get_sync_status"], read(WalletGetSyncStatus, Active)),
    (&["get_version"], read(WalletGetVersion, WalletRule::None)),
    (
        &["get_xch_usd_price"],
        read(WalletGetXchUsdPrice, WalletRule::None),
    ),
    (&["check_address"], read(WalletCheckAddress, Active)),
    (
        &["resolve_handle"],
        read_filtered(WalletResolveHandle, hide_handle_history_resolve),
    ),
    (
        &["get_handle"],
        read_filtered(WalletResolveHandle, hide_handle_history_get),
    ),
    (
        &["get_handles", "lookup_address_handles"],
        read(WalletGetHandles, Active),
    ),
    (
        &["get_contacts"],
        read_filtered(WalletGetContacts, hide_handle_history_contacts),
    ),
    (
        &["get_contact"],
        read_filtered(WalletGetContacts, hide_handle_history_contact),
    ),
    (
        &["lookup_address_contacts"],
        read_filtered(WalletGetContacts, hide_handle_history_lookup),
    ),
    (&["export_contacts"], read(WalletGetContacts, Active)),
    (&["get_derivations"], read(WalletGetDerivations, Active)),
    (
        &["get_spendable_coin_count"],
        read(WalletGetSpendableCoinCount, Active),
    ),
    (&["get_coins_by_ids"], read(WalletGetCoinsByIds, Active)),
    (&["get_coins"], read(WalletGetCoins, Active)),
    (
        &["get_are_coins_spendable"],
        read(WalletGetAreCoinsSpendable, Active),
    ),
    (
        &["get_pending_transactions"],
        read(WalletGetPendingTransactions, Active),
    ),
    (&["get_transaction"], read(WalletGetTransaction, Active)),
    (&["get_transactions"], read(WalletGetTransactions, Active)),
    (
        &["get_token", "get_cats", "get_all_cats", "is_asset_owned"],
        read(WalletGetTokens, Active),
    ),
    (
        &[
            "get_nfts",
            "get_nft",
            "get_nft_collections",
            "get_nft_collection",
            "get_nft_icon",
            "get_nft_thumbnail",
            "get_nft_data",
        ],
        read(WalletGetNfts, Active),
    ),
    (
        &["get_dids", "get_minter_did_ids"],
        read(WalletGetDids, Active),
    ),
    (
        &["get_options", "get_option"],
        read(WalletGetOptions, Active),
    ),
    (
        &["get_offers", "get_offers_for_asset", "get_offer"],
        read(WalletGetOffers, Active),
    ),
    (
        &[
            "view_offer",
            "view_coin_spends",
            "combine_offers",
            "get_nft_metadata_updater",
        ],
        read(WalletInspect, Active),
    ),
    (
        &["get_database_stats"],
        read(WalletGetDatabaseStats, Active),
    ),
    (
        &[
            "get_peers",
            "get_networks",
            "get_network",
            "get_fee_rate",
            "get_user_themes",
            "get_user_theme",
        ],
        read(WalletGetNodeInfo, WalletRule::None),
    ),
    // Writes
    (&["send_xch"], Access::Grant(SEND_XCH)),
    (&["bulk_send_xch"], write_preparable(WalletBulkSendXch)),
    (
        &["send_cat", "bulk_send_cat"],
        write_preparable(WalletSendCats),
    ),
    (&["multi_send"], write_preparable(WalletMultiSend)),
    (&["transfer_nfts"], write_preparable(WalletTransferNfts)),
    (&["transfer_dids"], write_preparable(WalletTransferDids)),
    (
        &["transfer_options"],
        write_preparable(WalletTransferOptions),
    ),
    (
        &["finalize_clawback", "claim_clawback"],
        write_preparable(WalletManageClawbacks),
    ),
    (
        &["combine", "split", "auto_combine_xch", "auto_combine_cat"],
        write_preparable(WalletManageCoins),
    ),
    (&["normalize_dids"], write_preparable(WalletNormalizeDids)),
    (&["issue_cat"], write(WalletIssueCats, true)),
    (&["create_did"], write(WalletCreateDids, true)),
    (&["bulk_mint_nfts"], write(WalletMintNfts, true)),
    (&["mint_option"], write(WalletMintOptions, true)),
    (
        &["add_nft_uri", "assign_nfts_to_did"],
        write_preparable(WalletEditNfts),
    ),
    (
        &["exercise_options"],
        write_preparable(WalletExerciseOptions),
    ),
    (&["cancel_options"], write_preparable(WalletCancelOptions)),
    (
        &["create_transaction"],
        write(WalletCreateTransaction, true),
    ),
    (&["sign_coin_spends"], write(WalletSignCoinSpends, true)),
    (
        &["submit_transaction"],
        write(WalletSubmitTransaction, false),
    ),
    (
        &["make_offer", "make_partial_offer"],
        write(WalletMakeOffers, true),
    ),
    (&["take_offer"], write(WalletTakeOffers, true)),
    (
        &["cancel_offer", "cancel_offers"],
        write_preparable(WalletCancelOffers),
    ),
    (
        &["import_offer", "delete_offer"],
        write(WalletEditOffers, false),
    ),
    (&["add_contact"], write_contacts(hide_handle_history_add)),
    (
        &["update_contact"],
        write_contacts(hide_handle_history_update),
    ),
    (&["delete_contact"], write(WalletEditContacts, false)),
    (
        &["import_contacts"],
        write_contacts(hide_handle_history_import),
    ),
    (
        &["resync_cat", "update_cat"],
        write(WalletEditCatRecords, false),
    ),
    (&["update_did"], write(WalletEditDidRecords, false)),
    (&["update_option"], write(WalletEditOptionRecords, false)),
    (
        &["update_nft", "update_nft_collection", "redownload_nft"],
        write(WalletEditNftRecords, false),
    ),
    // Host operations
    (&["get_public_keys"], read(WalletGetPublicKeys, Active)),
    (&["get_asset_balance"], read(WalletGetAssetBalance, Active)),
    (&["get_token_names"], read(WalletGetTokenNames, Active)),
    (&["get_asset_coins"], read(WalletGetAssetCoins, Active)),
    (
        &["filter_unlocked_coins"],
        read(WalletFilterUnlockedCoins, Active),
    ),
    // Its own capability, so making offers doesn't grant signing arbitrary coin spends.
    (
        &["make_offer_with_royalties", "make_app_partial_offer"],
        write(WalletCreateOffer, true),
    ),
    (
        &["sign_message_with_public_key"],
        write(WalletSignMessage, true),
    ),
    (
        &["send_transaction_immediately"],
        read(WalletSendTransaction, Active),
    ),
    // Secrets
    (&["get_secret_key"], write(WalletGetSecretKey, false)),
    // Owner-only
    (
        &[
            "login",
            "logout",
            "generate_mnemonic",
            "import_wallet",
            "import_watch_wallet",
            "find_vaults",
            "get_vault_payers",
            "create_vault",
            "raise_vault_operation_fee",
            "cancel_vault_operation",
            "change_vault_keys",
            "start_vault_recovery",
            "continue_vault_recovery",
            "stop_vault_recovery",
            "finish_vault_recovery",
            "acknowledge_vault_recovery",
            "import_vault",
            "get_vault",
            "add_vault_key",
            "get_vault_recovery_kit",
            "get_reserved_coins",
            "take_back_reserved_coins",
            "add_watch_addresses",
            "remove_watch_addresses",
            "delete_wallet",
            "rename_wallet",
            "set_wallet_emoji",
            "get_key",
            "get_keys",
            "add_key",
            "delete_key",
            "increase_derivation_index",
            "set_change_address",
            "resync",
            "delete_database",
            "perform_database_maintenance",
            "set_delta_sync",
            "set_delta_sync_override",
            "add_peer",
            "remove_peer",
            "set_discover_peers",
            "set_mempool_discovery",
            "set_target_peers",
            "set_network",
            "set_network_override",
            "set_transaction_expiration",
            "save_user_theme",
            "delete_user_theme",
            "make_offer_royalties",
        ],
        Access::OwnerOnly,
    ),
];

pub fn policy_for(operation: &str) -> Option<&'static Access> {
    TABLE
        .iter()
        .find(|(names, _)| names.contains(&operation))
        .map(|(_, access)| access)
}

pub fn operations() -> impl Iterator<Item = &'static str> {
    TABLE.iter().flat_map(|(names, _)| names.iter().copied())
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::{CallerId, Capability, GateRequest, WalletScope, send_xch};

    fn endpoints() -> BTreeSet<String> {
        let json = include_str!("../../sage-api/endpoints.json");
        serde_json::from_str::<BTreeMap<String, bool>>(json)
            .unwrap()
            .into_keys()
            .collect()
    }

    fn ops_for(capability: Capability) -> BTreeSet<&'static str> {
        operations()
            .filter(
                |op| matches!(policy_for(op), Some(Access::Grant(p)) if p.capability == capability),
            )
            .collect()
    }

    fn caller(capabilities: &[Capability]) -> Caller {
        Caller {
            id: CallerId::App("a".into()),
            capabilities: capabilities.iter().copied().collect(),
            wallet_scope: WalletScope::AllWallets,
        }
    }

    #[test]
    fn every_endpoint_has_a_policy() {
        let missing: Vec<_> = endpoints()
            .into_iter()
            .filter(|e| policy_for(e).is_none())
            .collect();
        assert!(
            missing.is_empty(),
            "add these to the policy table in sage-auth: {missing:?}"
        );
    }

    #[test]
    fn every_policy_is_for_a_real_operation() {
        let endpoints = endpoints();
        let mut seen = BTreeSet::new();
        for name in operations() {
            assert!(
                endpoints.contains(name) || HOST_OPERATIONS.contains(&name),
                "{name}"
            );
            assert!(seen.insert(name), "{name} is listed twice");
        }
        assert_eq!(seen.len(), endpoints.len() + HOST_OPERATIONS.len());
    }

    #[test]
    fn every_capability_is_used() {
        // These change how other rows are checked instead of having their own.
        let modifiers = [WalletSendXchAutoSubmit, WalletPrepareTransactions];
        for c in Capability::ALL {
            assert_eq!(ops_for(*c).is_empty(), modifiers.contains(c), "{c:?}");
        }
    }

    #[test]
    fn host_operations_have_wallet_support_rules() {
        for operation in HOST_OPERATIONS {
            assert!(sage::endpoint_support(operation).is_some(), "{operation}");
        }
    }

    #[test]
    fn owner_only_operations_are_exactly_these() {
        let expected: BTreeSet<&str> = [
            "login",
            "logout",
            "generate_mnemonic",
            "import_wallet",
            "import_watch_wallet",
            "find_vaults",
            "get_vault_payers",
            "create_vault",
            "raise_vault_operation_fee",
            "cancel_vault_operation",
            "change_vault_keys",
            "start_vault_recovery",
            "continue_vault_recovery",
            "stop_vault_recovery",
            "finish_vault_recovery",
            "acknowledge_vault_recovery",
            "import_vault",
            "get_vault",
            "add_vault_key",
            "get_vault_recovery_kit",
            "get_reserved_coins",
            "take_back_reserved_coins",
            "add_watch_addresses",
            "remove_watch_addresses",
            "delete_wallet",
            "rename_wallet",
            "set_wallet_emoji",
            "get_key",
            "get_keys",
            "add_key",
            "delete_key",
            "increase_derivation_index",
            "set_change_address",
            "resync",
            "delete_database",
            "perform_database_maintenance",
            "set_delta_sync",
            "set_delta_sync_override",
            "add_peer",
            "remove_peer",
            "set_discover_peers",
            "set_mempool_discovery",
            "set_target_peers",
            "set_network",
            "set_network_override",
            "set_transaction_expiration",
            "save_user_theme",
            "delete_user_theme",
            "make_offer_royalties",
        ]
        .into();
        let actual: BTreeSet<&str> = operations()
            .filter(|op| matches!(policy_for(op), Some(Access::OwnerOnly)))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn signing_operations_need_approval() {
        let mut signing = 0;
        for op in operations() {
            if let Some(Access::Grant(p)) = policy_for(op)
                && p.signs
            {
                signing += 1;
                assert!(
                    !matches!(p.approval, ApprovalRule::Never),
                    "{op} signs without approval"
                );
            }
        }
        assert!(signing > 0);
    }

    #[test]
    fn existing_apps_keys_cover_only_what_they_did() {
        use Capability::*;
        let expected: Vec<(Capability, Vec<&str>)> = vec![
            (WalletGetWallet, vec!["get_wallet"]),
            (WalletGetSecretKey, vec!["get_secret_key"]),
            (WalletSendXch, vec!["send_xch"]),
            (WalletSendXchAutoSubmit, vec![]),
            (WalletGetSyncStatus, vec!["get_sync_status"]),
            (WalletGetVersion, vec!["get_version"]),
            (WalletGetXchUsdPrice, vec!["get_xch_usd_price"]),
            (WalletCheckAddress, vec!["check_address"]),
            (WalletResolveHandle, vec!["resolve_handle", "get_handle"]),
            (
                WalletGetHandles,
                vec!["get_handles", "lookup_address_handles"],
            ),
            (
                WalletGetContacts,
                vec![
                    "get_contacts",
                    "get_contact",
                    "lookup_address_contacts",
                    "export_contacts",
                ],
            ),
            (WalletFilterUnlockedCoins, vec!["filter_unlocked_coins"]),
            (WalletGetAssetCoins, vec!["get_asset_coins"]),
            (WalletGetAssetBalance, vec!["get_asset_balance"]),
            (WalletGetTokenNames, vec!["get_token_names"]),
            (WalletSignCoinSpends, vec!["sign_coin_spends"]),
            (
                WalletCreateOffer,
                vec!["make_offer_with_royalties", "make_app_partial_offer"],
            ),
            (WalletSignMessage, vec!["sign_message_with_public_key"]),
            (WalletSendTransaction, vec!["send_transaction_immediately"]),
            (WalletGetPublicKeys, vec!["get_public_keys"]),
            (WalletGetDerivations, vec!["get_derivations"]),
            (
                WalletGetSpendableCoinCount,
                vec!["get_spendable_coin_count"],
            ),
            (WalletGetCoinsByIds, vec!["get_coins_by_ids"]),
            (WalletGetCoins, vec!["get_coins"]),
            (
                WalletGetPendingTransactions,
                vec!["get_pending_transactions"],
            ),
            (WalletGetTransaction, vec!["get_transaction"]),
            (WalletGetTransactions, vec!["get_transactions"]),
        ];
        assert_eq!(expected.len(), 27);
        for (capability, ops) in expected {
            let ops: BTreeSet<&str> = ops.into_iter().collect();
            assert_eq!(ops_for(capability), ops, "{capability:?}");
        }
    }

    #[test]
    fn looking_up_an_nft_from_a_peer_needs_inspect() {
        let Some(Access::Grant(policy)) = policy_for("get_nft_metadata_updater") else {
            panic!("get_nft_metadata_updater has no grant policy");
        };
        assert_eq!(policy.capability, Capability::WalletInspect);
        assert_eq!(policy.wallet, Active);
    }

    #[test]
    fn automatic_send_never_covers_handles() {
        let rule = match policy_for("send_xch") {
            Some(Access::Grant(p)) => &p.approval,
            _ => panic!("send_xch has no grant policy"),
        };
        let with = caller(&[
            Capability::WalletSendXch,
            Capability::WalletSendXchAutoSubmit,
        ]);
        let without = caller(&[Capability::WalletSendXch]);
        let mut send = send_xch();
        assert!(!rule.is_required(&with, &send.facts()));
        assert!(rule.is_required(&without, &send.facts()));
        send.address = " @alice".to_string();
        assert!(rule.is_required(&with, &send.facts()));
        assert!(rule.is_required(&with, &RequestFacts::default()));
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Approval {
        Never,
        Always,
        Unless,
    }

    use Approval::{Always, Never, Unless};

    type Row = (
        Capability,
        WalletRule,
        Approval,
        bool,
        &'static [&'static str],
    );

    /// Every grantable row of the spec's appendix, written out by hand.
    const APPENDIX: &[Row] = &[
        (WalletGetWallet, Active, Never, false, &["get_wallet"]),
        (WalletGetWallets, List, Never, false, &["get_wallets"]),
        (
            WalletGetAddress,
            Target,
            Never,
            false,
            &["get_wallet_address"],
        ),
        (
            WalletGetSyncStatus,
            Active,
            Never,
            false,
            &["get_sync_status"],
        ),
        (
            WalletGetVersion,
            WalletRule::None,
            Never,
            false,
            &["get_version"],
        ),
        (
            WalletGetXchUsdPrice,
            WalletRule::None,
            Never,
            false,
            &["get_xch_usd_price"],
        ),
        (WalletCheckAddress, Active, Never, false, &["check_address"]),
        (
            WalletResolveHandle,
            Active,
            Never,
            false,
            &["resolve_handle", "get_handle"],
        ),
        (
            WalletGetHandles,
            Active,
            Never,
            false,
            &["get_handles", "lookup_address_handles"],
        ),
        (
            WalletGetContacts,
            Active,
            Never,
            false,
            &[
                "get_contacts",
                "get_contact",
                "lookup_address_contacts",
                "export_contacts",
            ],
        ),
        (
            WalletGetDerivations,
            Active,
            Never,
            false,
            &["get_derivations"],
        ),
        (
            WalletGetSpendableCoinCount,
            Active,
            Never,
            false,
            &["get_spendable_coin_count"],
        ),
        (
            WalletGetCoinsByIds,
            Active,
            Never,
            false,
            &["get_coins_by_ids"],
        ),
        (WalletGetCoins, Active, Never, false, &["get_coins"]),
        (
            WalletGetAreCoinsSpendable,
            Active,
            Never,
            false,
            &["get_are_coins_spendable"],
        ),
        (
            WalletGetPendingTransactions,
            Active,
            Never,
            false,
            &["get_pending_transactions"],
        ),
        (
            WalletGetTransaction,
            Active,
            Never,
            false,
            &["get_transaction"],
        ),
        (
            WalletGetTransactions,
            Active,
            Never,
            false,
            &["get_transactions"],
        ),
        (
            WalletGetTokens,
            Active,
            Never,
            false,
            &["get_token", "get_cats", "get_all_cats", "is_asset_owned"],
        ),
        (
            WalletGetNfts,
            Active,
            Never,
            false,
            &[
                "get_nfts",
                "get_nft",
                "get_nft_collections",
                "get_nft_collection",
                "get_nft_icon",
                "get_nft_thumbnail",
                "get_nft_data",
            ],
        ),
        (
            WalletGetDids,
            Active,
            Never,
            false,
            &["get_dids", "get_minter_did_ids"],
        ),
        (
            WalletGetOptions,
            Active,
            Never,
            false,
            &["get_options", "get_option"],
        ),
        (
            WalletGetOffers,
            Active,
            Never,
            false,
            &["get_offers", "get_offers_for_asset", "get_offer"],
        ),
        (
            WalletInspect,
            Active,
            Never,
            false,
            &[
                "view_offer",
                "view_coin_spends",
                "combine_offers",
                "get_nft_metadata_updater",
            ],
        ),
        (
            WalletGetDatabaseStats,
            Active,
            Never,
            false,
            &["get_database_stats"],
        ),
        (
            WalletGetNodeInfo,
            WalletRule::None,
            Never,
            false,
            &[
                "get_peers",
                "get_networks",
                "get_network",
                "get_fee_rate",
                "get_user_themes",
                "get_user_theme",
            ],
        ),
        (WalletSendXch, Active, Unless, true, &["send_xch"]),
        (WalletBulkSendXch, Active, Always, true, &["bulk_send_xch"]),
        (
            WalletSendCats,
            Active,
            Always,
            true,
            &["send_cat", "bulk_send_cat"],
        ),
        (WalletMultiSend, Active, Always, true, &["multi_send"]),
        (WalletTransferNfts, Active, Always, true, &["transfer_nfts"]),
        (WalletTransferDids, Active, Always, true, &["transfer_dids"]),
        (
            WalletTransferOptions,
            Active,
            Always,
            true,
            &["transfer_options"],
        ),
        (
            WalletManageClawbacks,
            Active,
            Always,
            true,
            &["finalize_clawback", "claim_clawback"],
        ),
        (
            WalletManageCoins,
            Active,
            Always,
            true,
            &["combine", "split", "auto_combine_xch", "auto_combine_cat"],
        ),
        (
            WalletNormalizeDids,
            Active,
            Always,
            true,
            &["normalize_dids"],
        ),
        (WalletIssueCats, Active, Always, true, &["issue_cat"]),
        (WalletCreateDids, Active, Always, true, &["create_did"]),
        (WalletMintNfts, Active, Always, true, &["bulk_mint_nfts"]),
        (WalletMintOptions, Active, Always, true, &["mint_option"]),
        (
            WalletEditNfts,
            Active,
            Always,
            true,
            &["add_nft_uri", "assign_nfts_to_did"],
        ),
        (
            WalletExerciseOptions,
            Active,
            Always,
            true,
            &["exercise_options"],
        ),
        (
            WalletCancelOptions,
            Active,
            Always,
            true,
            &["cancel_options"],
        ),
        (
            WalletCreateTransaction,
            Active,
            Always,
            true,
            &["create_transaction"],
        ),
        (
            WalletSignCoinSpends,
            Active,
            Always,
            true,
            &["sign_coin_spends"],
        ),
        (
            WalletSubmitTransaction,
            Active,
            Always,
            false,
            &["submit_transaction"],
        ),
        (
            WalletMakeOffers,
            Active,
            Always,
            true,
            &["make_offer", "make_partial_offer"],
        ),
        (WalletTakeOffers, Active, Always, true, &["take_offer"]),
        (
            WalletCancelOffers,
            Active,
            Always,
            true,
            &["cancel_offer", "cancel_offers"],
        ),
        (
            WalletEditOffers,
            Active,
            Always,
            false,
            &["import_offer", "delete_offer"],
        ),
        (
            WalletEditContacts,
            Active,
            Always,
            false,
            &[
                "add_contact",
                "update_contact",
                "delete_contact",
                "import_contacts",
            ],
        ),
        (
            WalletEditCatRecords,
            Active,
            Always,
            false,
            &["resync_cat", "update_cat"],
        ),
        (WalletEditDidRecords, Active, Always, false, &["update_did"]),
        (
            WalletEditOptionRecords,
            Active,
            Always,
            false,
            &["update_option"],
        ),
        (
            WalletEditNftRecords,
            Active,
            Always,
            false,
            &["update_nft", "update_nft_collection", "redownload_nft"],
        ),
        (
            WalletGetPublicKeys,
            Active,
            Never,
            false,
            &["get_public_keys"],
        ),
        (
            WalletGetAssetBalance,
            Active,
            Never,
            false,
            &["get_asset_balance"],
        ),
        (
            WalletGetTokenNames,
            Active,
            Never,
            false,
            &["get_token_names"],
        ),
        (
            WalletGetAssetCoins,
            Active,
            Never,
            false,
            &["get_asset_coins"],
        ),
        (
            WalletFilterUnlockedCoins,
            Active,
            Never,
            false,
            &["filter_unlocked_coins"],
        ),
        (
            WalletCreateOffer,
            Active,
            Always,
            true,
            &["make_offer_with_royalties", "make_app_partial_offer"],
        ),
        (
            WalletSignMessage,
            Active,
            Always,
            true,
            &["sign_message_with_public_key"],
        ),
        (
            WalletSendTransaction,
            Active,
            Never,
            false,
            &["send_transaction_immediately"],
        ),
        (
            WalletGetSecretKey,
            Active,
            Always,
            false,
            &["get_secret_key"],
        ),
    ];

    fn approval_of(rule: &ApprovalRule) -> Approval {
        match rule {
            ApprovalRule::Never => Never,
            ApprovalRule::Always => Always,
            ApprovalRule::Unless { .. } => Unless,
        }
    }

    fn actual(op: &str) -> (Capability, WalletRule, Approval, bool) {
        match policy_for(op) {
            Some(Access::Grant(p)) => (p.capability, p.wallet, approval_of(&p.approval), p.signs),
            _ => panic!("{op} is not grantable"),
        }
    }

    fn grantable() -> BTreeSet<&'static str> {
        operations()
            .filter(|op| matches!(policy_for(op), Some(Access::Grant(_))))
            .collect()
    }

    #[test]
    fn every_row_matches_the_appendix() {
        let mut listed = BTreeSet::new();
        for (capability, wallet, approval, signs, ops) in APPENDIX {
            for op in *ops {
                assert!(listed.insert(*op), "{op} is in the appendix twice");
                assert_eq!(
                    actual(op),
                    (*capability, *wallet, *approval, *signs),
                    "{op}"
                );
            }
        }
        assert_eq!(listed, grantable());
        assert_eq!(APPENDIX.len(), Capability::ALL.len() - 2);
    }

    /// Minting is left out: it can save asset records or fetch web addresses before signing.
    #[test]
    fn only_these_operations_can_be_prepared() {
        let expected: BTreeSet<&str> = [
            "send_xch",
            "bulk_send_xch",
            "send_cat",
            "bulk_send_cat",
            "multi_send",
            "transfer_nfts",
            "transfer_dids",
            "transfer_options",
            "finalize_clawback",
            "claim_clawback",
            "combine",
            "split",
            "auto_combine_xch",
            "auto_combine_cat",
            "normalize_dids",
            "add_nft_uri",
            "assign_nfts_to_did",
            "exercise_options",
            "cancel_options",
            "cancel_offer",
            "cancel_offers",
        ]
        .into();
        let actual: BTreeSet<&str> = operations()
            .filter(|op| matches!(policy_for(op), Some(Access::Grant(p)) if p.preparable))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn preparing_needs_auto_submit_to_be_off() {
        let Some(Access::Grant(policy)) = policy_for("send_xch") else {
            panic!("send_xch has no grant policy");
        };
        let with = caller(&[WalletPrepareTransactions]);
        let mut send = send_xch();
        assert!(policy.prepares(&with, &send.facts()));
        assert!(!policy.prepares(&caller(&[]), &send.facts()));
        assert!(!policy.prepares(&with, &RequestFacts::default()));
        send.auto_submit = true;
        assert!(!policy.prepares(&with, &send.facts()));
    }
}
