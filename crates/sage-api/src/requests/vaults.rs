use serde::{Deserialize, Serialize};

use crate::{Amount, FoundVault, ReservedCoin, TransactionResponse, VaultInfo, VaultKeyRole};

fn yes() -> bool {
    true
}

/// Find vaults on chain, to import them
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Look for existing vaults on chain, without importing them. Recovery words find every vault that has a recovery marker for them. An address only finds its vault if the vault has spent something from it, since nothing else says which vault an address belongs to. Nothing that's searched with is saved. Needs a connected peer."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FindVaults {
    /// Recovery words, a vault ID, a hex encoded launcher ID, an address, or the contents of a
    /// recovery kit
    pub query: String,
}

/// Response with the vaults that were found
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FindVaultsResponse {
    /// The vaults, oldest marker first if they were found by recovery words
    pub vaults: Vec<FoundVault>,
    /// Whether everything that could lead to a vault was checked. If not, there may be more of them
    pub is_complete: bool,
}

/// Import an existing vault as a wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Import a vault that's on chain. Sage signs for it with the keys that are already in the keychain, and the one that's given, if they're in the vault. Without enough of them the wallet is view-only, and keys can be added later. Needs a connected peer. Optionally logs into the wallet."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportVault {
    /// Display name for the wallet
    pub name: String,
    /// The vault ID, or the hex encoded launcher ID
    pub vault_id: String,
    /// The contents of a recovery kit, which is only needed if Sage doesn't recognize how the vault
    /// is set up without it. It's ignored if the vault's keys have changed since it was saved
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub recovery_kit: Option<String>,
    /// The words, or hex encoded secret key, of one of the vault's keys, to add to the keychain
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub key: Option<String>,
    /// Whether to automatically login after import
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub login: bool,
    /// Optional emoji identifier
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub emoji: Option<String>,
}

/// Response with the imported vault's fingerprint
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportVaultResponse {
    /// Fingerprint assigned to the wallet. It's derived from the vault ID, since a vault has no key
    /// of its own
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Get the vault of the open wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Get what the open vault is doing on chain, how it's set up, and which of its keys Sage has."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetVault {}

/// Response with the open vault
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetVaultResponse {
    pub vault: VaultInfo,
}

/// Get the coins that the open vault has set aside for offers
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "List the coins that the open vault has set aside for offers and that haven't been used yet, including those of offers that this wallet doesn't have."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetReservedCoins {}

/// Response with the reserved coins
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetReservedCoinsResponse {
    pub coins: Vec<ReservedCoin>,
}

/// Take back coins that the open vault has set aside for offers
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Take back coins that the open vault has set aside for offers. This cancels every offer that spends any of them.",
        response_type = "TransactionResponse"
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TakeBackReservedCoins {
    /// The coins to take back
    pub coin_ids: Vec<String>,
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
}

pub type TakeBackReservedCoinsResponse = TransactionResponse;

/// Add one of a vault's keys to Sage
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Add a key to the keychain that Sage can sign for the open vault with. It's only added if it's one of the vault's keys, now or once a running recovery finishes."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddVaultKey {
    /// The key's words, or its hex encoded secret key
    pub key: String,
}

/// Response with the key that was added
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddVaultKeyResponse {
    /// The key's fingerprint in the keychain
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Which of the vault's keys it is
    pub role: VaultKeyRole,
}

/// Get the open vault's recovery kit
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Get the contents of a file that describes how the open vault is set up, which helps to import it if that can't be read from the chain. It has no secrets in it. While a recovery is running, it's for the vault as it was before."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetVaultRecoveryKit {}

/// Response with the recovery kit
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetVaultRecoveryKitResponse {
    /// The contents of the file, as JSON
    pub recovery_kit: String,
}
