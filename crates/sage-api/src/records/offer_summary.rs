use serde::{Deserialize, Serialize};

use crate::{Amount, Asset, NftUpdaterKind};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OfferSummary {
    pub fee: Amount,
    pub maker: Vec<OfferAsset>,
    pub taker: Vec<OfferAsset>,
    pub expiration_height: Option<u32>,
    pub expiration_timestamp: Option<u64>,
    /// The details of a partial offer, which `maker` and `taker` describe in full: what it
    /// offered when it was made, and what filling all of that costs.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub partial: Option<PartialOfferSummary>,
}

/// The terms and progress of a CHIP-0052 partial offer
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PartialOfferSummary {
    /// The coin that holds what's left of the offer, unless it was used up or clawed back
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub coin_id: Option<String>,
    /// The spent offer coin reclaimed on cancellation, when recorded in wallet history
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub claw_back_coin_id: Option<String>,
    /// Whether the terms are known and produce the coin's puzzle hash. An offer found on
    /// chain is unverified until it's imported or first filled, since anyone can create a
    /// coin that claims to be one. The amounts that depend on the terms are null until then.
    pub is_verified: bool,
    /// The amount of the offered asset that was locked in the offer when it was made
    pub total_offered_amount: Amount,
    /// The amount of the offered asset that can still be taken
    pub remaining_offered_amount: Amount,
    /// The amount of the offered asset that was taken
    pub filled_offered_amount: Amount,
    /// The amount of the requested asset that was paid
    pub filled_requested_amount: Amount,
    /// The most of the requested asset that can still be paid
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub remaining_requested_amount: Option<Amount>,
    /// The least of the requested asset that each fill must pay
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub min_requested_amount: Option<Amount>,
    /// The blockchain fee that each fill must pay
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub required_fee: Option<Amount>,
    /// A fill that pays `r` of the requested asset takes `r * price_numerator /
    /// price_denominator` of the offered asset, rounded down
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub price_numerator: Option<Amount>,
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub price_denominator: Option<Amount>,
    /// The fills so far, oldest first. This is only tracked for the wallet's own offers.
    pub fills: Vec<PartialOfferFill>,
}

/// One fill of a partial offer
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PartialOfferFill {
    /// The offer coin that the fill spent
    pub coin_id: String,
    /// The amount of the requested asset that was paid
    pub requested_amount: Amount,
    /// The amount of the offered asset that was taken
    pub offered_amount: Amount,
    pub height: u32,
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OfferAsset {
    pub asset: Asset,
    pub amount: Amount,
    pub royalty: Amount,
    pub nft_royalty: Option<NftRoyalty>,
    pub option_assets: Option<OptionAssets>,
    /// The metadata updater kind, if the asset is an NFT. Mutable NFTs can have all of
    /// their metadata replaced by the owner, including after the offer is accepted.
    pub nft_metadata_updater_kind: Option<NftUpdaterKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NftRoyalty {
    pub royalty_address: String,
    pub royalty_basis_points: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OptionAssets {
    pub underlying_asset: Asset,
    pub underlying_amount: Amount,
    pub strike_asset: Asset,
    pub strike_amount: Amount,
    pub expiration_seconds: u64,
}
