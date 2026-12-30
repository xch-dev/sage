use serde::{Deserialize, Serialize};

use crate::{Amount, Asset};

/// What a vault is doing on chain
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultState {
    /// The vault isn't known to be on chain yet, or hasn't been synced
    NotSynced,
    Active,
    /// The recovery key has started to replace the vault's keys. The custody key can still stop it
    Recovering,
    /// The vault was ended for good, so nothing at its addresses can be spent anymore
    Closed,
}

/// The kind of a key in a vault
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultKeyKind {
    /// The only kind of key that Sage can sign with
    Bls,
    /// A key in a phone's or computer's secure hardware
    #[serde(rename = "secp256r1")]
    Secp256r1,
    /// A key like those of Bitcoin and Ethereum wallets
    #[serde(rename = "secp256k1")]
    Secp256k1,
    Passkey,
    /// Another vault
    Vault,
}

/// A key in a vault
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultKeyInfo {
    pub kind: VaultKeyKind,
    /// The hex encoded public key, or the vault ID of another vault
    pub key: String,
    /// Whether signatures stay valid when the vault is used for something else in the meantime,
    /// which lets offers and other pending transactions exist side by side
    pub is_puzzle_signed: bool,
    /// The fingerprint of the keychain entry that Sage signs with, if it has this key
    pub fingerprint: Option<u32>,
}

/// The keys on one side of a vault
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultKeyGroup {
    pub keys: Vec<VaultKeyInfo>,
    /// How many of the keys have to sign
    pub threshold: u32,
    /// Whether Sage has enough of the keys to sign
    pub can_sign: bool,
}

/// How a vault is set up
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultSetup {
    /// The keys that send, trade and change keys
    pub custody: VaultKeyGroup,
    /// The keys that can replace the custody keys if they're lost, after the recovery wait
    pub recovery: VaultKeyGroup,
    /// How long a recovery takes, in seconds
    #[cfg_attr(feature = "openapi", schema(example = 43200))]
    pub recovery_wait: u64,
}

/// A recovery that has started, but not finished yet
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultRecoveryInfo {
    /// When it started, as the unix timestamp of its block
    pub started_at: Option<u64>,
    /// From when on it can be finished, as a unix timestamp
    pub finishes_at: Option<u64>,
    /// How the vault will be set up once it's finished, or `null` if whoever started it left out
    /// what it leads to
    pub target: Option<VaultSetup>,
    /// Whether finishing it can only do what was decided when it started. If not, whoever finishes
    /// it can add to that without a signature. It's `false` if `target` is unknown
    pub is_sealed: bool,
    /// Whether Sage started it, or the user said that they did on another device. If not, somebody
    /// else may have the recovery key
    pub is_expected: bool,
    /// Whether the recovery wait is over, going by the time on chain. It's `null` if that can't be
    /// told yet
    pub is_wait_over: Option<bool>,
    /// Whether Sage has enough of the vault's custody keys to stop it. If how the vault was set up
    /// before isn't known, stopping it takes new recovery keys
    pub can_stop: bool,
    /// Whether it makes sense to finish it
    pub finish: VaultFinishOption,
}

/// What finishing a recovery means for the user, which depends on the keys that Sage has
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultFinishOption {
    /// Sage can sign for the vault once it's finished
    Available,
    /// Sage can sign for the vault once it's finished, but so could keys that Sage doesn't have, or
    /// it ends up with another recovery key or a shorter wait. This only makes sense if the user
    /// started the recovery
    SharedControl,
    /// It's refused, since the recovery can be stopped instead. It isn't known to be the user's, it
    /// would give the vault to keys that Sage doesn't have, or whoever finishes it could add to it
    StopInstead,
    /// Somebody else's keys control the vault once it's finished, but Sage can recover it again right
    /// away. This only makes sense if the user started the recovery
    RecoverAgain,
    /// Sage has none of the keys that control the vault once it's finished
    UnknownKeys,
    /// It's refused, since it isn't known what the recovery leads to
    Unknown,
}

/// Which of a vault's keys a key is
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultKeyRole {
    Custody,
    Recovery,
    /// It's still the recovery key, but a recovery is running that replaces it
    ReplacedRecovery,
    /// It was the recovery key once, but no longer recovers the vault
    FormerRecovery,
    /// It isn't in the vault as far as Sage can tell. That isn't certain if how the vault is set up
    /// is unknown
    None,
}

/// A vault on chain, which may not be a wallet yet
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FoundVault {
    /// The vault ID, which starts with `vault1`
    pub vault_id: String,
    /// The hex encoded launcher ID, which is the same thing as the vault ID
    pub launcher_id: String,
    pub state: VaultState,
    /// How the vault is set up, or was before a recovery that's still running. It's `null` if Sage
    /// doesn't recognize it
    pub setup: Option<VaultSetup>,
    pub recovery: Option<VaultRecoveryInfo>,
    /// The XCH at the vault's first addresses. Other assets aren't counted
    pub balance: Amount,
    /// When the vault was created, as a unix timestamp
    pub created_at: Option<u64>,
    /// When the vault was last used, as a unix timestamp
    pub last_used_at: Option<u64>,
    /// Which key was searched with, if it was a key
    pub key_role: Option<VaultKeyRole>,
    /// The fingerprint of the vault's wallet, if it has been imported already
    pub fingerprint: Option<u32>,
}

/// How a vault makes offers
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultOfferMode {
    /// Like any other wallet
    Normal,
    /// Using the vault for something else would cancel a normal offer, because of the kind of key
    /// it has. So coins are set aside for offers, unless a normal one is asked for
    CoinSigned,
    /// The vault hasn't been used since its keys were set. Until it is, coins are always set aside
    /// for offers
    NotUsedYet,
}

/// A coin that a vault has set aside for an offer
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReservedCoin {
    pub coin_id: String,
    pub asset: Asset,
    pub amount: Amount,
    /// The offer that it's for. It's `null` if this wallet doesn't have the offer, such as after the
    /// vault was imported on another device, but somebody else may still be able to take it
    pub offer_id: Option<String>,
}

/// A custody key that a vault is about to have
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NewVaultKey {
    /// A new key with its own words, which are kept in the keychain
    New,
    /// A key that's derived from a wallet's secret key, so the wallet's words back it up. The
    /// wallet's own key isn't used, since a vault's keys are public
    Wallet { fingerprint: u32 },
}

/// A wallet that can pay for a vault
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultPayer {
    pub fingerprint: u32,
    pub name: String,
    pub emoji: Option<String>,
    /// The XCH that it can pay with, as of when it was last synced. That includes the coins that it
    /// already holds for the open vault
    pub balance: Amount,
}

/// Something that decides who controls a vault
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultOperationKind {
    Create,
    ChangeKeys,
    StartRecovery,
    StopRecovery,
    FinishRecovery,
}

/// How far an operation has come
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VaultOperationState {
    /// It isn't in a block yet. Sage keeps submitting it
    Pending,
    /// It's submitted once that's possible. A recovery can only be finished after its wait. The keys
    /// are changed once the vault's other pending transactions are confirmed or have expired, since
    /// nothing that was signed before it could be confirmed after it
    Waiting,
    /// It has to be signed again, but Sage doesn't have the recovery words anymore. They have to be
    /// entered again
    NeedsKey,
    /// It's in a block, but a reorg could still undo that. If it does, Sage submits it again
    Confirming,
    /// The user cancelled it, but it could still happen until something else rules it out
    Cancelling,
    /// Something else ruled it out, so it never will happen
    Failed,
}

/// Something that Sage does to a vault, until it's final
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultOperationInfo {
    pub kind: VaultOperationKind,
    pub state: VaultOperationState,
    /// How the vault will be set up once it's done. It's `null` if that's how it's set up already
    pub target: Option<VaultSetup>,
    /// The transaction fee
    pub fee: Amount,
    /// The fingerprint of the wallet that pays for it. It's `null` if the vault does, or if there's no
    /// fee to pay for a recovery
    pub payer: Option<u32>,
    /// How many blocks deep it is
    pub confirmations: u32,
    /// How many blocks deep it has to be to be final
    pub required_confirmations: u32,
    /// Why it couldn't be submitted the last time, or signed again
    pub error: Option<String>,
    /// When it was started, in seconds since the Unix epoch
    pub started_at: u64,
}

/// The vault of an open wallet
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VaultInfo {
    /// The vault ID, which starts with `vault1`
    pub vault_id: String,
    /// The hex encoded launcher ID, which is the same thing as the vault ID
    pub launcher_id: String,
    pub state: VaultState,
    /// How the vault is set up, or was before a recovery that's still running. It's `null` if Sage
    /// doesn't recognize it
    pub setup: Option<VaultSetup>,
    pub recovery: Option<VaultRecoveryInfo>,
    /// How the vault makes offers. It's `null` if it can't at the moment
    pub offer_mode: Option<VaultOfferMode>,
    /// What Sage is doing to the vault itself, such as creating it, until that's final
    pub operation: Option<VaultOperationInfo>,
    /// The fingerprints of keys that Sage still has, but which the vault doesn't use anymore. They
    /// can be deleted, since a reorg can't bring them back
    pub former_keys: Vec<u32>,
    /// The coin ID that the vault had during the last recovery that the user started, if it was
    /// stopped by something other than Sage. Whoever did that has the vault's custody keys
    pub stopped_recovery: Option<String>,
    /// Whether the recovery words alone are enough to find the vault. If not, Sage takes care of that
    /// with the vault's next transaction, or already did but it isn't confirmed. It's `null` if that
    /// hasn't been checked yet, or if none of the recovery keys can have words
    pub can_be_found: Option<bool>,
}
