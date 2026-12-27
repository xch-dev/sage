use std::sync::Weak;

use sage_api::HandleRecord;
use sage_wallet::Wallet;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::{
    BridgeRegistryKind, SageAppCapabilityDefinitionView, SageNetworkWhitelistEntry, SharedSageApp,
    UserBridgeCapability, WalletCreateOfferApprovalSummary, WalletSendXchParams,
    WalletSignCoinSpendsApprovalSummary,
};

#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RustBridgeRequest {
    pub bridge_version: Option<String>,
    pub id: String,
    pub method: String,
    pub params_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RustBridgeInvokeResult {
    Success(RustBridgeSuccessResponse),
    Error(RustBridgeErrorResponse),
    Pending,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(untagged)]
pub enum RustBridgeResponse {
    Success(RustBridgeSuccessResponse),
    Error(RustBridgeErrorResponse),
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RustBridgeSuccessResponse {
    pub bridge_version: String,
    pub id: String,
    pub ok: bool,
    pub result_json: String,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RustBridgeErrorResponse {
    pub bridge_version: String,
    pub id: String,
    pub ok: bool,
    pub error: RustBridgeErrorPayload,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RustBridgeErrorPayload {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResolveBridgeApprovalArgs {
    pub approval_id: String,
    pub approved: bool,
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_response: Option<RustBridgeApprovalResponse>,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(tag = "kind", content = "response", rename_all = "camelCase")]
pub enum RustBridgeApprovalResponse {
    SendXch(WalletSendXchApprovalResponse),
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletSendXchApprovalResponse {
    pub selected_fee: String,
    /// The address the user reviewed the handle recipient as resolving to, if the
    /// recipient is a handle. The send is rejected if the handle resolves elsewhere by the
    /// time it's submitted. Without it, a handle which changed since it was last sent to is
    /// rejected.
    #[serde(default)]
    pub confirmed_address: Option<String>,
}

/// A handle recipient, resolved by Sage when the approval was requested so that the user
/// can review the verified address before approving.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSendXchHandle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<HandleRecord>,
    /// Why the handle couldn't be resolved, in which case the send can't be approved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip)]
    #[specta(skip)]
    pub(crate) wallet: HandleApprovalWallet,
}

/// Only this wallet session can approve the lookup. A failed network switch can
/// leave the original wallet open with a different network selected.
#[derive(Debug, Clone)]
pub(crate) struct HandleApprovalWallet {
    pub wallet: Weak<Wallet>,
    pub network: String,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RustBridgeApprovalRequest {
    #[serde(flatten)]
    pub body: RustBridgeApprovalBody,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RustBridgeApprovalBody {
    GetSecretKey {
        fingerprint: u32,
    },
    SendXch {
        summary: WalletSendXchParams,
        /// What the handle recipient resolves to, if the recipient is a handle.
        #[serde(skip_serializing_if = "Option::is_none")]
        handle: Option<Box<WalletSendXchHandle>>,
    },
    SignCoinSpends {
        summary: WalletSignCoinSpendsApprovalSummary,
        #[serde(rename = "partialSign")]
        partial_sign: bool,
    },
    CreateOffer {
        summary: WalletCreateOfferApprovalSummary,
    },
    SignMessage {
        message: String,
        #[serde(rename = "publicKey")]
        public_key: String,
    },
    OpenExternalUrl {
        url: String,
    },
    CapabilityGrant {
        capability: UserBridgeCapability,
        definition: SageAppCapabilityDefinitionView,
    },
    NetworkWhitelistGrant {
        entry: SageNetworkWhitelistEntry,

        #[serde(skip_serializing_if = "Option::is_none")]
        network_id: Option<String>,
    },
    PermissionGrants {
        capabilities: Vec<PermissionGrantCapabilityApproval>,

        #[serde(rename = "networkWhitelist")]
        network_whitelist: Vec<PermissionGrantNetworkTarget>,
    },
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PermissionGrantCapabilityApproval {
    pub capability: UserBridgeCapability,
    pub definition: SageAppCapabilityDefinitionView,
}

#[derive(Debug, Clone, Deserialize, Serialize, Type, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionGrantNetworkTarget {
    pub entry: SageNetworkWhitelistEntry,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
}

pub(crate) struct BridgeOrigin {
    pub app: SharedSageApp,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingBridgeApproval {
    pub approval_id: String,
    pub app_id: String,
    pub registry_kind: BridgeRegistryKind,
    pub approval: RustBridgeApprovalRequest,
    pub request: RustBridgeRequest,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub approved_fingerprint: Option<u32>,
}

impl RustBridgeInvokeResult {
    pub fn error(id: &str, code: &str, message: impl Into<String>) -> Self {
        RustBridgeInvokeResult::Error(RustBridgeErrorResponse::new(id, code, message))
    }
}

impl TryFrom<RustBridgeInvokeResult> for RustBridgeResponse {
    type Error = String;

    fn try_from(value: RustBridgeInvokeResult) -> Result<Self, String> {
        match value {
            RustBridgeInvokeResult::Success(response) => Ok(Self::Success(response)),
            RustBridgeInvokeResult::Error(response) => Ok(Self::Error(response)),
            RustBridgeInvokeResult::Pending => Err("Invoke result is pending".to_string()),
        }
    }
}

impl From<RustBridgeResponse> for RustBridgeInvokeResult {
    fn from(response: RustBridgeResponse) -> Self {
        match response {
            RustBridgeResponse::Success(response) => RustBridgeInvokeResult::Success(response),
            RustBridgeResponse::Error(response) => RustBridgeInvokeResult::Error(response),
        }
    }
}

impl RustBridgeResponse {
    pub fn success(id: &str, result: &Value) -> Self {
        Self::Success(RustBridgeSuccessResponse::new(id, result))
    }

    pub fn error(id: &str, code: &str, message: impl Into<String>) -> Self {
        RustBridgeResponse::Error(RustBridgeErrorResponse::new(id, code, message))
    }
}

impl RustBridgeSuccessResponse {
    pub(crate) fn new(id: &str, result: &Value) -> Self {
        Self {
            bridge_version: "v1".into(),
            id: id.into(),
            ok: true,
            result_json: serde_json::to_string(result).unwrap_or_else(|_| "null".to_string()),
        }
    }
}

impl RustBridgeErrorResponse {
    pub(crate) fn new(id: &str, code: &str, message: impl Into<String>) -> Self {
        Self {
            bridge_version: "v1".into(),
            id: id.into(),
            ok: false,
            error: RustBridgeErrorPayload {
                code: code.into(),
                message: message.into(),
            },
        }
    }
}
