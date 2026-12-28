use serde::{Deserialize, Serialize};

use crate::Amount;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CoinRecord {
    pub coin_id: String,
    /// The parent coin's id
    pub parent_coin_id: String,
    /// The coin's full puzzle hash, including outer layers such as the CAT layer. `address`
    /// is its inner p2 puzzle hash instead
    pub puzzle_hash: String,
    pub address: String,
    pub amount: Amount,
    /// The id of the coin's asset, in the same form as `Asset::asset_id`: a hex asset id for
    /// CATs, an `nft1`, `did:chia:1` or `option1` address otherwise, and `null` for XCH
    pub asset_id: Option<String>,
    pub transaction_id: Option<String>,
    pub offer_id: Option<String>,
    pub clawback_timestamp: Option<u64>,
    pub clawback_version: Option<u8>,
    pub clawback_is_sender: Option<bool>,
    pub clawback_is_receiver: Option<bool>,
    pub created_height: Option<u32>,
    pub spent_height: Option<u32>,
    pub spent_timestamp: Option<u64>,
    pub created_timestamp: Option<u64>,
}
