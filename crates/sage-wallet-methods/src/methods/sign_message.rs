use async_trait::async_trait;
use sage::parse_public_key;
use sage_api::wallet_connect::{SignMessageWithPublicKey, SignMessageWithPublicKeyResponse};
use serde::{Deserialize, Serialize};
use specta::Type;
use utoipa::ToSchema;

use crate::{CallError, MethodError, MethodParams, WalletCall, WalletCallMethod, WalletMethod};
use sage_auth::Gate;

#[derive(Debug, Clone, Copy)]
pub struct WalletSignMessage;

#[derive(Debug, Clone, Deserialize, Type, ToSchema)]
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
impl WalletMethod for WalletSignMessage {
    fn name(&self) -> &'static str {
        "wallet.signMessage"
    }

    fn operation(&self) -> &'static str {
        "sign_message_with_public_key"
    }

    fn call_method(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletSignMessage {
    async fn call(&self, _gate: &Gate, params: MethodParams<'_>) -> Result<WalletCall, CallError> {
        let params: WalletSignMessageParams = params.required(self.name())?;
        parse_public_key(params.public_key.clone())
            .map_err(|err| MethodError::invalid_request(format!("Invalid public key: {err}")))?;
        Ok(WalletCall::SignMessage(params.into()))
    }
}
