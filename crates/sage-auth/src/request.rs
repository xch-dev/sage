use sage_api::{wallet_connect::*, *};
use serde::Serialize;

/// What the gate reads from a request to decide whether it may run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestFacts<'a> {
    /// The wallet it names.
    pub(crate) fingerprint: Option<u32>,
    /// Whether it asks for the transaction to be submitted. `None` if it has no such choice.
    pub(crate) auto_submit: Option<bool>,
    /// Who it pays, as addresses or `@handles`.
    recipients: Vec<&'a str>,
    /// Whether it confirms what a handle resolves to.
    pub(crate) confirms_handles: bool,
    /// Why no grantee may make it, whatever they hold.
    pub(crate) refused: Option<&'static str>,
}

pub(crate) fn is_handle(recipient: &str) -> bool {
    recipient.trim().starts_with('@')
}

impl RequestFacts<'_> {
    /// Whether it pays plain addresses and not an `@handle`, whose owner can change.
    pub(crate) fn pays_plain_addresses(&self) -> bool {
        !self.recipients.is_empty() && !self.recipients.iter().any(|r| is_handle(r))
    }

    pub(crate) fn uses_handles(&self) -> bool {
        self.confirms_handles || self.recipients.iter().any(|r| is_handle(r))
    }
}

/// What a field can mean to the gate. Each method is a role in the list of requests below.
#[allow(clippy::trivially_copy_pass_by_ref)]
impl<'a> RequestFacts<'a> {
    fn wallet(&mut self, fingerprint: &(impl Copy + Into<Option<u32>>)) {
        self.fingerprint = (*fingerprint).into();
    }

    fn submits(&mut self, auto_submit: &bool) {
        self.auto_submit = Some(*auto_submit);
    }

    fn recipients(&mut self, recipients: &'a impl Recipients) {
        recipients.add_to(&mut self.recipients);
    }

    fn confirmations(&mut self, confirmed: &[HandleConfirmation]) {
        self.confirms_handles |= !confirmed.is_empty();
    }

    fn never_submits(&mut self, auto_submit: &bool) {
        self.submits(auto_submit);
        if *auto_submit {
            self.refused = Some("permission to sign is not permission to submit");
        }
    }

    fn never_refreshes(&mut self, refresh: &bool) {
        if *refresh {
            self.refused = Some("refreshing handles needs a network lookup");
        }
    }

    fn never_lists_contacts(&mut self, filter: &HandleFilterMode) {
        match filter {
            HandleFilterMode::All | HandleFilterMode::Owned => {}
            HandleFilterMode::Contacts => {
                self.refused = Some("only all or owned handles can be listed");
            }
        }
    }

    /// The ID becomes part of a file path, so it can't contain separators, dots or a drive.
    fn plain_nft_id(&mut self, nft_id: &str) {
        if !nft_id.chars().all(|c| c.is_ascii_alphanumeric()) {
            self.refused = Some("invalid NFT ID");
        }
    }
}

/// A part of a request that says who it pays.
trait Recipients {
    fn add_to<'a>(&'a self, recipients: &mut Vec<&'a str>);
}

impl Recipients for String {
    fn add_to<'a>(&'a self, recipients: &mut Vec<&'a str>) {
        recipients.push(self);
    }
}

impl<T: Recipients> Recipients for Option<T> {
    fn add_to<'a>(&'a self, recipients: &mut Vec<&'a str>) {
        if let Some(part) = self {
            part.add_to(recipients);
        }
    }
}

impl<T: Recipients> Recipients for Vec<T> {
    fn add_to<'a>(&'a self, recipients: &mut Vec<&'a str>) {
        for part in self {
            part.add_to(recipients);
        }
    }
}

/// Lists the fields that name a recipient, then the ones that don't.
macro_rules! recipients {
    ($($part:ident { $($field:ident)*; $($other:ident)* })*) => {
        $(impl Recipients for $part {
            fn add_to<'a>(&'a self, recipients: &mut Vec<&'a str>) {
                let Self { $($field,)* $($other: _,)* } = self;
                $($field.add_to(recipients);)*
            }
        })*
    };
}

recipients! {
    Payment { address; asset_id amount memos }
    SendAction { address; id amount clawback memos }
    NftMint {
        address royalty_address;
        edition_number edition_total data_hash data_uris metadata_hash metadata_uris license_hash
        license_uris royalty_ten_thousandths
    }
    MintNftAction {
        royalty_address;
        parent_id edition_number edition_total data_hash data_uris metadata_hash metadata_uris
        license_hash license_uris royalty_ten_thousandths
    }
}

impl Recipients for Action {
    fn add_to<'a>(&'a self, recipients: &mut Vec<&'a str>) {
        match self {
            Self::Send(send) => send.add_to(recipients),
            Self::MintNft(mint) => mint.add_to(recipients),
            Self::UpdateNft(UpdateNftAction {
                id: _,
                new_uris: _,
                transfer: _,
            })
            | Self::Fee(FeeAction { amount: _ }) => {}
        }
    }
}

/// A request the gate can check.
pub(crate) trait GateRequest: Serialize {
    fn facts(&self) -> RequestFacts<'_>;
}

/// Lists every field of every request: first the ones the gate reads, each with the role it has,
/// then the ones it ignores. A new, renamed or removed field doesn't compile until it's listed.
/// Types nested in an ignored field aren't listed, so check them when one changes.
macro_rules! gate_requests {
    ($($request:ident { $($field:ident: $role:ident),* $(; $($ignored:ident)*)? })*) => {
        $(impl GateRequest for $request {
            fn facts(&self) -> RequestFacts<'_> {
                let Self { $($field,)* $($($ignored: _,)*)? } = self;
                #[allow(unused_mut)]
                let mut facts = RequestFacts::default();
                $(facts.$role($field);)*
                facts
            }
        })*

        #[cfg(test)]
        const IGNORED_FIELDS: &[(&str, &[&str])] =
            &[$((stringify!($request), &[$($(stringify!($ignored)),*)?])),*];
    };
}

gate_requests! {
    Login { fingerprint: wallet }
    Logout {}
    Resync {
        fingerprint: wallet;
        delete_coins delete_assets delete_files delete_offers delete_addresses
        delete_blocks
    }
    GenerateMnemonic { ; use_24_words }
    ImportWallet { ; name key derivation_index hardened unhardened save_secrets login emoji }
    ImportWatchWallet { ; name addresses login emoji }
    FindVaults { ; query time_limit }
    GetVaultPayers {}
    CreateVault { auto_submit: submits; name custody_keys custody_threshold recovery_keys recovery_threshold save_recovery_keys recovery_wait payer fee fee_per_cost emoji }
    RaiseVaultOperationFee { auto_submit: submits; fee fee_per_cost }
    CancelVaultOperation { auto_submit: submits; fee fee_per_cost }
    ChangeVaultKeys { auto_submit: submits; custody_keys custody_threshold recovery_keys recovery_threshold save_recovery_keys recovery_wait payer fee fee_per_cost }
    StartVaultRecovery { auto_submit: submits; recovery_keys custody_keys custody_threshold payer fee fee_per_cost }
    ContinueVaultRecovery { ; recovery_keys }
    StopVaultRecovery { auto_submit: submits; recovery_keys recovery_threshold save_recovery_keys payer fee fee_per_cost }
    FinishVaultRecovery { auto_submit: submits; payer fee fee_per_cost accept_unknown_keys when_ready }
    AcknowledgeVaultRecovery {}
    ImportVault { ; name vault_id recovery_kit key login emoji }
    GetVault {}
    AddVaultKey { ; key }
    GetVaultRecoveryKit {}
    GetReservedCoins {}
    TakeBackReservedCoins { auto_submit: submits; coin_ids fee fee_per_cost }
    AddWatchAddresses { fingerprint: wallet; addresses }
    RemoveWatchAddresses { fingerprint: wallet; addresses }
    DeleteWallet { fingerprint: wallet; delete_keys }
    DeleteDatabase { fingerprint: wallet; network shared }
    RenameWallet { fingerprint: wallet; name }
    SetWalletEmoji { fingerprint: wallet; emoji }
    GetWallet { fingerprint: wallet }
    GetWallets {}
    GetWalletAddress { fingerprint: wallet; network_id }
    GetKey { fingerprint: wallet }
    GetKeys {}
    AddKey { ; key }
    DeleteKey { fingerprint: wallet; delete_vault_key }
    GetSecretKey { fingerprint: wallet }
    GetSyncStatus {}
    GetVersion {}
    GetDatabaseStats {}
    PerformDatabaseMaintenance { ; force_vacuum }
    CheckAddress { ; address }
    ResolveHandle { ; handle }
    GetHandle { ; handle }
    GetHandles {
        filter: never_lists_contacts, refresh: never_refreshes;
        include_unverified search offset limit
    }
    LookupAddressHandles { ; addresses }
    GetContacts { ; search kind offset limit }
    GetContact { ; id }
    AddContact { ; name recipient note }
    UpdateContact { ; id name note }
    DeleteContact { ; id }
    LookupAddressContacts { ; addresses }
    ExportContacts {}
    ImportContacts { ; network_id contacts }
    GetDerivations { ; hardened offset limit }
    GetAreCoinsSpendable { ; coin_ids }
    GetSpendableCoinCount { ; asset_id }
    GetCoinsByIds { ; coin_ids }
    GetCoins { ; asset_id offset limit sort_mode filter_mode ascending }
    GetCats {}
    GetAllCats {}
    GetToken { ; asset_id }
    GetDids {}
    GetMinterDidIds { ; offset limit }
    GetOptions { ; offset limit sort_mode ascending find_value include_hidden filter }
    GetOption { ; option_id }
    GetPendingTransactions {}
    GetTransaction { ; height }
    GetTransactions { ; offset limit ascending find_value }
    GetNftCollections { ; offset limit include_hidden }
    GetNftCollection { ; collection_id }
    GetNfts {
        ;
        nft_id collection_id minter_did_id owner_did_id name offset limit sort_mode
        include_hidden
    }
    GetNft { ; nft_id }
    GetNftIcon { ; nft_id }
    GetNftThumbnail { ; nft_id }
    GetNftMetadataUpdater { ; nft_id }
    GetNftData { ; nft_id }
    SendXch {
        address: recipients, auto_submit: submits, confirmed_handles: confirmations;
        amount fee fee_per_cost deduct_fee memos clawback coin_ids
    }
    BulkSendXch {
        addresses: recipients, auto_submit: submits, confirmed_handles: confirmations;
        amount fee fee_per_cost memos
    }
    Combine { auto_submit: submits; coin_ids fee fee_per_cost }
    Split { auto_submit: submits; coin_ids output_count fee fee_per_cost }
    AutoCombineXch { auto_submit: submits; max_coins max_coin_amount fee fee_per_cost }
    AutoCombineCat { auto_submit: submits; asset_id max_coins max_coin_amount fee fee_per_cost }
    IssueCat { auto_submit: submits; name ticker amount revocable fee fee_per_cost }
    SendCat {
        address: recipients, auto_submit: submits, confirmed_handles: confirmations;
        asset_id amount fee fee_per_cost include_hint memos clawback coin_ids
    }
    BulkSendCat {
        addresses: recipients, auto_submit: submits, confirmed_handles: confirmations;
        asset_id amount fee fee_per_cost include_hint memos
    }
    MultiSend {
        payments: recipients, auto_submit: submits, confirmed_handles: confirmations;
        fee fee_per_cost
    }
    CreateDid { auto_submit: submits; name fee fee_per_cost }
    BulkMintNfts {
        mints: recipients, auto_submit: submits, confirmed_handles: confirmations;
        did_id fee fee_per_cost
    }
    TransferNfts {
        address: recipients, auto_submit: submits, confirmed_handles: confirmations;
        nft_ids fee fee_per_cost clawback
    }
    AddNftUri { auto_submit: submits; nft_id uri fee fee_per_cost kind }
    AssignNftsToDid { auto_submit: submits; nft_ids did_id fee fee_per_cost }
    TransferDids {
        address: recipients, auto_submit: submits, confirmed_handles: confirmations;
        did_ids fee fee_per_cost clawback
    }
    NormalizeDids { auto_submit: submits; did_ids fee fee_per_cost }
    MintOption {
        auto_submit: submits;
        expiration_seconds underlying strike fee fee_per_cost deduct_fee
    }
    TransferOptions {
        address: recipients, auto_submit: submits, confirmed_handles: confirmations;
        option_ids fee fee_per_cost clawback
    }
    ExerciseOptions { auto_submit: submits; option_ids fee fee_per_cost }
    CancelOptions { auto_submit: submits; option_ids fee fee_per_cost }
    FinalizeClawback { auto_submit: submits; coin_ids fee fee_per_cost }
    ClaimClawback { auto_submit: submits; coin_ids fee fee_per_cost }
    CreateTransaction {
        actions: recipients, auto_submit: submits, confirmed_handles: confirmations;
        selected_coin_ids fee_per_cost
    }
    SignCoinSpends { auto_submit: never_submits; coin_spends partial aggregated_signature }
    ViewCoinSpends { ; coin_spends for_signing }
    SubmitTransaction { ; spend_bundle }
    MakeOffer {
        receive_address: recipients, confirmed_handles: confirmations;
        requested_assets offered_assets fee expires_at_second auto_import coin_ids
        pre_split_fee pre_split_fee_per_cost require_explicit_terms never_expires reserve_coins
    }
    MakePartialOffer {
        ;
        offered_asset requested_asset min_requested_amount required_fee expires_at_second
        fee fee_per_cost coin_ids require_explicit_terms
    }
    TakeOffer { auto_submit: submits; offer amount fee fee_per_cost }
    CombineOffers { ; offers }
    ViewOffer { ; offer }
    ImportOffer { ; offer }
    GetOffers { ; offset limit status kind find_value find_side sort_mode ascending }
    GetOffersForAsset { ; asset_id }
    GetOffer { ; offer_id }
    DeleteOffer { ; offer_id }
    CancelOffer { auto_submit: submits; offer_id fee fee_per_cost coin_ids }
    CancelOffers { auto_submit: submits; offer_ids fee fee_per_cost coin_ids }
    GetPeers {}
    GetUserThemes {}
    GetUserTheme { nft_id: plain_nft_id }
    SaveUserTheme { ; nft_id }
    DeleteUserTheme { ; nft_id }
    RemovePeer { ; ip ban }
    AddPeer { ; ip }
    SetDiscoverPeers { ; discover_peers }
    SetMempoolDiscovery { ; mempool_discovery }
    SetTargetPeers { ; target_peers }
    SetNetwork { ; name }
    SetNetworkOverride { fingerprint: wallet; name }
    GetNetworks {}
    GetNetwork {}
    SetDeltaSync { ; delta_sync }
    SetDeltaSyncOverride { fingerprint: wallet; delta_sync }
    SetChangeAddress { fingerprint: wallet; change_address }
    SetTransactionExpiration { ; seconds }
    ResyncCat { ; asset_id }
    UpdateCat { ; record }
    UpdateDid { ; did_id name visible }
    UpdateOption { ; option_id visible }
    UpdateNft { ; nft_id visible }
    UpdateNftCollection { ; collection_id visible }
    RedownloadNft { ; nft_id }
    IncreaseDerivationIndex { ; hardened unhardened index }
    IsAssetOwned { ; asset_id }
    GetXchUsdPrice {}
    GetFeeRate {}
    GetAssetBalance { ; kind asset_id }
    GetAssetCoins { ; kind asset_id included_locked offset limit }
    FilterUnlockedCoins { ; coin_ids }
    SignMessageWithPublicKey { ; message public_key }
    SendTransactionImmediately { ; spend_bundle }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sage_api_macro::impl_endpoints;
    use serde_json::{Value, json};

    use super::*;
    use crate::{Access, HOST_OPERATIONS, operations, policy_for};

    impl_endpoints! {
        /// Reads an endpoint's request with whatever the gate would read from it.
        fn read<R>(operation: &str, request: Value, read: impl FnOnce(&RequestFacts<'_>) -> R) -> R {
            (repeat
                if operation == endpoint_string {
                    let request: sage_api::Endpoint = serde_json::from_value(request)
                        .unwrap_or_else(|error| panic!("{operation}: {error}"));
                    return read(&request.facts());
                }
            )
            panic!("{operation} is not an endpoint")
        }
    }

    /// A request that any preparable operation can read, paying `recipient`.
    fn preparable_request(recipient: &str, auto_submit: bool) -> Value {
        json!({
            "address": recipient, "addresses": [recipient],
            "payments": [{"address": recipient, "amount": 1, "memos": ["@memo"]}],
            "asset_id": "ab", "coin_ids": [], "did_id": null, "did_ids": [], "kind": "data",
            "max_coins": 2, "nft_id": "nft1", "nft_ids": [], "offer_id": "ab", "offer_ids": [],
            "option_ids": [], "output_count": 2, "uri": "https://a", "memos": ["@memo"],
            "amount": 1, "fee": 0, "auto_submit": auto_submit
        })
    }

    fn preparable() -> impl Iterator<Item = &'static str> {
        operations().filter(|op| matches!(policy_for(op), Some(Access::Grant(p)) if p.preparable))
    }

    /// The preparable operations whose request matches.
    fn preparable_where(
        request: &Value,
        matches: impl Fn(&RequestFacts<'_>) -> bool,
    ) -> BTreeSet<&'static str> {
        preparable()
            .filter(|operation| read(operation, request.clone(), &matches))
            .collect()
    }

    fn uses_handles(request: &RequestFacts<'_>) -> bool {
        request.uses_handles()
    }

    fn pays_plain_addresses(request: &RequestFacts<'_>) -> bool {
        request.pays_plain_addresses()
    }

    #[test]
    fn every_preparable_operation_says_whether_it_submits() {
        let all: BTreeSet<_> = preparable().collect();
        for auto_submit in [false, true] {
            let request = preparable_request("xch1a", auto_submit);
            let found = preparable_where(&request, |r| r.auto_submit == Some(auto_submit));
            assert_eq!(found, all);
        }
    }

    #[test]
    fn handles_are_found_in_every_preparable_operation_that_pays_someone() {
        let pays: BTreeSet<_> = [
            "send_xch",
            "bulk_send_xch",
            "send_cat",
            "bulk_send_cat",
            "multi_send",
            "transfer_nfts",
            "transfer_dids",
            "transfer_options",
        ]
        .into();
        for handle in ["@alice", " @alice"] {
            let request = preparable_request(handle, false);
            assert_eq!(preparable_where(&request, uses_handles), pays);
        }

        let mut request = preparable_request("xch1a", false);
        let none = preparable_where(&request, uses_handles);
        assert!(none.is_empty(), "{none:?}");
        let plain = preparable_where(&request, pays_plain_addresses);
        assert_eq!(plain, pays);

        request["confirmed_handles"] = json!([{"handle": "@alice", "address": "xch1a"}]);
        assert_eq!(preparable_where(&request, uses_handles), pays);
    }

    #[test]
    fn mints_and_actions_say_who_they_pay() {
        let mint = json!({
            "address": "a", "royalty_address": "b", "data_uris": [], "metadata_uris": [],
            "license_uris": []
        });
        let recipients = |facts: &RequestFacts<'_>| facts.recipients.join(" ");
        let request = json!({"mints": [mint, mint], "did_id": "did", "fee": 0});
        assert_eq!(read("bulk_mint_nfts", request, recipients), "a b a b");

        let request = CreateTransaction {
            selected_coin_ids: vec![],
            actions: vec![
                Action::Send(SendAction {
                    id: Id::Xch,
                    address: "c".to_string(),
                    amount: Amount::Number(1),
                    clawback: None,
                    memos: vec![],
                }),
                Action::Fee(FeeAction {
                    amount: Amount::Number(1),
                }),
            ],
            fee_per_cost: None,
            auto_submit: false,
            confirmed_handles: vec![],
        };
        assert_eq!(recipients(&request.facts()), "c");
    }

    #[test]
    fn wallets_are_read_from_requests() {
        for operation in ["get_wallet", "get_wallet_address", "get_secret_key"] {
            let request = json!({"fingerprint": 7, "network_id": "mainnet"});
            let named = read(operation, request, |r| r.fingerprint);
            assert_eq!(named, Some(7), "{operation}");
        }
        assert_eq!(read("get_wallet", json!({}), |r| r.fingerprint), None);
    }

    /// Fields with these names always mean the same thing, so ignoring one is a mistake.
    #[test]
    fn fields_the_gate_needs_are_not_ignored() {
        // They look addresses up or watch them, without paying anyone.
        let not_paying = [
            "ImportWatchWallet",
            "AddWatchAddresses",
            "RemoveWatchAddresses",
            "CheckAddress",
            "LookupAddressHandles",
            "LookupAddressContacts",
        ];
        assert!(IGNORED_FIELDS.len() >= operations().count() - HOST_OPERATIONS.len());
        for (request, ignored) in IGNORED_FIELDS {
            for field in ["fingerprint", "auto_submit", "confirmed_handles", "refresh"] {
                assert!(!ignored.contains(&field), "{request} ignores {field}");
            }
            for field in ["address", "addresses", "payments", "receive_address"] {
                assert!(
                    !ignored.contains(&field) || not_paying.contains(request),
                    "{request} ignores {field}"
                );
            }
        }
    }

    #[test]
    fn get_handles_cannot_refresh_or_list_contacts() {
        let refused = |filter, refresh| {
            let request = GetHandles {
                filter,
                include_unverified: false,
                refresh,
                search: None,
                offset: 0,
                limit: 10,
            };
            request.facts().refused.is_some()
        };
        assert!(!refused(HandleFilterMode::All, false));
        assert!(!refused(HandleFilterMode::Owned, false));
        assert!(refused(HandleFilterMode::All, true));
        assert!(refused(HandleFilterMode::Contacts, false));
        assert!(refused(HandleFilterMode::Contacts, true));
    }

    #[test]
    fn signing_cannot_submit() {
        for auto_submit in [false, true] {
            let request = SignCoinSpends {
                coin_spends: vec![],
                auto_submit,
                partial: false,
                aggregated_signature: None,
            };
            assert_eq!(request.facts().refused.is_some(), auto_submit);
        }
    }

    #[test]
    fn a_theme_id_cannot_be_a_path() {
        let refused = |nft_id: &str| {
            let nft_id = nft_id.to_string();
            GetUserTheme { nft_id }.facts().refused.is_some()
        };
        for good in ["", "nft1qqqsyqcyq5rqwzqfpg9scrgwpugpzysn"] {
            assert!(!refused(good), "{good}");
        }
        for bad in ["/etc", "..", "../../x", "nft1abc/x", r"\\host\share", "C:"] {
            assert!(refused(bad), "{bad}");
        }
    }
}
