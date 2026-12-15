use serde::{Deserialize, Serialize};

use crate::Amount;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DidRecord {
    pub launcher_id: String,
    pub name: Option<String>,
    pub visible: bool,
    pub coin_id: String,
    pub address: String,
    pub amount: Amount,
    pub recovery_hash: Option<String>,
    /// How many recovery DIDs must approve a recovery
    pub num_verifications_required: u64,
    pub created_height: Option<u32>,
    pub created_timestamp: Option<u64>,
    /// The open offer the DID is locked in, if any
    pub offer_id: Option<String>,
}
