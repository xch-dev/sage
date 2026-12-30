use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Declares every capability once: variant, key, label, description, reveals secrets and
/// externally observable. The variant is the key in Pascal case.
macro_rules! capabilities {
    ($($variant:ident, $key:literal, $label:literal, $desc:literal, $secrets:literal, $external:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[cfg_attr(feature = "tauri", derive(specta::Type))]
        pub enum Capability {
            $(
                #[cfg_attr(feature = "tauri", specta(rename = $key))]
                $variant,
            )*
        }

        impl Capability {
            pub const ALL: &'static [Capability] = &[$(Capability::$variant,)*];

            pub fn key(self) -> &'static str {
                match self {
                    $(Capability::$variant => $key,)*
                }
            }

            pub fn label(self) -> &'static str {
                match self {
                    $(Capability::$variant => $label,)*
                }
            }

            pub fn description(self) -> &'static str {
                match self {
                    $(Capability::$variant => $desc,)*
                }
            }

            /// Whether the capability exposes wallet secrets.
            pub fn reveals_secrets(self) -> bool {
                match self {
                    $(Capability::$variant => $secrets,)*
                }
            }

            /// Whether using it can reveal something to, or act on, a party outside the wallet.
            /// Fixed requests that the caller can't influence, such as the XCH price, don't count.
            pub fn externally_observable(self) -> bool {
                match self {
                    $(Capability::$variant => $external,)*
                }
            }

            fn from_canonical_key(key: &str) -> Option<Self> {
                match key {
                    $($key => Some(Capability::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

capabilities! {
    WalletGetWallet, "wallet.get_wallet", "Read wallet", "Read public information about the selected wallet.", false, false;
    WalletGetWallets, "wallet.get_wallets", "List wallets", "List the wallets Sage has, with their names and fingerprints.", false, false;
    WalletGetAddress, "wallet.get_address", "Read wallet address", "Read the wallet's current receive address.", false, false;
    WalletGetSyncStatus, "wallet.get_sync_status", "Read sync status", "Read wallet sync status and the current balance summary.", false, false;
    WalletGetVersion, "wallet.get_version", "Read wallet version", "Read the current Sage wallet version.", false, false;
    WalletGetXchUsdPrice, "wallet.get_xch_usd_price", "Read XCH/USD price", "Read the current estimated XCH price in USD.", false, false;
    WalletCheckAddress, "wallet.check_address", "Check address", "Check whether an address belongs to this wallet.", false, false;
    WalletResolveHandle, "wallet.resolve_handle", "Resolve XCHandles", "Look up XCHandles handles, which sends them to the XCHandles API, and verify them against the blockchain.", false, true;
    WalletGetHandles, "wallet.get_handles", "Read known XCHandles", "Read the XCHandles handles Sage has already verified on this network, in any wallet, including which ones this wallet owns and which handles point to an address.", false, false;
    WalletGetContacts, "wallet.get_contacts", "Read address book", "Read the contacts in the address book, which every wallet on this network shares.", false, false;
    WalletGetDerivations, "wallet.get_derivations", "Read derivations", "Read wallet derivation records and addresses.", false, false;
    WalletGetSpendableCoinCount, "wallet.get_spendable_coin_count", "Read spendable coin count", "Read the number of spendable coins in the wallet.", false, false;
    WalletGetCoinsByIds, "wallet.get_coins_by_ids", "Read coins by IDs", "Read specific wallet coin records by coin ID.", false, false;
    WalletGetCoins, "wallet.get_coins", "Read coins", "List wallet coins.", false, false;
    WalletGetAreCoinsSpendable, "wallet.get_are_coins_spendable", "Check coins are spendable", "Check whether specific coins are spendable.", false, false;
    WalletGetPendingTransactions, "wallet.get_pending_transactions", "Read pending transactions", "Read pending wallet transactions.", false, false;
    WalletGetTransaction, "wallet.get_transaction", "Read transaction", "Read a wallet transaction by height.", false, false;
    WalletGetTransactions, "wallet.get_transactions", "Read transactions", "List wallet transactions.", false, false;
    WalletGetTokens, "wallet.get_tokens", "Read tokens", "Read the wallet's token balances, including XCH, and whether it owns an asset.", false, false;
    WalletGetNfts, "wallet.get_nfts", "Read NFTs", "Read the wallet's NFTs and collections.", false, false;
    WalletGetDids, "wallet.get_dids", "Read DIDs", "Read the wallet's DIDs.", false, false;
    WalletGetOptions, "wallet.get_options", "Read options", "Read the wallet's option contracts.", false, false;
    WalletGetOffers, "wallet.get_offers", "Read offers", "Read the offers the wallet has made or taken.", false, false;
    WalletInspect, "wallet.inspect", "Inspect offers and spends", "Decode offers and coin spends, and ask a peer about an NFT the caller names. Decoding can fetch NFT data from web addresses in them, and caches it.", false, true;
    WalletGetDatabaseStats, "wallet.get_database_stats", "Read database statistics", "Read statistics about the wallet database.", false, false;
    WalletGetNodeInfo, "wallet.get_node_info", "Read node and network info", "Read connected peers, networks, the fee rate and user themes.", false, false;
    WalletSendXch, "wallet.send_xch", "Send XCH", "Send XCH from the wallet.", false, true;
    WalletBulkSendXch, "wallet.bulk_send_xch", "Send XCH in bulk", "Send XCH to several addresses at once.", false, true;
    WalletSendCats, "wallet.send_cats", "Send tokens", "Send CAT tokens to one or more addresses.", false, true;
    WalletMultiSend, "wallet.multi_send", "Send XCH and tokens together", "Send any mix of XCH and CAT tokens in one transaction.", false, true;
    WalletTransferNfts, "wallet.transfer_nfts", "Transfer NFTs", "Transfer NFTs to another address.", false, true;
    WalletTransferDids, "wallet.transfer_dids", "Transfer DIDs", "Transfer DIDs to another address.", false, true;
    WalletTransferOptions, "wallet.transfer_options", "Transfer options", "Transfer option contracts to another address.", false, true;
    WalletManageClawbacks, "wallet.manage_clawbacks", "Manage clawbacks", "Claim XCH sent to the wallet with a clawback, and finalize XCH and CAT sends that have one.", false, true;
    WalletManageCoins, "wallet.manage_coins", "Combine and split coins", "Combine or split the wallet's coins, which can also take back sends that have a clawback.", false, true;
    WalletNormalizeDids, "wallet.normalize_dids", "Normalize DIDs", "Normalize the wallet's DIDs.", false, true;
    WalletIssueCats, "wallet.issue_cats", "Issue tokens", "Issue new CAT tokens.", false, true;
    WalletCreateDids, "wallet.create_dids", "Create DIDs", "Create new DIDs.", false, true;
    WalletMintNfts, "wallet.mint_nfts", "Mint NFTs", "Mint new NFTs.", false, true;
    WalletMintOptions, "wallet.mint_options", "Mint options", "Mint option contracts, which lock up the wallet's assets.", false, true;
    WalletEditNfts, "wallet.edit_nfts", "Edit NFTs", "Add URIs to NFTs and assign them to DIDs.", false, true;
    WalletExerciseOptions, "wallet.exercise_options", "Exercise options", "Exercise option contracts, which pays their strike price.", false, true;
    WalletCancelOptions, "wallet.cancel_options", "Cancel options", "Cancel option contracts the wallet minted and take back their assets.", false, true;
    WalletCreateTransaction, "wallet.create_transaction", "Create transactions", "Build transactions with any mix of sends, mints and other actions, and optionally sign and submit them.", false, true;
    WalletSignCoinSpends, "wallet.sign_coin_spends", "Sign coin spends", "Sign custom coin spends.", false, true;
    WalletSubmitTransaction, "wallet.submit_transaction", "Submit transactions", "Submit signed transactions to the Chia network.", false, true;
    WalletMakeOffers, "wallet.make_offers", "Make offers", "Make offers from the wallet's coins.", false, true;
    WalletTakeOffers, "wallet.take_offers", "Take offers", "Take offers using the wallet's coins.", false, true;
    WalletCancelOffers, "wallet.cancel_offers", "Cancel offers", "Cancel the wallet's offers.", false, true;
    WalletEditOffers, "wallet.edit_offers", "Import and delete offers", "Import offers into the wallet and delete stored offers. Importing can contact outside servers for NFT data.", false, true;
    WalletEditContacts, "wallet.edit_contacts", "Edit address book", "Add, update, delete and import contacts.", false, false;
    WalletEditCatRecords, "wallet.edit_cat_records", "Edit token records", "Update how tokens are shown and refresh their details, which can contact outside servers.", false, true;
    WalletEditDidRecords, "wallet.edit_did_records", "Edit DID records", "Rename, show and hide DIDs in Sage.", false, false;
    WalletEditOptionRecords, "wallet.edit_option_records", "Edit option records", "Show and hide option contracts in Sage.", false, false;
    WalletEditNftRecords, "wallet.edit_nft_records", "Edit NFT records", "Show and hide NFTs and collections in Sage, and download NFT data again, which contacts outside servers.", false, true;
    WalletGetPublicKeys, "wallet.get_public_keys", "Read wallet public keys", "Read public keys derived by the active wallet.", false, false;
    WalletGetAssetBalance, "wallet.get_asset_balance", "Read wallet asset balance", "Read confirmed and spendable balances for XCH, CAT, DID or NFT assets.", false, false;
    WalletGetTokenNames, "wallet.get_token_names", "Read saved token names and tickers", "Look up token names and tickers in the selected wallet, including edits and hidden tokens.", false, false;
    WalletGetAssetCoins, "wallet.get_asset_coins", "Read wallet asset coins", "List spendable XCH, CAT, DID or NFT coins.", false, false;
    WalletFilterUnlockedCoins, "wallet.filter_unlocked_coins", "Filter unlocked wallet coins", "Check which supplied coin IDs are currently spendable.", false, false;
    WalletCreateOffer, "wallet.create_offer", "Create offers with royalties", "Create offers from the wallet's coins, listed on the Offers page with their coins reserved.", false, true;
    WalletSignMessage, "wallet.sign_message", "Sign wallet messages", "Sign a message with a wallet key.", false, true;
    WalletSendTransaction, "wallet.send_transaction", "Broadcast wallet transactions", "Submit an already signed spend bundle to the Chia network.", false, true;
    WalletGetSecretKey, "wallet.get_secret_key", "Read wallet secret key", "Read wallet secrets, including the mnemonic or private key when available.", true, false;
    WalletSendXchAutoSubmit, "wallet.send_xch_auto_submit", "Automatic XCH send", "Submit XCH transactions without asking for approval each time.", false, false;
    WalletPrepareTransactions, "wallet.prepare_transactions", "Prepare transactions", "Build unsigned sends, coin, asset and offer cancellation transactions, without signing or submitting them. Recipients must be addresses, not handles.", false, true;
}

impl Capability {
    /// Whether only apps may hold it. Checked when a grant is saved and again on every use.
    pub fn is_app_only(self) -> bool {
        self.reveals_secrets()
            || matches!(
                self,
                Self::WalletSendXchAutoSubmit | Self::WalletGetTokenNames
            )
    }

    /// Parses a key, including aliases from older grants.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "wallet.get_key" => Some(Capability::WalletGetWallet),
            _ => Self::from_canonical_key(key),
        }
    }
}

impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = String::deserialize(deserializer)?;
        Self::from_key(&key)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown capability `{key}`")))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;

    /// Every wallet key Sage Apps stored before this crate. Never remove one.
    const APPS_KEYS: &[&str] = &[
        "wallet.get_wallet",
        "wallet.get_key",
        "wallet.get_secret_key",
        "wallet.send_xch",
        "wallet.send_xch_auto_submit",
        "wallet.get_sync_status",
        "wallet.get_version",
        "wallet.get_xch_usd_price",
        "wallet.check_address",
        "wallet.resolve_handle",
        "wallet.get_handles",
        "wallet.get_contacts",
        "wallet.filter_unlocked_coins",
        "wallet.get_asset_coins",
        "wallet.get_asset_balance",
        "wallet.get_token_names",
        "wallet.sign_coin_spends",
        "wallet.create_offer",
        "wallet.sign_message",
        "wallet.send_transaction",
        "wallet.get_public_keys",
        "wallet.get_derivations",
        "wallet.get_spendable_coin_count",
        "wallet.get_coins_by_ids",
        "wallet.get_coins",
        "wallet.get_pending_transactions",
        "wallet.get_transaction",
        "wallet.get_transactions",
    ];

    #[test]
    fn keys_used_by_apps_still_parse() {
        for key in APPS_KEYS {
            let parsed = Capability::from_key(key).unwrap_or_else(|| panic!("{key}"));
            assert_eq!(
                serde_json::from_value::<Capability>(json!(key)).unwrap(),
                parsed
            );
            if *key != "wallet.get_key" {
                assert_eq!(parsed.key(), *key);
            }
        }
    }

    /// Older apps were granted this to read the wallet, never its secrets.
    #[test]
    fn the_old_wallet_key_only_reads_the_wallet() {
        let parsed = Capability::from_key("wallet.get_key").unwrap();
        assert_eq!(parsed, Capability::WalletGetWallet);
        assert_eq!(json!(parsed), json!("wallet.get_wallet"));
    }

    #[test]
    fn variants_are_the_pascal_case_key() {
        for c in Capability::ALL {
            let pascal: String = c
                .key()
                .split(['.', '_'])
                .map(|w| w[..1].to_uppercase() + &w[1..])
                .collect();
            assert_eq!(format!("{c:?}"), pascal);
        }
    }

    #[test]
    fn secrets_and_external_flags() {
        let secrets: Vec<_> = Capability::ALL
            .iter()
            .filter(|c| c.reveals_secrets())
            .collect();
        assert_eq!(secrets, [&Capability::WalletGetSecretKey]);
        // Auto-submit changes how a send is approved, not who can see it.
        assert!(!Capability::WalletSendXchAutoSubmit.externally_observable());
        let external: BTreeSet<_> = Capability::ALL
            .iter()
            .filter(|c| c.externally_observable())
            .map(|c| c.key())
            .collect();
        assert_eq!(
            external,
            BTreeSet::from([
                "wallet.resolve_handle",
                "wallet.inspect",
                "wallet.send_xch",
                "wallet.bulk_send_xch",
                "wallet.send_cats",
                "wallet.multi_send",
                "wallet.transfer_nfts",
                "wallet.transfer_dids",
                "wallet.transfer_options",
                "wallet.manage_clawbacks",
                "wallet.manage_coins",
                "wallet.normalize_dids",
                "wallet.issue_cats",
                "wallet.create_dids",
                "wallet.mint_nfts",
                "wallet.mint_options",
                "wallet.edit_nfts",
                "wallet.exercise_options",
                "wallet.cancel_options",
                "wallet.create_transaction",
                "wallet.sign_coin_spends",
                "wallet.submit_transaction",
                "wallet.make_offers",
                "wallet.take_offers",
                "wallet.cancel_offers",
                "wallet.edit_offers",
                "wallet.edit_cat_records",
                "wallet.edit_nft_records",
                "wallet.create_offer",
                "wallet.sign_message",
                "wallet.send_transaction",
                "wallet.prepare_transactions",
            ])
        );
    }

    #[test]
    fn only_apps_may_hold_secrets_token_names_and_automatic_sends() {
        let app_only: Vec<_> = Capability::ALL.iter().filter(|c| c.is_app_only()).collect();
        assert_eq!(
            app_only,
            [
                &Capability::WalletGetTokenNames,
                &Capability::WalletGetSecretKey,
                &Capability::WalletSendXchAutoSubmit
            ]
        );
    }

    #[test]
    fn every_capability_is_complete_and_unique() {
        let keys: BTreeSet<_> = Capability::ALL.iter().map(|c| c.key()).collect();
        assert_eq!(keys.len(), Capability::ALL.len());
        assert_eq!(keys.len(), 66);
        for c in Capability::ALL {
            assert_eq!(Capability::from_key(c.key()), Some(*c));
            assert_eq!(serde_json::to_value(c).unwrap(), json!(c.key()));
            assert!(!c.label().is_empty() && !c.description().is_empty());
        }
    }

    #[cfg(feature = "tauri")]
    #[test]
    fn specta_names_match_the_keys() {
        let exported =
            specta_typescript::export::<Capability>(&specta_typescript::Typescript::default())
                .unwrap();
        let keys: BTreeSet<_> = exported.split('"').skip(1).step_by(2).collect();
        assert_eq!(keys, Capability::ALL.iter().map(|c| c.key()).collect());
    }
}
