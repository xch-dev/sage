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
    /// The id of the wallet's expired partial offer whose funds this input holds. Spending it
    /// reclaims them, which ends the offer. Automatic coin selection only picks such a coin
    /// when the other coins don't cover the transaction, and only for a request that isn't
    /// submitted automatically, so that this summary can be reviewed first. Offers never
    /// select it. A coin chosen explicitly by id may be one either way
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub reclaimed_offer_id: Option<String>,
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
}
