use async_trait::async_trait;
use sage_api::GetWallet;
use sage_auth::Session;
use serde::Deserialize;

use crate::{CallResult, MethodParams, WalletMethod, method_error};

#[derive(Debug, Clone, Copy)]
pub struct WalletGetWallet;

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletGetWalletParams {}

#[async_trait]
impl WalletMethod for WalletGetWallet {
    fn name(&self) -> &'static str {
        "wallet.getWallet"
    }

    fn operation(&self) -> &'static str {
        "get_wallet"
    }

    async fn run(&self, session: Session, params: MethodParams<'_>) -> CallResult {
        let _params: WalletGetWalletParams = params.optional(self.name())?;

        let result = session
            .get_wallet(GetWallet { fingerprint: None })
            .await
            .map_err(|err| method_error(self, err))?;

        Ok(Box::new(result))
    }
}
