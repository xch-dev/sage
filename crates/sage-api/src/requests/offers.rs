use serde::{Deserialize, Serialize};

use crate::{
    Amount, HandleConfirmation, OfferHandleNft, OfferKind, OfferRecord, OfferRecordStatus,
    OfferSummary, SpendBundleJson, TransactionSummary,
};

use super::TransactionResponse;

/// Create a new offer
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Create and sign an offer of assets from the active wallet in exchange for requested assets, optionally with an expiration. Unless auto_import is false, the offer is saved and its coins are locked while it's active. A vault's offers are always saved. With pre_split_fee, a transaction splitting the coins is submitted right away if they need splitting, and the offer is always saved, staying pending until that transaction confirms."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MakeOffer {
    /// Refuse to infer a requested CAT's revocation terms when the caller approved no hidden puzzle hash.
    #[serde(default)]
    pub require_explicit_terms: bool,
    /// Assets requested in the offer
    pub requested_assets: Vec<OfferAmount>,
    /// Assets offered in exchange
    pub offered_assets: Vec<OfferAmount>,
    /// Transaction fee
    pub fee: Amount,
    /// Optional receive address
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub receive_address: Option<String>,
    /// Optional expiration timestamp. If the wallet is a vault, this is in 7 days unless it's set
    /// or `never_expires` is
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub expires_at_second: Option<u64>,
    /// Only for vaults. Whether the offer should last forever if it has no expiration timestamp.
    /// While it can be taken, it can hold up a recovery of the vault
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub never_expires: Option<bool>,
    /// Whether to automatically import the offer. A vault's offers always are
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub auto_import: bool,
    /// Optional specific coin IDs to use for the offer instead of auto-selecting
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub coin_ids: Option<Vec<String>>,
    /// Handle recipients the caller has reviewed, and the addresses they resolved to. A
    /// handle which resolves to a different address than the one last sent to must be
    /// confirmed here before it can be used.
    #[serde(default)]
    pub confirmed_handles: Vec<HandleConfirmation>,
    /// If set, the XCH and CAT coins the offer would spend are first split into coins of the
    /// exact amounts it offers, in a transaction paying this fee, so the rest of the balance
    /// isn't locked up by the offer. The offer is always imported, and stays pending until
    /// that transaction is confirmed, so it shouldn't be shared before then. If the coins are
    /// already the exact amounts, nothing is split.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub pre_split_fee: Option<Amount>,
    /// Fee rate for the transaction that splits the coins, in mojos per cost. When set, its fee
    /// is raised until it covers that transaction's cost at this rate, and `pre_split_fee` is
    /// the least it pays. The offer's own fee is always `fee`, since an offer's cost isn't
    /// known until it's taken.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub pre_split_fee_per_cost: Option<f64>,
    /// Only for vaults. Whether to first set coins of the exact amounts aside for the offer, in a
    /// transaction paying `pre_split_fee`. Such an offer doesn't depend on the vault, so it can
    /// still be taken after the vault's keys are changed. If this isn't set, coins are only set
    /// aside if using the vault for something else would cancel the offer otherwise. A vault that
    /// hasn't been used since its keys were set requires a reservation and refuses an explicit false.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub reserve_coins: Option<bool>,
}

/// Asset amount in an offer
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OfferAmount {
    /// Optional asset ID (null for XCH)
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub asset_id: Option<String>,
    /// Optional hidden puzzle hash for privacy
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub hidden_puzzle_hash: Option<String>,
    /// Amount of the asset
    pub amount: Amount,
}

/// Response with created offer
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MakeOfferResponse {
    /// Offer string (bech32 encoded)
    pub offer: String,
    /// Offer ID
    pub offer_id: String,
    /// Whether a vault set coins aside for the offer
    #[serde(default)]
    pub reserved_coins: bool,
    /// The ID of the transaction splitting the offer's coins or setting them aside, if they had
    /// to be. The offer is pending until it's confirmed.
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub pre_split_transaction_id: Option<String>,
}

/// Create a new partial offer
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Create a CHIP-0052 partial offer of XCH or a CAT for XCH or a CAT, which can be filled in parts at a fixed price. The offered amount is locked in a coin on chain by a transaction that's submitted right away, and the offer is pending until it's confirmed. The offer is saved, and tracked as it's filled. Only the maker can get the funds back, by cancelling the offer."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MakePartialOffer {
    /// Refuse to infer a requested CAT's revocation terms when the caller approved no hidden puzzle hash.
    #[serde(default)]
    pub require_explicit_terms: bool,
    /// The asset and amount to lock in the offer
    pub offered_asset: OfferAmount,
    /// The asset to be paid in, and the amount that fills the whole offer, which sets the price
    pub requested_asset: OfferAmount,
    /// The least of the requested asset that each fill must pay (1 mojo when omitted)
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub min_requested_amount: Option<Amount>,
    /// The blockchain fee that each fill must pay
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub required_fee: Option<Amount>,
    /// Optional timestamp after which the offer can't be filled. The funds stay locked until
    /// the offer is cancelled.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub expires_at_second: Option<u64>,
    /// Fee of the transaction that creates the offer
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, and `fee` is the least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Optional specific coin IDs to use for the offer instead of auto-selecting
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub coin_ids: Option<Vec<String>>,
}

/// Response with created partial offer
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MakePartialOfferResponse {
    /// Offer string (bech32 encoded, starting with `partial1`). It shouldn't be shared before
    /// the transaction is confirmed.
    pub offer: String,
    /// Offer ID, which is the ID of the first offer coin
    pub offer_id: String,
    /// The ID of the transaction that creates the offer coin
    pub transaction_id: String,
}

/// Accept an offer
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Take an offer, signing the wallet's side and combining it with the offer. Returns the signed spend bundle, which is submitted if auto_submit is set, or can be passed to submit_transaction. Offers of a handle NFT with a pending transfer, or one that can't be checked, are refused. A partial offer is filled with `amount` of the asset it requests, or all that's left of it."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TakeOffer {
    /// Offer string to accept
    pub offer: String,
    /// For a partial offer, the amount of the requested asset to pay. Fills all that's left
    /// of the offer when omitted. Not allowed for other offers.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub amount: Option<Amount>,
    /// Transaction fee. The fee that a partial offer requires of each fill is paid on top.
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, including the coins that pay it, and `fee` is the
    /// least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Whether to automatically submit the transaction
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub auto_submit: bool,
}

/// Response with accepted offer details
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TakeOfferResponse {
    /// Transaction summary
    pub summary: TransactionSummary,
    /// Spend bundle
    pub spend_bundle: SpendBundleJson,
    /// Transaction ID
    pub transaction_id: String,
}

/// Combine multiple offers
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Combine several offers into one offer, which is taken all at once."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CombineOffers {
    /// Offer strings to combine
    pub offers: Vec<String>,
}

/// Response with combined offer
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CombineOffersResponse {
    /// Combined offer string
    pub offer: String,
}

/// View an offer without accepting
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Summarize an offer and its status without importing or taking it, and check any XCHandles handle NFTs it offers."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ViewOffer {
    /// Offer string to view
    pub offer: String,
}

/// Response with offer details
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ViewOfferResponse {
    /// Offer summary
    pub offer: OfferSummary,
    /// Offer status
    pub status: OfferRecordStatus,
    /// Offered NFTs which claim to be XCHandles handles, checked against the registry.
    /// An offer with a pending handle transfer, or a handle which couldn't be checked,
    /// can't be taken.
    #[serde(default)]
    pub handle_nfts: Vec<OfferHandleNft>,
}

/// Import an offer
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Save an offer made by this wallet to its offer list, so its status is tracked and its coins are locked. Offers made by other wallets can't be imported. Returns its offer ID."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportOffer {
    /// Offer string to import
    pub offer: String,
}

/// Response with imported offer ID
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportOfferResponse {
    /// ID of the imported offer
    pub offer_id: String,
}

/// List all offers
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "List the offers made by this wallet, with filtering, searching, sorting and pagination."
    )
)]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetOffers {
    /// Starting offset for pagination
    #[serde(default)]
    pub offset: Option<u32>,
    /// Maximum number of offers to return (all when omitted)
    #[serde(default)]
    pub limit: Option<u32>,
    /// Only return offers with this status
    #[serde(default)]
    pub status: Option<OfferRecordStatus>,
    /// Only return offers of this kind
    #[serde(default)]
    pub kind: Option<OfferKind>,
    /// Search by asset name, ticker, asset/offer id, or NFT/DID/option address
    #[serde(default)]
    pub find_value: Option<String>,
    /// Which side of the offer the search applies to (defaults to any)
    #[serde(default)]
    pub find_side: Option<OfferFindSide>,
    /// Sort column (defaults to creation time)
    #[serde(default)]
    pub sort_mode: Option<OfferSortMode>,
    /// Sort ascending (defaults to false, newest first)
    #[serde(default)]
    pub ascending: bool,
}

/// Which side of an offer a search matches
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum OfferFindSide {
    #[default]
    Any,
    Offered,
    Requested,
}

/// Offer list sort column
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum OfferSortMode {
    #[default]
    Created,
    Expiration,
}

/// Response with list of offers
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetOffersResponse {
    /// List of offers
    pub offers: Vec<OfferRecord>,
    /// Total number of offers matching the filters, before paging
    pub total: u32,
}

/// Get offers for a specific asset
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "List the active offers saved in the wallet that include an asset, given a CAT asset ID or an NFT or option ID."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetOffersForAsset {
    /// Asset ID to filter by
    pub asset_id: String,
}

/// Response with offers for asset
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetOffersForAssetResponse {
    /// List of offers involving the asset
    pub offers: Vec<OfferRecord>,
}

/// Get a specific offer
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Get an offer saved in the wallet by its offer ID."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetOffer {
    /// Offer ID
    pub offer_id: String,
}

/// Response with offer details
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetOfferResponse {
    /// Offer details
    pub offer: OfferRecord,
}

/// Delete an offer
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Remove an offer from the wallet, which unlocks its coins. The offer isn't cancelled, so anyone with a copy can still take it."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteOffer {
    /// Offer ID to delete
    pub offer_id: String,
}

/// Response for offer deletion
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Offers"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteOfferResponse {}

/// Cancel an offer on-chain
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Cancel an offer on chain by spending its coins back to the wallet, so it can no longer be taken.",
        response_type = "TransactionResponse"
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CancelOffer {
    /// Offer ID to cancel
    pub offer_id: String,
    /// Transaction fee
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, including the coins that pay it, and `fee` is the
    /// least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Whether to automatically submit the transaction
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub auto_submit: bool,
    /// Optional XCH coin IDs to pay the fee with. Each must be selectable: confirmed, unspent, and not pending or locked in an offer
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub coin_ids: Option<Vec<String>>,
}

pub type CancelOfferResponse = TransactionResponse;

/// Cancel multiple offers
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Offers",
        description = "Cancel several offers on chain in one transaction. The fee is paid once per offer.",
        response_type = "TransactionResponse"
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CancelOffers {
    /// Offer IDs to cancel
    pub offer_ids: Vec<String>,
    /// Transaction fee
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, including the coins that pay it, and `fee` is the
    /// least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Whether to automatically submit the transaction
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub auto_submit: bool,
    /// Optional XCH coin IDs to pay the fee with. Each must be selectable: confirmed, unspent, and not pending or locked in an offer
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub coin_ids: Option<Vec<String>>,
}

pub type CancelOffersResponse = TransactionResponse;

fn yes() -> bool {
    true
}
