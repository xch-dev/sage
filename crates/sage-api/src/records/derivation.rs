use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DerivationRecord {
    pub index: u32,
    /// The hex encoded public key. It's `null` for a vault, whose addresses don't have one
    pub public_key: Option<String>,
    pub address: String,
}
