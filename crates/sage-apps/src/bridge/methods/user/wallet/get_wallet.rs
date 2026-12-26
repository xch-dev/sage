use async_trait::async_trait;
use sage_api::GetWallet;
use serde::Deserialize;

use crate::{
    BridgeContext, BridgeHandleResult, BridgeMethod, BridgeMethodCapability, BridgeTools,
    RustBridgeRequest, parse_optional_params, wallet_method_error,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletGetWallet;

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletGetWalletParams {}

#[async_trait]
impl BridgeMethod for WalletGetWallet {
    fn name(&self) -> &'static str {
        "wallet.getWallet"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("get_wallet")
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let _params: WalletGetWalletParams = parse_optional_params(self, request)?;

        let result = tools
            .session(ctx.app)
            .get_wallet(GetWallet { fingerprint: None })
            .await
            .map_err(|err| wallet_method_error(self, err))?;

        Ok(Box::new(result))
    }
}
