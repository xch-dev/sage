use async_trait::async_trait;
use sage_api::GetSecretKey;
use serde::Deserialize;

use crate::{
    BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools, RustBridgeApprovalBody,
    RustBridgeApprovalRequest, RustBridgeApprovalResponse, RustBridgeRequest, UserBridgeCapability,
    current_scoped_wallet, parse_optional_params,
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
        BridgeMethodCapability::user(UserBridgeCapability::WalletGetSecretKey)
    }

    async fn prepare_approval(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let _params: WalletGetSecretKeyParams = parse_optional_params(self, request)?;
        let sage = tools.app_state.read().await;
        let (_, fingerprint) = current_scoped_wallet(&ctx, &sage)?;

        Ok(Some(RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::GetSecretKey { fingerprint },
        }))
    }

    async fn handle_approved(
        &self,
        approval: &RustBridgeApprovalRequest,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
        response: Option<&RustBridgeApprovalResponse>,
    ) -> BridgeHandleResult {
        if response.is_some() {
            return Err(BridgeMethodHandleError::invalid_request(format!(
                "{} does not accept approval response data",
                self.name()
            )));
        }

        // The wallet can't change between this check and reading the key, since both hold the lock.
        let sage = tools.app_state.read().await;
        let (_, active_fingerprint) = current_scoped_wallet(&ctx, &sage)?;
        let fingerprint = approved_fingerprint(approval, active_fingerprint)?;

        let response = sage
            .get_secret_key(GetSecretKey { fingerprint })
            .map_err(|err| {
                BridgeMethodHandleError::internal_error(format!("{} failed: {err}", self.name()))
            })?;

        Ok(Box::new(response))
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        _tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        Err(BridgeMethodHandleError::invalid_request(format!(
            "{} requires approval",
            self.name()
        )))
    }
}

/// The wallet the user was shown, as long as it's still the active one.
fn approved_fingerprint(
    approval: &RustBridgeApprovalRequest,
    active_fingerprint: u32,
) -> Result<u32, BridgeMethodHandleError> {
    let RustBridgeApprovalBody::GetSecretKey { fingerprint } = approval.body else {
        return Err(BridgeMethodHandleError::invalid_request(
            "wallet.getSecretKey approval has an unexpected body",
        ));
    };

    if active_fingerprint != fingerprint {
        return Err(BridgeMethodHandleError::new(
            "wallet_changed",
            "Active wallet changed since the approval was requested",
        ));
    }

    Ok(fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(fingerprint: u32) -> RustBridgeApprovalRequest {
        RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::GetSecretKey { fingerprint },
        }
    }

    #[test]
    fn approval_covers_the_wallet_shown() {
        let fingerprint = approved_fingerprint(&approval(1), 1).expect("the wallet is unchanged");
        assert_eq!(fingerprint, 1);
    }

    #[test]
    fn approval_is_refused_after_a_wallet_switch() {
        let error =
            approved_fingerprint(&approval(1), 2).expect_err("the approval was for another wallet");
        assert_eq!(error.code, "wallet_changed");
    }

    #[test]
    fn approval_body_must_match_the_method() {
        let approval = RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::SignMessage {
                message: String::new(),
                public_key: String::new(),
            },
        };
        let error = approved_fingerprint(&approval, 1).expect_err("the approval is for signing");
        assert_eq!(error.code, "invalid_request");
    }
}
