use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WalletInfo {
    pub name: String,
    pub fingerprint: u32,
    pub kind: WalletKind,
    pub network_id: String,
    pub emoji: Option<String>,
}

/// The kind of wallet, which determines how its addresses are found and whether it can sign
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum WalletKind {
    /// A BLS key, whose addresses are derived from its master public key. The key is in the
    /// keychain under the wallet's fingerprint
    Bls,
    /// A read-only list of addresses, whose puzzle reveals are unknown
    Watch {
        /// The addresses being watched. The first one is the receive address
        addresses: Vec<String>,
    },
    /// A vault, whose keys can be changed without changing its address. The keys that Sage has for
    /// it are separate entries in the keychain
    Vault {
        /// The vault ID, which starts with `vault1`
        vault_id: String,
        /// The hex encoded launcher ID, which is the same thing as the vault ID
        launcher_id: String,
        /// The fingerprints of the keys that Sage has for the vault
        keys: Vec<u32>,
    },
}
