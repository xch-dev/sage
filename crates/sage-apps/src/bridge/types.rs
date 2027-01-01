pub use sage_wallet_methods::WalletApprovalResponse as RustBridgeApprovalResponse;

use sage_wallet_methods::{
    WalletApprovalBody, WalletCall, WalletCreateOfferApprovalSummary,
    WalletCreatePartialOfferApprovalSummary, WalletSendXchHandle, WalletSendXchParams,
    WalletSignCoinSpendsApprovalSummary,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::{
    BridgeRegistryKind, RequestGeneration, SageAppCapabilityDefinitionView,
    SageNetworkWhitelistEntry, SharedSageApp, UserBridgeCapability, WaitingRequest,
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
        /// What XCH is called on this network.
        ticker: String,
        /// What the handle recipient resolves to, if the recipient is a handle.
        #[serde(skip_serializing_if = "Option::is_none")]
        handle: Option<Box<WalletSendXchHandle>>,
    },
    SignCoinSpends {
        summary: WalletSignCoinSpendsApprovalSummary,
        #[serde(rename = "partialSign")]
        partial_sign: bool,
        /// What XCH is called on this network.
        ticker: String,
    },
    CreatePartialOffer {
        summary: Box<WalletCreatePartialOfferApprovalSummary>,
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

impl From<WalletApprovalBody> for RustBridgeApprovalBody {
    fn from(body: WalletApprovalBody) -> Self {
        match body {
            WalletApprovalBody::GetSecretKey { fingerprint } => Self::GetSecretKey { fingerprint },
            WalletApprovalBody::SendXch {
                summary,
                ticker,
                handle,
            } => Self::SendXch {
                summary,
                ticker,
                handle,
            },
            WalletApprovalBody::SignCoinSpends {
                summary,
                partial_sign,
                ticker,
            } => Self::SignCoinSpends {
                summary,
                partial_sign,
                ticker,
            },
            WalletApprovalBody::CreatePartialOffer { summary } => {
                Self::CreatePartialOffer { summary }
            }
            WalletApprovalBody::CreateOffer { summary } => Self::CreateOffer { summary },
            WalletApprovalBody::SignMessage {
                message,
                public_key,
            } => Self::SignMessage {
                message,
                public_key,
            },
        }
    }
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

/// What the bridge keeps with an approval that waits for the user.
#[derive(Debug)]
pub(crate) struct PendingAppApproval {
    pub app_id: String,
    pub generation: RequestGeneration,
    pub registry_kind: BridgeRegistryKind,
    pub approval: RustBridgeApprovalRequest,
    pub request: RustBridgeRequest,
    /// `None` for approvals that aren't for the wallet, such as opening a URL.
    pub call: Option<WalletCall>,
    pub waiting_request: Option<WaitingRequest>,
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
