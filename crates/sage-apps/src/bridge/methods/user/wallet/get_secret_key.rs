use async_trait::async_trait;
use sage_api::{GetSecretKey, GetWallet};
use sage_auth::{Gate, Refusal};
use serde::Deserialize;

use crate::{
    BridgeMethod, BridgeMethodCapability, BridgeMethodHandleError, RustBridgeRequest, WalletCall,
    WalletCallMethod, gate_error, parse_optional_params, wallet_method_error,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletGetSecretKey;

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletGetSecretKeyParams {}

#[async_trait]
impl BridgeMethod for WalletGetSecretKey {
    fn name(&self) -> &'static str {
        "wallet.getSecretKey"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("get_secret_key")
    }

    fn wallet_call(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletGetSecretKey {
    /// Names the open wallet, which the user is shown.
    async fn call(
        &self,
        gate: &Gate,
        request: &RustBridgeRequest,
    ) -> Result<WalletCall, BridgeMethodHandleError> {
        let _params: WalletGetSecretKeyParams = parse_optional_params(self, request)?;
        let fingerprint = gate
            .owner()
            .get_wallet(GetWallet { fingerprint: None })
            .await
            .map_err(|err| wallet_method_error(self, err))?
            .wallet
            .ok_or_else(|| {
                gate_error(self, Refusal::NoWallet.into(), false, |err| {
                    self.wallet_error(err)
                })
            })?
            .fingerprint;

        Ok(WalletCall::GetSecretKey(GetSecretKey { fingerprint }))
    }
}
