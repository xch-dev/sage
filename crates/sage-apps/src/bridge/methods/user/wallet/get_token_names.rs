use async_trait::async_trait;
use sage::Sage;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    BridgeContext, BridgeHandleResult, BridgeMethod, BridgeMethodCapability,
    BridgeMethodHandleError, BridgeTools, RustBridgeRequest, UserBridgeCapability,
    parse_required_params, require_scoped_fingerprint,
};

const MAX_TOKEN_IDS: usize = 1000;

#[derive(Debug, Clone, Copy)]
pub struct WalletGetTokenNames;

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletGetTokenNamesParams {
    /// Up to 1,000 nonzero CAT asset IDs (64 hex digits each) or null for XCH.
    /// Filter out nft1…, did:chia:1… and option1… addresses first.
    /// An invalid ID rejects the entire request.
    pub asset_ids: Vec<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletTokenName {
    /// The requested asset ID, or null for XCH.
    pub asset_id: Option<String>,
    /// The name saved in the selected wallet, including any user edits.
    pub name: Option<String>,
    /// The ticker saved in the selected wallet, including any user edits.
    pub ticker: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct WalletGetTokenNamesResult {
    /// One entry per requested ID, in order. A valid hash with no matching
    /// token has a null name and ticker.
    pub results: Vec<WalletTokenName>,
}

impl WalletGetTokenNamesParams {
    async fn lookup(
        self,
        ctx: &BridgeContext<'_>,
        sage: &Sage,
    ) -> Result<WalletGetTokenNamesResult, BridgeMethodHandleError> {
        if self.asset_ids.len() > MAX_TOKEN_IDS {
            return Err(BridgeMethodHandleError::invalid_request(format!(
                "assetIds must contain at most {MAX_TOKEN_IDS} IDs"
            )));
        }

        let mut hashes = Vec::with_capacity(self.asset_ids.len());
        for id in &self.asset_ids {
            let mut hash = [0; 32];
            if let Some(id) = id {
                hex::decode_to_slice(id, &mut hash).map_err(|_| {
                    BridgeMethodHandleError::invalid_request("expected a 64-digit hex CAT asset ID")
                })?;
                if hash == [0; 32] {
                    return Err(BridgeMethodHandleError::invalid_request(
                        "use null for XCH instead of the zero asset ID",
                    ));
                }
            }
            hashes.push(hash.into());
        }

        let wallet = sage.wallet().map_err(|_| {
            BridgeMethodHandleError::invalid_request("no wallet is currently selected")
        })?;
        require_scoped_fingerprint(ctx, Some(wallet.fingerprint))?;

        let names = wallet.db.token_names(&hashes).await.map_err(|err| {
            BridgeMethodHandleError::internal_error(format!("failed to read token names: {err}"))
        })?;
        let results = self
            .asset_ids
            .into_iter()
            .zip(names)
            .map(|(asset_id, (name, ticker))| WalletTokenName {
                asset_id,
                name,
                ticker,
            })
            .collect();
        Ok(WalletGetTokenNamesResult { results })
    }
}

#[async_trait]
impl BridgeMethod for WalletGetTokenNames {
    fn name(&self) -> &'static str {
        "wallet.getTokenNames"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::user(UserBridgeCapability::WalletGetTokenNames)
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: WalletGetTokenNamesParams = parse_required_params(self, request)?;
        let sage = tools.app_state.read().await;
        Ok(Box::new(params.lookup(&ctx, &sage).await?))
    }
}

#[cfg(test)]
mod tests {
    use rustls::crypto::aws_lc_rs::default_provider;
    use sage_api::{GetToken, ImportWatchWallet, UpdateCat};
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;
    use crate::{SageAppWalletScope, test_user_app};

    #[tokio::test]
    async fn reads_edited_labels_only_from_the_scoped_wallet() -> anyhow::Result<()> {
        let _ = default_provider().install_default();
        let dir = tempdir()?;
        let mut sage = Sage::new(dir.path(), true);
        sage.config.network.discover_peers = false;
        let _events = sage.initialize().await?;
        let watch = sage
            .import_watch_wallet(ImportWatchWallet {
                name: "Test".into(),
                addresses: vec![
                    "xch1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq2u30kz".into(),
                ],
                login: true,
                emoji: None,
            })
            .await?;
        let capabilities = [UserBridgeCapability::WalletGetTokenNames];
        let (app, _app_dir) = test_user_app(
            SageAppWalletScope::SelectedWallets {
                fingerprints: vec![watch.fingerprint],
            },
            &capabilities,
            &capabilities,
        );
        let ctx = BridgeContext { app: &app };
        let wallet = sage.wallet()?;
        let mut cat = wallet.db.asset([0; 32].into()).await?.unwrap();
        cat.hash = [0xab; 32].into();
        cat.name = Some("Original".into());
        cat.ticker = None;
        cat.precision = 3;
        wallet.db.insert_asset(cat).await?;

        let id = "AB".repeat(32);
        let unknown = "cd".repeat(32);
        let params: WalletGetTokenNamesParams = serde_json::from_value(json!({
            "assetIds": [id, null, unknown, id]
        }))?;
        let before = params.clone().lookup(&ctx, &sage).await.unwrap();
        assert_eq!(before.results[0].name.as_deref(), Some("Original"));
        assert_eq!(before.results[0].ticker, None);

        // Rename through the same command as the token editor.
        let mut record = sage
            .get_token(GetToken {
                asset_id: Some(id.clone()),
            })
            .await?
            .token
            .unwrap();
        record.name = Some("My garden 🌱".into());
        record.ticker = Some("LEAF".into());
        record.visible = false;
        sage.update_cat(UpdateCat { record }).await?;

        let after = params.clone().lookup(&ctx, &sage).await.unwrap();
        let edited = json!({ "assetId": id, "name": "My garden 🌱", "ticker": "LEAF" });
        assert_eq!(
            serde_json::to_value(after)?,
            json!({ "results": [
                edited,
                { "assetId": null, "name": "Chia", "ticker": "XCH" },
                { "assetId": unknown, "name": null, "ticker": null },
                edited
            ] })
        );

        let batch = WalletGetTokenNamesParams {
            asset_ids: vec![None; 1_000],
        };
        assert_eq!(
            batch.lookup(&ctx, &sage).await.unwrap().results.len(),
            1_000
        );

        // The app was enabled for the first wallet only.
        sage.import_watch_wallet(ImportWatchWallet {
            name: "Other".into(),
            addresses: vec![
                "txch1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszf0rpn".into(),
            ],
            login: true,
            emoji: None,
        })
        .await?;
        let error = params.lookup(&ctx, &sage).await.unwrap_err();
        assert!(error.message.contains("not in app wallet scope"));
        Ok(())
    }

    #[tokio::test]
    async fn rejects_invalid_token_requests() {
        let _ = default_provider().install_default();
        let dir = tempdir().unwrap();
        let sage = Sage::new(dir.path(), true);
        let (app, _app_dir) = test_user_app(SageAppWalletScope::AllWallets, &[], &[]);
        let ctx = BridgeContext { app: &app };
        let mixed_batch = |address: &str| {
            (
                vec![Some("ab".repeat(32)), Some(address.into())],
                "64-digit hex",
            )
        };
        for (asset_ids, expected) in [
            (vec![Some("ab".into())], "64-digit hex"),
            (vec![Some("zz".repeat(32))], "64-digit hex"),
            // Valid non-token addresses for the same 32-byte hash.
            mixed_batch("nft1ehxumnwdehxumnwdehxumnwdehxumnwdehxumnwdehxumnwdehxscu9kvc"),
            mixed_batch("did:chia:1ehxumnwdehxumnwdehxumnwdehxumnwdehxumnwdehxumnwdehxsf82d2t"),
            mixed_batch("option1ehxumnwdehxumnwdehxumnwdehxumnwdehxumnwdehxumnwdehxs83xdfc"),
            (vec![Some("00".repeat(32))], "use null for XCH"),
            (vec![None; 1_001], "at most 1000"),
        ] {
            let error = WalletGetTokenNamesParams { asset_ids }
                .lookup(&ctx, &sage)
                .await
                .unwrap_err();
            assert_eq!(error.code, "invalid_request");
            assert!(error.message.contains(expected), "{}", error.message);
        }
        assert!(
            serde_json::from_value::<WalletGetTokenNamesParams>(json!({
                "assetIds": [null], "fingerprint": 123
            }))
            .is_err()
        );
    }
}
