use serde::Serialize;
use specta::Type;

use crate::{PendingBridgeApprovalView, SystemBridgeCapability, SystemRuntimeEvent};

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BridgeApprovalsChangedEvent {
    approvals: Vec<PendingBridgeApprovalView>,
}

impl BridgeApprovalsChangedEvent {
    pub(crate) fn new_from_list(approvals: Vec<PendingBridgeApprovalView>) -> Self {
        Self { approvals }
    }
}

impl SystemRuntimeEvent for BridgeApprovalsChangedEvent {
    const TYPE: &'static str = "bridgeApproval.changed";
    const REQUIRED_CAPABILITY: SystemBridgeCapability =
        SystemBridgeCapability::BridgeApprovalListenApprovalsChanged;
}
