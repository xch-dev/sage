use async_trait::async_trait;
use sage_auth::Session;
use serde::{Deserialize, Serialize};
use specta::Type;
use utoipa::ToSchema;

use crate::{CallResult, MethodError, MethodParams, WalletMethod, method_error};

const MAX_TOKEN_IDS: usize = 1000;

#[derive(Debug, Clone, Copy)]
pub struct WalletGetTokenNames;

#[derive(Debug, Clone, Deserialize, Type, ToSchema)]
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
    fn hashes(&self) -> Result<Vec<[u8; 32]>, MethodError> {
        if self.asset_ids.len() > MAX_TOKEN_IDS {
            return Err(MethodError::invalid_request(format!(
                "assetIds must contain at most {MAX_TOKEN_IDS} IDs"
            )));
        }

        let mut hashes = Vec::with_capacity(self.asset_ids.len());
        for id in &self.asset_ids {
            let mut hash = [0; 32];
            if let Some(id) = id {
                hex::decode_to_slice(id, &mut hash).map_err(|_| {
                    MethodError::invalid_request("expected a 64-digit hex CAT asset ID")
                })?;
                if hash == [0; 32] {
                    return Err(MethodError::invalid_request(
                        "use null for XCH instead of the zero asset ID",
                    ));
                }
            }
            hashes.push(hash);
        }

        Ok(hashes)
    }
}

#[async_trait]
impl WalletMethod for WalletGetTokenNames {
    fn name(&self) -> &'static str {
        "wallet.getTokenNames"
    }

    fn operation(&self) -> &'static str {
        "get_token_names"
    }

    async fn run(&self, session: Session, params: MethodParams<'_>) -> CallResult {
        let params: WalletGetTokenNamesParams = params.required(self.name())?;
        let names = session
            .get_token_names(params.hashes()?)
            .await
            .map_err(|err| method_error(self, err))?;
        let results = params
            .asset_ids
            .into_iter()
            .zip(names)
            .map(|(asset_id, (name, ticker))| WalletTokenName {
                asset_id,
                name,
                ticker,
            })
            .collect();
        Ok(Box::new(WalletGetTokenNamesResult { results }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_invalid_token_requests() {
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
                .hashes()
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
