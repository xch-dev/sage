use std::fmt;

use async_trait::async_trait;
use sage_auth::{Gate, GateError, Session};

use crate::{CallError, MethodError, MethodParams, WalletCall};

pub type MethodOutput = Box<dyn erased_serde::Serialize + Send>;
pub type CallResult = Result<MethodOutput, CallError>;

/// A wallet method that apps call by name and agents call as a tool.
#[async_trait]
pub trait WalletMethod: fmt::Debug + Send + Sync {
    /// The name apps call it by, such as `wallet.getCoins`.
    fn name(&self) -> &'static str;

    /// The operation the gate checks.
    fn operation(&self) -> &'static str;

    /// The method as a call that may need approval. The gate decides, and `run` isn't used.
    fn call_method(&self) -> Option<&dyn WalletCallMethod> {
        None
    }

    /// Runs a method that never needs approval, with the caller's own access.
    async fn run(&self, _session: Session, _params: MethodParams<'_>) -> CallResult {
        Err(MethodError::internal_error(format!("{} has no wallet handler", self.name())).into())
    }
}

/// A method that runs a [`WalletCall`].
#[async_trait]
pub trait WalletCallMethod: WalletMethod {
    /// Validates the caller's request.
    async fn call(&self, gate: &Gate, params: MethodParams<'_>) -> Result<WalletCall, CallError>;

    /// Adds what the user has to see that takes longer to look up.
    async fn complete(&self, _gate: &Gate, call: WalletCall) -> Result<WalletCall, CallError> {
        Ok(call)
    }

    fn wallet_error(&self, error: sage::Error) -> MethodError {
        MethodError::internal_error(format!("{} failed: {error}", self.name()))
    }
}

pub(crate) fn method_error(method: &dyn WalletMethod, error: GateError) -> CallError {
    CallError::from_gate(method.name(), error, false, |err| {
        MethodError::internal_error(format!("{} failed: {err}", method.name()))
    })
}
