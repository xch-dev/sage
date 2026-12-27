use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use sage_auth::{Caller, CallerLookupError, CallerSource, Capability};
use sage_wallet_methods::{WalletApprovalBody, WalletApprovalResponse, WalletCall};
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;
use tokio::sync::watch;

use crate::{AgentTool, ToolError};

/// Which agent is calling, and the token it's calling with.
#[derive(Debug, Clone)]
pub(crate) struct AgentRef {
    pub(crate) id: String,
    pub(crate) token_hash: String,
}

/// What the user decided in the dialog.
#[derive(Debug, Clone)]
pub enum Decision {
    Approve {
        response: Option<WalletApprovalResponse>,
        /// Whether the user ticked that a handle's address has changed.
        handle_change_acknowledged: bool,
    },
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResolveError {
    #[error("The request is no longer waiting for approval")]
    NotWaiting,
    #[error("{0}")]
    Invalid(String),
}

/// Why an agent's requests end before the user decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    TokenRotated,
    Revoked,
    ServerOff,
}

impl CloseReason {
    pub(super) fn error(self) -> ToolError {
        let message = match self {
            Self::TokenRotated => "this agent's token has been replaced",
            Self::Revoked => "access has been revoked",
            Self::ServerOff => "the user turned agent access off",
        };
        ToolError::new("unauthorized", message)
    }
}

/// What a call returns to the agent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CallOutcome {
    Done(Value),
    /// The same request already ran, and this is what it returned.
    Repeated {
        request_id: String,
        value: Value,
    },
    /// Not finished yet. The agent collects it with `get_request_result`.
    Waiting {
        request_id: String,
        expires_at_ms: u64,
        running: bool,
    },
}

/// What makes two requests of an agent the same.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Identity {
    pub(super) tool: &'static str,
    pub(super) fingerprint: u32,
    pub(super) network: String,
    pub(super) call: Value,
}

#[derive(Debug, Clone)]
pub(super) enum Progress {
    /// The dialog is being built.
    Preparing,
    Waiting,
    /// Approved. Cancelling it only works until the gate has checked the caller.
    Running {
        cancelled: Arc<AtomicBool>,
        closed: Option<CloseReason>,
    },
    Finished {
        at_ms: u64,
        outcome: Result<Value, ToolError>,
        /// Whether it got past the gate, so that it may have taken effect.
        ran: bool,
    },
}

/// One request, from its arrival until its result is forgotten.
#[derive(Debug)]
pub(super) struct Record {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) identity: Identity,
    pub(super) capability: Capability,
    /// The earlier request that the agent asked to do again.
    pub(super) repeat_of: Option<String>,
    pub(super) expires_at_ms: u64,
    pub(super) approved_at_ms: Option<u64>,
    pub(super) progress: Progress,
    pub(super) changed: watch::Sender<()>,
}

impl Record {
    pub(super) fn is_finished(&self) -> bool {
        matches!(self.progress, Progress::Finished { .. })
    }

    pub(super) fn is_undecided(&self) -> bool {
        matches!(self.progress, Progress::Preparing | Progress::Waiting)
    }

    pub(super) fn ran(&self) -> bool {
        matches!(self.progress, Progress::Finished { ran: true, .. })
    }

    /// Only the first outcome counts.
    pub(super) fn finish(&mut self, outcome: Result<Value, ToolError>, ran: bool, now_ms: u64) {
        if !self.is_finished() {
            self.set(Progress::Finished {
                at_ms: now_ms,
                outcome,
                ran,
            });
        }
    }

    pub(super) fn set(&mut self, progress: Progress) {
        self.progress = progress;
        self.changed.send_replace(());
    }
}

/// What a request in the approval queue needs to run.
#[derive(Debug)]
pub(super) struct Ask {
    pub(super) record_id: String,
    pub(super) token_hash: String,
    pub(super) tool: &'static AgentTool,
    pub(super) call: WalletCall,
    pub(super) body: WalletApprovalBody,
}

/// The earlier request that a repeat asks to do again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct EarlierAgentRequest {
    pub finished_at_ms: u64,
    /// Why it failed. It may still have taken effect.
    pub error: Option<String>,
}

/// A request that waits for the user, with everything its dialog shows.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PendingAgentApproval {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub agent_created_at_ms: i64,
    /// Whether another agent has the same name.
    pub agent_name_shared: bool,
    pub fingerprint: u32,
    pub network: String,
    pub body: WalletApprovalBody,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub earlier: Option<EarlierAgentRequest>,
    /// When the user last approved another request of this kind from the same agent.
    pub similar_approved_at_ms: Option<u64>,
}

/// The agent as it is now, unless its approved call has been cancelled.
pub(super) struct ApprovedSource {
    pub(super) agent: Arc<dyn CallerSource>,
    pub(super) cancelled: Arc<AtomicBool>,
}

#[async_trait]
impl CallerSource for ApprovedSource {
    async fn resolve(&self) -> Result<Caller, CallerLookupError> {
        let caller = self.agent.resolve().await?;
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(CallerLookupError::Revoked);
        }
        Ok(caller)
    }
}
