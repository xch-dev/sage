use serde::{Deserialize, Serialize};

use crate::{Amount, Asset, HandleRecord};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TransactionSummary {
    /// The fee the transaction actually pays: the value of the coins it spends minus the
    /// value of the coins it creates. If that's less than the declared fee, so the
    /// transaction isn't complete on its own, this is the declared fee instead. It's only the fee paid
    /// if the transaction is submitted as is: when only signatures are returned, spends that
    /// don't need them could be left out.
    pub fee: Amount,
    /// The sum of the transaction's `RESERVE_FEE` conditions. When this differs from `fee`,
    /// some of the fee isn't declared.
    #[serde(default = "zero_amount")]
    pub declared_fee: Amount,
    /// The cost the mempool charges for the transaction, which its fee is priced against. It's
    /// only known for a complete transaction, so it's missing for one side of an offer.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub cost: Option<u64>,
    pub inputs: Vec<TransactionInput>,
    /// The spends that seem to pay this wallet in a transaction that was made elsewhere, although
    /// the wallet's signature doesn't insist on it. These payments could be left out afterwards, so
    /// they aren't a part of `inputs` or `fee`. Only the payments are listed as outputs
    #[serde(default)]
    pub unguaranteed_payments: Vec<TransactionInput>,
    /// What this wallet would sign away in a transaction that was made elsewhere, without it being
    /// certain that any of the `inputs` send it somewhere, or that it's a part of the `fee`
    #[serde(default)]
    pub unaccounted: Vec<UnaccountedAsset>,
    /// The coins that this wallet would sign away in a transaction that was made elsewhere, or get
    /// from its options, although Sage can't identify what they are. The XCH in them might not be all
    /// that they're worth. A coin of a known asset is here as well if a signature for it isn't tied
    /// to its ID
    #[serde(default)]
    pub unidentified: Vec<UnidentifiedCoin>,
    /// The handle recipients of the transaction, and the verified addresses they were
    /// resolved to
    #[serde(default)]
    pub handles: Vec<HandleRecord>,
}

fn zero_amount() -> Amount {
    Amount::u64(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendBundleJson {
    pub coin_spends: Vec<CoinSpendJson>,
    pub aggregated_signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CoinSpendJson {
    pub coin: CoinJson,
    pub puzzle_reveal: String,
    pub solution: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CoinJson {
    pub parent_coin_info: String,
    pub puzzle_hash: String,
    pub amount: Amount,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TransactionInput {
    pub coin_id: String,
    pub amount: Amount,
    pub address: String,
    pub asset: Option<Asset>,
    pub outputs: Vec<TransactionOutput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TransactionOutput {
    pub coin_id: String,
    pub amount: Amount,
    pub address: String,
    pub receiving: bool,
    pub burning: bool,
    /// What the coin is for, if it isn't simply sent to the address
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub purpose: Option<OutputPurpose>,
    /// Who can still take the coin back, if it's somebody other than this wallet. In that case, the
    /// address is the coin's own, since nobody has received it yet
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub clawback: Option<OutputClawback>,
    /// Whether it's a profile that others are able to recover, which would give them everything it
    /// holds as well
    #[serde(default)]
    pub is_recoverable: bool,
}

/// A part of what this wallet's coins hold that could go anywhere
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnaccountedAsset {
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub asset: Option<Asset>,
    /// How much of the asset it is, which is 1 for an NFT, DID, or option
    pub amount: Amount,
}

/// A coin that could be worth more than the XCH in it
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnidentifiedCoin {
    pub coin_id: String,
    /// The amount of the coin itself, in mojos. It says nothing about what else it could be worth
    pub amount: Amount,
}

/// What a coin is for that a transaction creates, if it isn't simply sent to somebody
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum OutputPurpose {
    /// It's offered in a trade, or goes through a coin that others can spend differently. Whoever
    /// completes that decides where it goes, even if the transaction already has an address for it
    Trade,
    /// It's worth nothing, and lets one of the vault's recovery keys find the vault
    VaultMarker,
}

/// A coin that its sender can take back until it's claimed
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OutputClawback {
    /// Who can take it back
    pub sender_address: String,
    /// Who it's meant for
    pub receiver_address: String,
}
