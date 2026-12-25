use serde::{Deserialize, Serialize};

use super::OfferSummary;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OfferRecord {
    pub offer_id: String,
    /// The offer string. For a partial offer, this describes the coin that holds what's left
    /// of it, so it changes with every fill. It's empty for a partial offer whose terms
    /// aren't known yet.
    pub offer: String,
    /// Whether the offer is taken all at once, or can be filled in parts.
    #[serde(default)]
    pub kind: OfferKind,
    pub status: OfferRecordStatus,
    pub creation_timestamp: u64,
    pub summary: OfferSummary,
    /// Whether a vault has set coins aside for the offer. They stay there if the offer expires,
    /// until it's cancelled
    #[serde(default)]
    pub reserved_coins: bool,
}

/// How an offer is taken
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum OfferKind {
    /// An offer that's taken all at once
    #[default]
    Normal,
    /// A CHIP-0052 partial offer, which is locked in a coin on chain and can be filled in parts
    Partial,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum OfferRecordStatus {
    Pending = 0,
    Active = 1,
    Completed = 2,
    Cancelled = 3,
    Expired = 4,
}
