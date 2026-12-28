use serde::{Deserialize, Serialize};

/// Whether the app's RPC server is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
pub struct RpcStatus {
    pub running: bool,
    /// Why the server last failed to start, or stopped on its own, if it did.
    pub error: Option<String>,
}
