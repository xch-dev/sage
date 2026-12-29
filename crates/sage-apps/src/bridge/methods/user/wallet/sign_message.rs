use async_trait::async_trait;
use sage_api::wallet_connect::{SignMessageWithPublicKey, SignMessageWithPublicKeyResponse};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    BridgeMethod, BridgeMethodCapability, BridgeMethodHandleError, RustBridgeRequest, WalletCall,
    WalletCallMethod, parse_required_params,
};
use sage_auth::Gate;

#[derive(Debug, Clone, Copy)]
pub struct WalletSignMessage;

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignMessageParams {
    pub message: String,
    pub public_key: String,
}

impl From<WalletSignMessageParams> for SignMessageWithPublicKey {
    fn from(params: WalletSignMessageParams) -> Self {
        Self {
            message: params.message,
            public_key: params.public_key,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(transparent)]
pub struct WalletSignMessageResult(pub String);

impl From<SignMessageWithPublicKeyResponse> for WalletSignMessageResult {
    fn from(response: SignMessageWithPublicKeyResponse) -> Self {
        Self(response.signature)
    }
}

#[async_trait]
impl BridgeMethod for WalletSignMessage {
    fn name(&self) -> &'static str {
        "wallet.signMessage"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("sign_message_with_public_key")
    }

    fn wallet_call(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletSignMessage {
    async fn call(
        &self,
        _gate: &Gate,
        request: &RustBridgeRequest,
    ) -> Result<WalletCall, BridgeMethodHandleError> {
        let params: WalletSignMessageParams = parse_required_params(self, request)?;
        Ok(WalletCall::SignMessage(params.into()))
    }
}
