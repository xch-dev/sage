use async_trait::async_trait;
use sage_api::GetDerivations;
use sage_auth::Session;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    BridgeHandleResult, BridgeMethod, BridgeMethodCapability, RustBridgeRequest,
    parse_optional_params, wallet_method_error,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletGetPublicKeys;

#[derive(Debug, Clone, Copy, Default, Deserialize, Type)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub struct WalletGetPublicKeysParams {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: Option<u32>,
    #[serde(default)]
    pub hardened: Option<bool>,
}

impl From<WalletGetPublicKeysParams> for GetDerivations {
    fn from(params: WalletGetPublicKeysParams) -> Self {
        Self {
            limit: params.limit.unwrap_or(10),
            offset: params.offset.unwrap_or(0),
            hardened: params.hardened.unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(transparent)]
pub struct WalletGetPublicKeysResult(pub Vec<String>);

#[async_trait]
impl BridgeMethod for WalletGetPublicKeys {
    fn name(&self) -> &'static str {
        "wallet.getPublicKeys"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("get_public_keys")
    }

    async fn handle_wallet(
        &self,
        session: Session,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: WalletGetPublicKeysParams = parse_optional_params(self, request)?;
        let response = session
            .get_public_keys(params.into())
            .await
            .map_err(|err| wallet_method_error(self, err))?;

        Ok(Box::new(WalletGetPublicKeysResult(response)))
    }
}
