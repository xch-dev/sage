use serde::{Deserialize, Serialize};

use crate::{
    Amount, FoundVault, NewVaultKey, ReservedCoin, TransactionResponse, VaultInfo, VaultKeyRole,
    VaultPayer,
};

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

fn one_new_key() -> Vec<NewVaultKey> {
    vec![NewVaultKey::New]
}

/// Long enough to notice a recovery that somebody else started, and stop it.
fn default_recovery_wait() -> u64 {
    12 * 60 * 60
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

/// List the wallets that can pay for a vault
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "List the wallets that can pay for a new vault, or for the recovery of one. A vault can't pay for its own creation. Only the seed phrase wallets on the current network that Sage can sign for are included."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetVaultPayers {}

/// Response with the wallets that can pay
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetVaultPayersResponse {
    /// The wallets, with the largest balance first
    pub payers: Vec<VaultPayer>,
}

/// Create a vault
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Create a vault with an everyday key, which is what Sage signs with, and a recovery key, which can replace the everyday key if it's lost. Another wallet pays for it. The vault's address can't be seen until the vault is confirmed, since anything that's sent to a vault that never comes to exist is lost. Logs into the vault. Needs a connected peer."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateVault {
    /// Display name for the wallet
    pub name: String,
    /// The everyday keys. By default, Sage makes a new one
    #[serde(default = "one_new_key")]
    pub everyday_keys: Vec<NewVaultKey>,
    /// How many of the everyday keys have to sign
    #[serde(default = "one")]
    #[cfg_attr(feature = "openapi", schema(default = 1))]
    pub everyday_threshold: u32,
    /// The 24 words of each recovery key. They can't be the words of a wallet, since the vault makes
    /// their public key known to everyone
    pub recovery_keys: Vec<String>,
    /// How many of the recovery keys have to sign
    #[serde(default = "one")]
    #[cfg_attr(feature = "openapi", schema(default = 1))]
    pub recovery_threshold: u32,
    /// Whether to keep the recovery keys in the keychain. If not, they aren't saved anywhere
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub save_recovery_keys: bool,
    /// How long a recovery takes, in seconds, which is at least an hour. The everyday key can stop a
    /// recovery during that time
    #[serde(default = "default_recovery_wait")]
    #[cfg_attr(feature = "openapi", schema(default = 43200))]
    pub recovery_wait: u64,
    /// The fingerprint of the wallet that pays. By default, it's the one with the largest balance
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub payer: Option<u32>,
    /// Transaction fee
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, including the coins that pay it, and `fee` is the
    /// least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Whether to create the vault. If not, nothing is saved, and only the fee and the wallet that
    /// would pay are returned
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub auto_submit: bool,
    /// Optional emoji identifier
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub emoji: Option<String>,
}

/// Response with what the vault costs, and its fingerprint
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateVaultResponse {
    /// The transaction fee
    pub fee: Amount,
    /// What the vault itself is worth, which it keeps for good
    pub amount: Amount,
    /// The wallet that pays
    pub payer: VaultPayer,
    /// Fingerprint assigned to the wallet. It's `null` if the vault wasn't created
    pub fingerprint: Option<u32>,
}

/// Raise the fee of what Sage is doing to a vault
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Replace the transaction that creates the open vault with one that has a higher fee. The vault stays the same. It's refused once that's confirmed."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RaiseVaultOperationFee {
    /// The new transaction fee, which has to be higher than it was
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, including the coins that pay it, and `fee` is the
    /// least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Whether to submit the transaction. If not, only the fee is returned
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub auto_submit: bool,
}

/// Response with the new fee
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RaiseVaultOperationFeeResponse {
    /// The transaction fee
    pub fee: Amount,
}

/// Cancel what Sage is doing to a vault
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Vaults",
        description = "Cancel the creation of the open vault, by returning the coin that would create it to the wallet that pays. It's refused once the vault is confirmed. The vault can still end up being created if nodes already have its transaction. Its wallet can only be deleted once it's certain which of them happened."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CancelVaultOperation {
    /// Transaction fee
    pub fee: Amount,
    /// Fee rate in mojos per cost. When set, the fee is raised until it covers the
    /// transaction's cost at this rate, including the coins that pay it, and `fee` is the
    /// least it pays
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub fee_per_cost: Option<f64>,
    /// Whether to submit the transaction. If not, only the fee is returned
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub auto_submit: bool,
}

/// Response with the fee for cancelling
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Vaults"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CancelVaultOperationResponse {
    /// The transaction fee
    pub fee: Amount,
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
