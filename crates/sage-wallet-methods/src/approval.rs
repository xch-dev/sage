use sage_api::HandleRecord;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    WalletCreateOfferApprovalSummary, WalletCreatePartialOfferApprovalSummary, WalletSendXchParams,
    WalletSignCoinSpendsApprovalSummary,
};

/// What the user is shown before approving a wallet call.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WalletApprovalBody {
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
        /// What XCH is called on this network.
        ticker: String,
        #[serde(rename = "partialSign")]
        partial_sign: bool,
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
}

/// What the user chose while approving, for calls that let them.
#[derive(Debug, Clone, Deserialize, Type)]
#[serde(tag = "kind", content = "response", rename_all = "camelCase")]
#[specta(rename = "RustBridgeApprovalResponse")]
pub enum WalletApprovalResponse {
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
}
