use async_trait::async_trait;
use sage_auth::Pending;
use serde::Serialize;
use specta::Type;

use crate::{
    BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeTools, PendingAppApproval, RustBridgeApprovalRequest,
    RustBridgeRequest, SystemBridgeCapability, list_pending_approvals,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct BridgeApprovalsListPending;

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingBridgeApprovalView {
    pub approval_id: String,
    pub app_id: String,
    pub approval: RustBridgeApprovalRequest,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

#[async_trait]
impl BridgeMethod for BridgeApprovalsListPending {
    fn name(&self) -> &'static str {
        "bridgeApprovals.listPending"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::system(SystemBridgeCapability::BridgeApprovalList)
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
        let approvals = list_pending_approvals(tools.host_state).await;
        Ok(Box::new(approvals))
    }
}

impl From<&Pending<PendingAppApproval>> for PendingBridgeApprovalView {
    fn from(pending: &Pending<PendingAppApproval>) -> Self {
        Self {
            approval_id: pending.id().to_string(),
            app_id: pending.data.app_id.clone(),
            approval: pending.data.approval.clone(),
            created_at_ms: pending.created_at_ms(),
            expires_at_ms: pending.expires_at_ms(),
        }
    }
}
