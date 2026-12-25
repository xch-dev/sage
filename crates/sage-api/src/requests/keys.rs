use serde::{Deserialize, Serialize};

use crate::{KeyInfo, SecretKeyInfo, WalletInfo};

/// Login to a wallet using a fingerprint
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Make the wallet with this fingerprint the active wallet and start syncing it. Most endpoints act on the active wallet, so one must be logged into first. The choice is saved, so the wallet is opened again when Sage restarts."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Login {
    /// The unique fingerprint identifier of the wallet to authenticate with. This is a 32-bit unsigned integer that uniquely identifies each wallet key in the system.
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Response from logging into a wallet
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LoginResponse {}

/// Log out of the current wallet session
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Close the active wallet and stop syncing it. Endpoints that act on the active wallet fail until another wallet is logged into."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Logout {}

/// Response from logging out of a wallet
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LogoutResponse {}

/// Resynchronize wallet data with the blockchain
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "System",
        description = "Resync a wallet from the blockchain, optionally deleting its coins, assets, files, offers, addresses or blocks first."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[allow(clippy::struct_excessive_bools)]
pub struct Resync {
    /// The fingerprint of the wallet to resync
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Delete all coin records during resync
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_coins: bool,
    /// Delete all asset records during resync
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_assets: bool,
    /// Delete all file records during resync
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_files: bool,
    /// Delete all offer records during resync
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_offers: bool,
    /// Delete all address records during resync
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_addresses: bool,
    /// Delete all block records during resync
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_blocks: bool,
}

/// Response from resynchronizing the wallet
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "System"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ResyncResponse {}

/// Generate a new mnemonic phrase for wallet creation
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Keys",
        description = "Generate a random 12 or 24 word BIP-39 mnemonic. Nothing is stored; pass it to import_wallet or add_key to use it."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GenerateMnemonic {
    /// Whether to generate a 24-word mnemonic instead of 12-word
    #[cfg_attr(feature = "openapi", schema(example = false, default = false))]
    pub use_24_words: bool,
}

/// Response containing the generated mnemonic phrase
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Keys"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GenerateMnemonicResponse {
    /// The generated BIP-39 mnemonic phrase
    #[cfg_attr(
        feature = "openapi",
        schema(
            example = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        )
    )]
    pub mnemonic: String,
}

/// Import a BLS wallet from a key
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Import a BLS wallet from a mnemonic, secret key or public key. A wallet imported from a public key can't sign transactions. Its key is added to the keychain, or reused if it's already there. Optionally logs into the wallet."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportWallet {
    /// Display name for the wallet
    pub name: String,
    /// Mnemonic phrase, or hex encoded private or public key
    pub key: String,
    /// Number of addresses of each enabled kind to derive up front
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = 0))]
    pub derivation_index: u32,
    /// Whether to derive hardened addresses (defaults to true). Needs a secret key
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub hardened: Option<bool>,
    /// Whether to derive unhardened addresses (defaults to true)
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub unhardened: Option<bool>,
    /// Whether to save secrets to keychain
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub save_secrets: bool,
    /// Whether to automatically login after import
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub login: bool,
    /// Optional emoji identifier
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub emoji: Option<String>,
}

fn yes() -> bool {
    true
}

/// Response with the imported wallet's fingerprint
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportWalletResponse {
    /// Fingerprint of the imported wallet, which is also its key's fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Delete a wallet database
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "System",
        description = "Delete a wallet's database for a network, so it's synced again from scratch. Optionally, also delete the database shared by the wallets on the network, which holds the address book and handle mappings, if it can't be migrated."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteDatabase {
    /// Wallet fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Network name
    pub network: String,
    /// Whether to also delete the database shared by the wallets on the wallet's network, which
    /// holds the address book and handle mappings
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub shared: bool,
}

/// Response for database deletion
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "System"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteDatabaseResponse {}

/// Delete a wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Permanently delete a wallet, along with its synced data. The keys the wallet uses, such as a BLS wallet's own key, are removed from the keychain too, unless delete_keys is false. Keys that another wallet still uses are always kept. For a vault, that's both its custody and its recovery keys, so back them up first. A vault can't be deleted while it's being created or while something that it sends or trades can still be confirmed, and its keys can't be while they're being changed. This can't be undone."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteWallet {
    /// Wallet fingerprint to delete
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Whether to also remove the keys the wallet uses from the keychain, such as a BLS
    /// wallet's own key, or a vault's custody and recovery keys. Keys that another wallet still
    /// uses are kept regardless
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub delete_keys: bool,
}

/// Response for wallet deletion
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteWalletResponse {}

/// Rename a wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(tag = "Wallets", description = "Change the display name of a wallet.")
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RenameWallet {
    /// Wallet fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// New display name
    pub name: String,
}

/// Response for wallet rename
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RenameWalletResponse {}

/// Set wallet emoji
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Set or clear the emoji shown next to a wallet's name."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SetWalletEmoji {
    /// Wallet fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Emoji character (null to remove)
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub emoji: Option<String>,
}

/// Response for emoji update
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SetWalletEmojiResponse {}

/// List all wallets
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(tag = "Wallets", description = "List every wallet, of any kind.")
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetWallets {}

/// Response with all wallets
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetWalletsResponse {
    /// List of wallets
    pub wallets: Vec<WalletInfo>,
}

/// Get a specific wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Get a wallet by fingerprint, or the active wallet if no fingerprint is given."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetWallet {
    /// Wallet fingerprint (uses currently logged in if null)
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true, example = 1_234_567_890))]
    pub fingerprint: Option<u32>,
}

/// Response with wallet information
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetWalletResponse {
    /// Wallet information if found
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub wallet: Option<WalletInfo>,
}

/// List all keys in the keychain
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Keys",
        description = "List the public information of every key in the keychain, including keys that aren't used by a wallet."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetKeys {}

/// Response with all keys in the keychain
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Keys"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetKeysResponse {
    /// List of keys
    pub keys: Vec<KeyInfo>,
}

/// Get a specific key from the keychain
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Keys",
        description = "Get the public information of a key in the keychain by fingerprint."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetKey {
    /// Key fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Response with key information
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Keys"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetKeyResponse {
    /// Key information if found
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub key: Option<KeyInfo>,
}

/// Add a key to the keychain
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Keys",
        description = "Add a key to the keychain from a mnemonic, secret key or public key, without creating a wallet for it. Use import_wallet to create a wallet instead."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddKey {
    /// Mnemonic phrase, or hex encoded secret or public key. A mnemonic or secret key is stored
    /// with its secret key
    pub key: String,
}

/// Response with the added key
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Keys"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddKeyResponse {
    /// Fingerprint of the key
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Remove a key from the keychain
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Keys",
        description = "Permanently remove a key from the keychain. A key that a BLS wallet uses can only be removed by deleting the wallet, and one that a vault uses is only removed if delete_vault_key is set. This can't be undone."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteKey {
    /// Key fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Whether to remove the key even though a vault uses it. Without another copy of the key, the
    /// vault may not be possible to use or recover anymore
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(default = false))]
    pub delete_vault_key: bool,
}

/// Response for key removal
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Keys"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteKeyResponse {}

/// Get wallet secret key
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Keys",
        description = "Get the secret key of a key in the keychain, along with its mnemonic if one was saved. Returns null if the key isn't in the keychain or only its public key is stored."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetSecretKey {
    /// Wallet fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Response with secret key information
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Keys"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetSecretKeyResponse {
    /// Secret key information, or null if the key isn't in the keychain or only its public key is
    /// stored
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub secrets: Option<SecretKeyInfo>,
}

/// Get the receive address for any wallet without switching sessions
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Get the receive address of any wallet on the given network, without logging into it. For a BLS wallet, this is its change address if one is set, and otherwise its first unused address. For a watch wallet, it's the first watched address."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetWalletAddress {
    /// Wallet fingerprint
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Network ID to look up the address on (e.g. "mainnet", "testnet11")
    #[cfg_attr(feature = "openapi", schema(example = "mainnet"))]
    pub network_id: String,
}

/// Response with the wallet's receive address
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetWalletAddressResponse {
    /// The wallet's current receive address
    pub address: String,
}

/// List all custom theme NFTs
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Themes",
        description = "List the themes saved from theme NFTs, as JSON."
    )
)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetUserThemes {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetUserThemesResponse {
    /// The JSON of each saved theme
    pub themes: Vec<String>,
}

/// Get a specific theme NFT
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Themes",
        description = "Get a theme saved from a theme NFT, as JSON, by the NFT's ID."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetUserTheme {
    /// NFT ID of the theme
    pub nft_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GetUserThemeResponse {
    /// Theme data if found
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub theme: Option<String>,
}

/// Save a theme NFT to the wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Themes",
        description = "Save the theme in the off-chain metadata of an NFT in the active wallet, so it can be selected. If the NFT isn't in the wallet or its metadata hasn't been downloaded, nothing is saved, though no error is returned."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SaveUserTheme {
    /// NFT ID of the theme
    pub nft_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SaveUserThemeResponse {}

/// Delete a theme NFT from the wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(tag = "Themes", description = "Delete a theme saved from a theme NFT.")
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteUserTheme {
    /// NFT ID of the theme
    pub nft_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeleteUserThemeResponse {}

/// Import a watch-only wallet from addresses
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Import a read-only wallet that watches one or more addresses. Their prefix isn't checked, since the wallet's network decides how they're shown, so addresses for another network can be imported before switching the wallet to it. Its balances, assets and history are synced, but it can't create or sign transactions, since the puzzle reveals of its coins are unknown. Optionally logs into the wallet."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportWatchWallet {
    /// Display name for the wallet
    pub name: String,
    /// Addresses to watch, on any network. The first one is the receive address
    pub addresses: Vec<String>,
    /// Whether to automatically login after import
    #[serde(default = "yes")]
    #[cfg_attr(feature = "openapi", schema(default = true))]
    pub login: bool,
    /// Optional emoji identifier
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(nullable = true))]
    pub emoji: Option<String>,
}

/// Response with the imported watch wallet's fingerprint
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportWatchWalletResponse {
    /// Fingerprint assigned to the wallet. It's derived from its addresses, since it has no key
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
}

/// Watch more addresses in a watch wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Add addresses to a watch wallet. If it's the active wallet, they're synced right away, without a full resync. Addresses it already watches are ignored."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddWatchAddresses {
    /// Fingerprint of the watch wallet
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Addresses to watch, on any network
    pub addresses: Vec<String>,
}

/// Response for adding watched addresses
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddWatchAddressesResponse {}

/// Stop watching addresses in a watch wallet
#[cfg_attr(
    feature = "openapi",
    crate::openapi_attr(
        tag = "Wallets",
        description = "Remove addresses from a watch wallet, along with the coins synced for them. A watch wallet must keep at least one address."
    )
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RemoveWatchAddresses {
    /// Fingerprint of the watch wallet
    #[cfg_attr(feature = "openapi", schema(example = 1_234_567_890))]
    pub fingerprint: u32,
    /// Addresses to stop watching
    pub addresses: Vec<String>,
}

/// Response for removing watched addresses
#[cfg_attr(feature = "openapi", crate::openapi_attr(tag = "Wallets"))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RemoveWatchAddressesResponse {}
