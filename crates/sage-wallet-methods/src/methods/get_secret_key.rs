use async_trait::async_trait;
use sage_api::{GetSecretKey, GetWallet};
use sage_auth::{Gate, Refusal};
use serde::Deserialize;

use crate::{CallError, MethodParams, WalletCall, WalletCallMethod, WalletMethod, method_error};

#[derive(Debug, Clone, Copy)]
pub struct WalletGetSecretKey;

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletGetSecretKeyParams {}

#[async_trait]
impl WalletMethod for WalletGetSecretKey {
    fn name(&self) -> &'static str {
        "wallet.getSecretKey"
    }

    fn operation(&self) -> &'static str {
        "get_secret_key"
    }

    fn call_method(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletGetSecretKey {
    /// Names the open wallet, which the user is shown.
    async fn call(&self, gate: &Gate, params: MethodParams<'_>) -> Result<WalletCall, CallError> {
        let _params: WalletGetSecretKeyParams = params.optional(self.name())?;
        let fingerprint = gate
            .lookups()
            .get_wallet(GetWallet { fingerprint: None })
            .await
            .map_err(|err| method_error(self, err))?
            .wallet
            .ok_or_else(|| {
                CallError::from_gate(self.name(), Refusal::NoWallet.into(), false, |err| {
                    self.wallet_error(err)
                })
            })?
            .fingerprint;

        Ok(WalletCall::GetSecretKey(GetSecretKey { fingerprint }))
    }
}
