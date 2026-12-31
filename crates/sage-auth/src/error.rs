use thiserror::Error;

use crate::{ApprovalRequest, CallerLookupError};

#[derive(Debug, Error)]
pub enum GateError {
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("{} needs approval", .0.operation)]
    NeedsApproval(Box<ApprovalRequest>),
    #[error(transparent)]
    Wallet(#[from] sage::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refusal {
    #[error("permission denied for `{operation}`")]
    PermissionDenied { operation: String },
    #[error("access has been revoked")]
    CallerRevoked,
    #[error("the user has paused this agent")]
    CallerPaused,
    #[error("the user stopped the agent server")]
    ServerStopped,
    #[error("permissions could not be checked: {0}")]
    CallerUnavailable(String),
    #[error("no wallet is open on this network")]
    NoWallet,
    #[error("the wallet is not one this caller may use")]
    WalletNotInScope,
    #[error("watch-only wallets can't create or sign transactions")]
    WatchOnly,
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("the approval doesn't match this request")]
    ApprovalInvalid,
    #[error("the approval has expired")]
    ApprovalExpired,
    #[error("the wallet or network changed since the request was made")]
    WalletChanged,
}

impl Refusal {
    /// A stable code that transports can pass on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::PermissionDenied { .. } => "permission_denied",
            Self::CallerRevoked | Self::ServerStopped => "unauthorized",
            Self::CallerPaused => "agent_paused",
            Self::CallerUnavailable(_) => "unavailable",
            Self::NoWallet => "no_wallet",
            Self::WalletNotInScope => "wallet_not_in_scope",
            Self::WatchOnly => "watch_only",
            Self::InvalidRequest(_) => "invalid_request",
            Self::ApprovalInvalid => "approval_invalid",
            Self::ApprovalExpired => "approval_expired",
            Self::WalletChanged => "wallet_changed",
        }
    }
}

impl From<CallerLookupError> for Refusal {
    fn from(error: CallerLookupError) -> Self {
        match error {
            CallerLookupError::Revoked => Self::CallerRevoked,
            CallerLookupError::Paused => Self::CallerPaused,
            CallerLookupError::ServerStopped => Self::ServerStopped,
            CallerLookupError::Unavailable(reason) => Self::CallerUnavailable(reason),
        }
    }
}
