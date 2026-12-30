use serde::{Deserialize, Serialize};

use crate::EmptyResponse;

/// Set the Splash node that offers are submitted to
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
pub struct SetSplashNodeUrl {
    /// The node's HTTP address (null to reset it to the default)
    pub url: Option<String>,
}

/// Response with the Splash node that was saved
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
pub struct SetSplashNodeUrlResponse {
    /// The address as it was saved, which may be written differently than it was entered
    pub url: String,
}

/// Submit one of the wallet's offers to a Splash node, which broadcasts it publicly
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
pub struct SubmitOfferToSplash {
    pub offer_id: String,
    /// The node's HTTP address, as it was shown to the user when they approved this
    pub node_url: String,
}

pub type SubmitOfferToSplashResponse = EmptyResponse;
