use async_trait::async_trait;
use sage_api::GetNetwork;
use sage_wallet_methods::EnvironmentGetNetworkResult;

use crate::{
    BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools, RustBridgeRequest,
    UserBridgeCapability,
};

#[derive(Debug, Clone, Copy)]
pub struct EnvironmentGetNetwork;

#[async_trait]
impl BridgeMethod for EnvironmentGetNetwork {
    fn name(&self) -> &'static str {
        "environment.getNetwork"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::user(UserBridgeCapability::EnvironmentGetNetwork)
    }

    fn approval_request(
        &self,
        _ctx: BridgeContext<'_>,
        _request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        Ok(None)
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let current = tools
            .app_state
            .read()
            .await
            .get_network(GetNetwork {})
            .map_err(|err| BridgeMethodHandleError::internal_error(err.to_string()))?;

        Ok(Box::new(EnvironmentGetNetworkResult::from(current)))
    }
}
