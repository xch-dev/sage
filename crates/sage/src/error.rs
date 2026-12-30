use std::{
    array::TryFromSliceError,
    io,
    net::AddrParseError,
    num::{ParseIntError, TryFromIntError},
};

use chia_wallet_sdk::{
    client::ClientError,
    clvm_traits::{FromClvmError, ToClvmError},
    clvmr::error::EvalErr,
    prelude::*,
    utils::Bech32Error,
};
use hex::FromHexError;
use sage_api::{ErrorKind, HandleErrorCode, RecipientError};
use sage_assets::UriError;
use sage_database::DatabaseError;
use sage_keychain::KeychainError;
use sage_wallet::{SyncCommand, VaultKitError, WalletError, XchandlesApiError, XchandlesError};
use sqlx::migrate::MigrateError;
use thiserror::Error;
use tokio::{sync::mpsc::error::SendError, time::error::Elapsed};
use tracing::{metadata::ParseLevelError, subscriber::SetGlobalDefaultError};
use tracing_appender::rolling::InitError;
use tracing_subscriber::util::TryInitError;

use crate::SplashError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Keychain error: {0}")]
    Keychain(#[from] KeychainError),

    #[error("Address error: {0}")]
    Address(#[from] Bech32Error),

    #[error("Wallet error: {0}")]
    Wallet(#[from] WalletError),

    #[error("Database error: {0}")]
    Database(#[from] DatabaseError),

    #[error("Client error: {0}")]
    Client(#[from] ClientError),

    #[error("Driver error: {0}")]
    Driver(#[from] DriverError),

    #[error("XCHandles error: {0}")]
    Xchandles(#[from] XchandlesError),

    #[error("URI error: {0}")]
    Uri(#[from] UriError),

    #[error("To CLVM error: {0}")]
    ToClvm(#[from] ToClvmError),

    #[error("From CLVM error: {0}")]
    FromClvm(#[from] FromClvmError),

    #[error("BLS error: {0}")]
    Bls(#[from] chia_wallet_sdk::chia::bls::Error),

    #[error("BIP39 error: {0}")]
    Bip39(#[from] bip39::Error),

    #[error("Send error: {0}")]
    Send(#[from] SendError<SyncCommand>),

    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    #[error("TOML deserialization error: {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("TOML serialization error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("Bincode error: {0}")]
    Bincode(#[from] bincode::error::EncodeError),

    #[error("Logging initialization error: {0}")]
    LogSubscriber(#[from] TryInitError),

    #[error("Logging initialization error: {0}")]
    LogAppender(#[from] InitError),

    #[error("Set global default logger error: {0}")]
    SetGlobalDefault(#[from] SetGlobalDefaultError),

    #[error("Parse log level error: {0}")]
    ParseLogLevel(#[from] ParseLevelError),

    #[error("Hex decoding error: {0}")]
    Hex(#[from] FromHexError),

    #[error("Try from slice error: {0}")]
    TryFromSlice(#[from] TryFromSliceError),

    #[error("Try from int error: {0}")]
    TryFromInt(#[from] TryFromIntError),

    #[error("Parse int error: {0}")]
    ParseInt(#[from] ParseIntError),

    #[error("SQLx error: {0}")]
    Sqlx(#[from] sqlx::Error),

    #[error("SQLx Migration error: {0}")]
    SqlxMigration(#[from] MigrateError),

    #[error("No wallet support rule for {0}")]
    MissingWalletSupport(String),

    #[error("Unknown network")]
    UnknownNetwork,

    #[error("Unknown fingerprint")]
    UnknownFingerprint,

    #[error("Wallet {0} already exists")]
    WalletExists(u32),

    #[error("Key {0} is used by a wallet, so it can only be removed by deleting the wallet")]
    KeyInUse(u32),

    #[error("Key {0} is used by the vault \"{1}\", which may not be possible to use without it")]
    KeyUsedByVault(u32, String),

    #[error(transparent)]
    VaultKit(#[from] VaultKitError),

    #[error("Invalid vault ID: {0}")]
    InvalidVaultId(String),

    #[error("There's no vault with the launcher ID {0} on this network")]
    MissingVault(Bytes32),

    #[error(
        "Nothing has been spent from this address, so there's no way to tell which vault it belongs to"
    )]
    UnusedVaultAddress,

    #[error("This address doesn't belong to a vault")]
    NotVaultAddress,

    #[error("This recovery kit is for another vault")]
    OtherVaultKit,

    #[error("This key isn't one of the vault's keys")]
    NotVaultKey,

    #[error("A public key can't sign for a vault, so its words or secret key are needed")]
    VaultKeyWithoutSecret,

    #[error("Sage doesn't recognize how this vault is set up")]
    UnknownVaultSetup,

    #[error("The recovery key of a vault has 24 words")]
    RecoveryKeyWords,

    #[error(
        "These are the words of the wallet with the fingerprint {0}. A vault makes the public keys that it uses known to everyone, which would reveal the wallet's addresses, so it needs words of its own"
    )]
    VaultKeyIsWallet(u32),

    #[error("A key can't be both a custody key and a recovery key")]
    SharedVaultKey,

    #[error("The recovery wait has to be at least an hour")]
    RecoveryWaitTooShort,

    #[error("The recovery wait can't be longer than a year")]
    RecoveryWaitTooLong,

    #[error("Wallet {0} can't pay for a vault. It has to be a seed phrase wallet on this network")]
    CannotPayForVault(u32),

    #[error("None of the wallets on this network can pay for a vault")]
    NoVaultPayer,

    #[error("Wallet {0} already has too many vault keys")]
    TooManyVaultKeys(u32),

    #[error(
        "The coin that would create this vault was used for something else, so it can't be created anymore"
    )]
    VaultPaymentSpent,

    #[error("This wallet's coins have changed since it was last synced. Open it, then try again")]
    StaleVaultPayer,

    #[error("This vault isn't waiting to be created or changed")]
    VaultNotPending,

    #[error("This wouldn't change anything about the vault")]
    VaultUnchanged,

    #[error(
        "The vault had exactly these keys before. Whatever they signed back then could be used again, so at least one custody key has to be new"
    )]
    EarlierVaultKeys,

    #[error("Sage is already changing the vault. Wait until that's confirmed, or cancel it first")]
    VaultAlreadyChanging,

    #[error(
        "Sage is still changing a vault that uses key {0}. It can be deleted once that's final"
    )]
    KeyOfChangingVault(u32),

    #[error("These words aren't this vault's recovery key")]
    NotRecoveryKey,

    #[error("That's this vault's custody key. You don't need to recover it")]
    CustodyKeyForRecovery,

    #[error(
        "Recovering this vault takes {needed} of its recovery keys, and there are only {found}"
    )]
    NotEnoughRecoveryKeys { needed: usize, found: usize },

    #[error("This vault isn't being recovered")]
    VaultNotRecovering,

    #[error("The recovery can't be finished until its wait is over")]
    RecoveryWaitNotOver,

    #[error(
        "The recovery can be stopped instead. Finishing it would hand the vault to other keys, or could let somebody else add to it"
    )]
    RecoveryHasToBeStopped,

    #[error("Sage can't tell what finishing this recovery would do. Use the app that started it")]
    UnknownRecovery,

    #[error("Sage doesn't have the keys that would control the vault, so this has to be confirmed")]
    UnknownKeysAfterRecovery,

    #[error("The vault has been changed since then, so this can't happen the way it was meant to")]
    VaultChangedMeanwhile,

    #[error(
        "The new fee has to be at least {0} mojos, or nodes wouldn't replace the last transaction"
    )]
    VaultFeeNotRaised(u64),

    #[error("The vault doesn't exist until its creation is confirmed, so it has no address yet")]
    VaultNotCreated,

    #[error(
        "This vault is still being created. Deleting it now could lose anything that's sent to it, so wait until that's final, or cancel its creation first"
    )]
    VaultBeingCreated,

    #[error(
        "Sage is still changing this vault, so it isn't certain yet which keys it needs. Keep its keys when you delete it, or wait until that's final"
    )]
    VaultKeysChanging,

    #[error("Couldn't tell whether a vault is still being created: {0}")]
    VaultCreationCheck(#[source] sqlx::Error),

    #[error("A vault can't sign messages, since its addresses don't have public keys")]
    VaultPublicKeys,

    #[error("A vault's change always returns to the vault")]
    VaultChangeAddress,

    #[error("A vault only exists on the network that it was created on")]
    VaultNetwork,

    #[error(
        "{0} partial offers of this wallet still hold funds, and deleting its data would delete          the terms that are needed to get them back. Cancel those offers first."
    )]
    PartialOffersHoldFunds(i64),

    #[error(
        "The wallet's database couldn't be checked for partial offers that hold funds, so it \
         wasn't deleted: {0}"
    )]
    PartialOfferCheck(sqlx::Error),

    #[error(
        "One of this vault's transactions could still be confirmed. Its data can be deleted once \
         that has happened, or once the transaction has expired."
    )]
    PendingVaultTransaction,

    #[error(
        "The wallet's database couldn't be checked for a vault's pending transactions, so it \
         wasn't deleted: {0}"
    )]
    VaultTransactionCheck(sqlx::Error),

    #[error("A different key with fingerprint {0} is already in the keychain")]
    KeyConflict(u32),

    #[error("Key {0} is already in the keychain")]
    KeyExists(u32),

    #[error("Fingerprint {0} is already used by a different kind of wallet")]
    FingerprintCollision(u32),

    #[error("No free fingerprint could be found for this wallet")]
    NoFreeFingerprint,

    #[error("A watch wallet needs at least one address")]
    NoWatchAddresses,

    #[error("Wallet {0} isn't a watch wallet")]
    NotWatchWallet(u32),

    #[error("Not logged in")]
    NotLoggedIn,

    #[error("Invalid key")]
    InvalidKey,

    #[error("{0}")]
    InvalidMnemonic(String),

    #[error("Wrong address prefix: {0}")]
    AddressPrefix(String),

    #[error("Invalid amount: {0}")]
    InvalidAmount(String),

    #[error("Invalid coin amount: {0}")]
    InvalidCoinAmount(String),

    #[error("The offer's NFT royalties are not the ones that were approved")]
    OfferRoyaltiesChanged,

    #[error("Sage cannot verify payment of a revocable token for an app partial offer")]
    RevocableAppPayment,

    #[error("The vault's reservation requirements changed. Review the offer again.")]
    OfferReservationChanged,

    #[error("The offer's expiration is in the past")]
    OfferExpirationInPast,

    #[error("The offer has expired, so it can no longer be taken")]
    OfferExpired,

    #[error("The transaction has expired, so it can no longer be submitted")]
    TransactionExpired,

    #[error("Invalid hash: {0}")]
    InvalidHash(String),

    #[error("Invalid coin id: {0}")]
    InvalidCoinId(String),

    #[error("Invalid DID id: {0}")]
    InvalidDidId(String),

    #[error("Invalid NFT id: {0}")]
    InvalidNftId(String),

    #[error("Invalid option contract id: {0}")]
    InvalidOptionId(String),

    #[error("Invalid collection id: {0}")]
    InvalidCollectionId(String),

    #[error("Invalid asset id: {0}")]
    InvalidAssetId(String),

    #[error("Invalid offer id: {0}")]
    InvalidOfferId(String),

    #[error("Invalid percentage: {0}")]
    InvalidPercentage(String),

    #[error("Invalid signature: {0}")]
    InvalidSignature(String),

    #[error("Invalid public key: {0}")]
    InvalidPublicKey(String),

    #[error("Cannot specify both collection and DID")]
    InvalidGroup,

    #[error("Wallet is cold and cannot be used for signing")]
    NoSigningKey,

    #[error("Missing coin: {0}")]
    MissingCoin(Bytes32),

    #[error("Missing CAT: {0}")]
    MissingCat(Bytes32),

    #[error("Missing DID: {0}")]
    MissingDid(Bytes32),

    #[error("Missing NFT: {0}")]
    MissingNft(Bytes32),

    #[error("Missing option: {0}")]
    MissingOption(Bytes32),

    #[error("Missing CAT coin: {0}")]
    MissingCatCoin(Bytes32),

    #[error("Missing DID coin: {0}")]
    MissingDidCoin(Bytes32),

    #[error("Missing NFT coin: {0}")]
    MissingNftCoin(Bytes32),

    #[error("Missing offer: {0}")]
    MissingOffer(Bytes32),

    #[error(
        "Offer {0} can't be cancelled on-chain until the transaction splitting its coins is confirmed"
    )]
    OfferPending(Bytes32),

    #[error("Coin already spent: {0}")]
    CoinSpent(Bytes32),

    #[error(
        "Coin {0} cannot be selected: it must be this wallet's, confirmed, unspent, of an asset this transaction spends, and not pending or locked in an offer"
    )]
    CoinNotSelectable(Bytes32),

    #[error("IP addr parse error: {0}")]
    IpAddrParse(#[from] AddrParseError),

    #[error("No peers are currently available")]
    NoPeers,

    #[error("Could not fetch NFT with id: {0}")]
    CouldNotFetchNft(Bytes32),

    #[error("Could not fetch option with id: {0}")]
    CouldNotFetchOption(Bytes32),

    #[error("Invalid theme JSON format")]
    InvalidThemeJson,

    #[error("Missing theme data in NFT metadata")]
    MissingThemeData,

    #[error("CLVM eval error: {0}")]
    Eval(#[from] EvalErr),

    #[error("Missing asset id")]
    MissingAssetId,

    #[error("Database version too old")]
    DatabaseVersionTooOld,

    #[error("The database shared by this network's wallets can't be migrated")]
    SharedDatabaseVersionTooOld,

    #[error("Sage did not initialize successfully, so changes cannot be saved")]
    NotInitialized,

    #[error("Another instance of Sage is already running with this data directory")]
    AlreadyRunning,

    #[error(
        "The config file at {path} is invalid: {error}\nFix or delete this file, then restart Sage. Deleting it resets the settings it contains, but doesn't affect your keys."
    )]
    InvalidConfig {
        path: String,
        error: toml::de::Error,
    },

    #[error("Timeout")]
    Timeout(#[from] Elapsed),

    #[error("At most {0} addresses can be looked up at once")]
    TooManyAddresses(usize),

    #[error("The transaction expiration must be at least {0} seconds, or 0 for none")]
    TransactionExpirationTooShort(u64),

    #[error("The RPC server port can't be 0")]
    InvalidRpcPort,

    #[error("Contact {0} not found")]
    MissingContact(u32),

    #[error("Invalid contact: {0}")]
    InvalidContact(String),

    #[error("{recipient} is already saved as the contact {name}")]
    DuplicateContactRecipient {
        recipient: String,
        name: String,
        id: u32,
    },

    #[error("Another contact is already named {name}")]
    DuplicateContactName { name: String, id: u32 },

    #[error("These contacts are for the network {0}, not the current network")]
    ContactNetworkMismatch(String),

    #[error("{}", recipient_errors_message(.0))]
    Recipients(Vec<RecipientError>),

    #[error("The offer can't be taken: {0}")]
    OfferHandleNft(String),

    #[error("{0}")]
    Splash(#[from] SplashError),

    #[error(
        "A CAT in the offer has other revocation terms than the same CAT in this wallet, so it \
        can't be traded"
    )]
    OfferRevocationTerms,

    #[error(
        "The offer doesn't ask for NFT or option {0} itself, or asks for other payments made with it"
    )]
    OfferSingletonPayments(Bytes32),

    #[error(
        "Option {0} couldn't be verified, so it might not hold what it says. Make sure you're \
        connected to a peer and try again"
    )]
    UnverifiedOption(Bytes32),

    #[error(
        "Option {0} can't be exercised by this wallet: its strike CAT has other revocation terms \
        than the same CAT in this wallet"
    )]
    OptionRevocationTerms(Bytes32),

    #[error("Option {0} doesn't hold anything anymore, so it can't be exercised")]
    EmptyOption(Bytes32),
}

fn recipient_errors_message(errors: &[RecipientError]) -> String {
    errors
        .iter()
        .map(|error| error.reason.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

impl Error {
    /// The recipients which couldn't be used, if that's why the request failed.
    pub fn recipient_errors(&self) -> Option<&[RecipientError]> {
        match self {
            Self::Recipients(errors) => Some(errors),
            _ => None,
        }
    }

    /// Whether the wallet's spendable coins can't cover the request. Nothing was sent, since coins are
    /// picked before anything is signed.
    pub fn is_insufficient_funds(&self) -> bool {
        matches!(self, Self::Wallet(error) if error.is_insufficient_funds())
    }

    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Recipients(..) => ErrorKind::Recipient,
            Self::Wallet(..) | Self::NoSigningKey => ErrorKind::Wallet,
            Self::Xchandles(error) => match error {
                XchandlesError::Database(..) => ErrorKind::Internal,
                error if error.is_not_registered() => ErrorKind::NotFound,
                // Failures that may succeed if retried, rather than a problem with the request.
                error if error.is_unavailable() => ErrorKind::Internal,
                _ => ErrorKind::Api,
            },
            Self::Splash(error) => {
                if error.is_node_failure() {
                    ErrorKind::Internal
                } else {
                    ErrorKind::Api
                }
            }
            Self::NotLoggedIn => ErrorKind::Unauthorized,
            Self::Keychain(error) => match error {
                KeychainError::Decrypt => ErrorKind::Unauthorized,
                KeychainError::KeyExists
                | KeychainError::Encode(..)
                | KeychainError::Decode(..)
                | KeychainError::Encrypt
                | KeychainError::Bls(..)
                | KeychainError::Bip39(..)
                | KeychainError::Argon2(..) => ErrorKind::Internal,
            },
            Self::SqlxMigration(..) | Self::DatabaseVersionTooOld => ErrorKind::DatabaseMigration,
            Self::SharedDatabaseVersionTooOld => ErrorKind::SharedDatabaseMigration,
            Self::Send(..)
            | Self::Io(..)
            | Self::Client(..)
            | Self::Sqlx(..)
            | Self::Bip39(..)
            | Self::TomlDe(..)
            | Self::TomlSer(..)
            | Self::LogAppender(..)
            | Self::LogSubscriber(..)
            | Self::SetGlobalDefault(..)
            | Self::ParseLogLevel(..)
            | Self::Database(..)
            | Self::ToClvm(..)
            | Self::FromClvm(..)
            | Self::Bincode(..)
            | Self::Eval(..)
            | Self::Driver(..)
            | Self::Timeout(..)
            | Self::NotInitialized
            | Self::InvalidConfig { .. }
            | Self::FingerprintCollision(..)
            | Self::MissingWalletSupport(..)
            | Self::NoFreeFingerprint => ErrorKind::Internal,
            Self::AlreadyRunning => ErrorKind::AlreadyRunning,
            Self::CustodyKeyForRecovery => ErrorKind::VaultCustodyKey,
            Self::UnknownFingerprint
            | Self::UnknownNetwork
            | Self::MissingCoin(..)
            | Self::MissingCatCoin(..)
            | Self::MissingDidCoin(..)
            | Self::MissingNftCoin(..)
            | Self::MissingCat(..)
            | Self::MissingDid(..)
            | Self::MissingNft(..)
            | Self::MissingOption(..)
            | Self::MissingOffer(..)
            | Self::MissingContact(..)
            | Self::MissingVault(..)
            | Self::UnusedVaultAddress => ErrorKind::NotFound,
            Self::Bls(..)
            | Self::Hex(..)
            | Self::InvalidKey
            | Self::WalletExists(..)
            | Self::KeyInUse(..)
            | Self::KeyUsedByVault(..)
            | Self::VaultNetwork
            | Self::VaultKit(..)
            | Self::InvalidVaultId(..)
            | Self::NotVaultAddress
            | Self::OtherVaultKit
            | Self::NotVaultKey
            | Self::VaultKeyWithoutSecret
            | Self::UnknownVaultSetup
            | Self::RecoveryKeyWords
            | Self::VaultKeyIsWallet(..)
            | Self::SharedVaultKey
            | Self::RecoveryWaitTooShort
            | Self::RecoveryWaitTooLong
            | Self::CannotPayForVault(..)
            | Self::NoVaultPayer
            | Self::TooManyVaultKeys(..)
            | Self::VaultPaymentSpent
            | Self::StaleVaultPayer
            | Self::VaultNotPending
            | Self::VaultUnchanged
            | Self::EarlierVaultKeys
            | Self::VaultAlreadyChanging
            | Self::KeyOfChangingVault(..)
            | Self::NotRecoveryKey
            | Self::NotEnoughRecoveryKeys { .. }
            | Self::VaultNotRecovering
            | Self::RecoveryWaitNotOver
            | Self::RecoveryHasToBeStopped
            | Self::UnknownRecovery
            | Self::UnknownKeysAfterRecovery
            | Self::VaultFeeNotRaised(..)
            | Self::VaultChangedMeanwhile
            | Self::VaultNotCreated
            | Self::VaultBeingCreated
            | Self::VaultKeysChanging
            | Self::VaultCreationCheck(..)
            | Self::VaultPublicKeys
            | Self::VaultChangeAddress
            | Self::PartialOffersHoldFunds(..)
            | Self::PartialOfferCheck(..)
            | Self::PendingVaultTransaction
            | Self::VaultTransactionCheck(..)
            | Self::KeyConflict(..)
            | Self::KeyExists(..)
            | Self::NoWatchAddresses
            | Self::NotWatchWallet(..)
            | Self::InvalidMnemonic(..)
            | Self::TryFromSlice(..)
            | Self::TryFromInt(..)
            | Self::ParseInt(..)
            | Self::AddressPrefix(..)
            | Self::InvalidAmount(..)
            | Self::InvalidCoinAmount(..)
            | Self::OfferRoyaltiesChanged
            | Self::RevocableAppPayment
            | Self::OfferReservationChanged
            | Self::OfferExpirationInPast
            | Self::OfferExpired
            | Self::TransactionExpired
            | Self::Address(..)
            | Self::InvalidDidId(..)
            | Self::InvalidNftId(..)
            | Self::InvalidOptionId(..)
            | Self::InvalidCollectionId(..)
            | Self::InvalidCoinId(..)
            | Self::InvalidHash(..)
            | Self::InvalidAssetId(..)
            | Self::InvalidOfferId(..)
            | Self::InvalidPercentage(..)
            | Self::InvalidSignature(..)
            | Self::InvalidPublicKey(..)
            | Self::CoinSpent(..)
            | Self::CoinNotSelectable(..)
            | Self::Uri(..)
            | Self::IpAddrParse(..)
            | Self::NoPeers
            | Self::CouldNotFetchNft(..)
            | Self::CouldNotFetchOption(..)
            | Self::MissingAssetId
            | Self::InvalidGroup
            | Self::InvalidThemeJson
            | Self::MissingThemeData
            | Self::TooManyAddresses(..)
            | Self::TransactionExpirationTooShort(..)
            | Self::InvalidRpcPort
            | Self::InvalidContact(..)
            | Self::DuplicateContactRecipient { .. }
            | Self::DuplicateContactName { .. }
            | Self::ContactNetworkMismatch(..)
            | Self::OfferHandleNft(..)
            | Self::OfferRevocationTerms
            | Self::OfferSingletonPayments(..)
            | Self::UnverifiedOption(..)
            | Self::OptionRevocationTerms(..)
            | Self::EmptyOption(..)
            | Self::OfferPending(..) => ErrorKind::Api,
        }
    }

    /// A machine-readable reason for an `XCHandles` failure, so that callers can tell the
    /// cases apart without parsing the message.
    pub fn handle_error_code(&self) -> Option<HandleErrorCode> {
        let Self::Xchandles(error) = self else {
            return None;
        };

        Some(match error {
            XchandlesError::InvalidHandle(..) => HandleErrorCode::InvalidHandle,
            XchandlesError::UnsupportedNetwork => HandleErrorCode::UnsupportedNetwork,
            XchandlesError::Expired { .. }
            | XchandlesError::Api(XchandlesApiError::HandleExpired) => HandleErrorCode::Expired,
            XchandlesError::Api(XchandlesApiError::HandleNotFound) => HandleErrorCode::NotFound,
            XchandlesError::Database(..) => return None,
            error if error.is_unavailable() => HandleErrorCode::Unavailable,
            _ => HandleErrorCode::VerificationFailed,
        })
    }
}

#[cfg(test)]
mod tests {
    use sage_wallet::HandleError;

    use super::*;

    #[test]
    fn test_xchandles_error_kinds() {
        let kind = |error: XchandlesError| Error::from(error).kind();

        assert!(matches!(kind(XchandlesError::NoPeers), ErrorKind::Internal));
        assert!(matches!(kind(XchandlesError::Timeout), ErrorKind::Internal));
        assert!(matches!(
            kind(XchandlesError::InvalidLineage),
            ErrorKind::Api
        ));
        assert!(matches!(
            kind(XchandlesError::UnsupportedNetwork),
            ErrorKind::Api
        ));
        assert!(matches!(
            kind(XchandlesError::Expired {
                expiration: 0,
                timestamp: 0
            }),
            ErrorKind::NotFound
        ));
    }

    #[test]
    fn test_splash_error_kinds() {
        let kind = |error: SplashError| Error::from(error).kind();

        // The UI stops submitting a batch of offers at an internal error.
        for error in [
            SplashError::Unreachable("http://localhost:4000".to_string()),
            SplashError::NoAnswer,
            SplashError::Redirected,
            SplashError::UnexpectedResponse(404),
        ] {
            assert!(matches!(kind(error), ErrorKind::Internal));
        }

        for error in [
            SplashError::OfferNotActive,
            SplashError::NothingRequested,
            SplashError::UnknownTerms,
            SplashError::NothingToFill,
            SplashError::Refused("too large".to_string()),
            SplashError::PartialRefused("invalid".to_string()),
        ] {
            assert!(matches!(kind(error), ErrorKind::Api));
        }
    }

    #[test]
    fn test_xchandles_error_codes() {
        let code = |error: XchandlesError| Error::from(error).handle_error_code();

        assert_eq!(
            code(XchandlesError::InvalidHandle(HandleError::InvalidLength)),
            Some(HandleErrorCode::InvalidHandle)
        );
        assert_eq!(
            code(XchandlesError::UnsupportedNetwork),
            Some(HandleErrorCode::UnsupportedNetwork)
        );
        assert_eq!(
            code(XchandlesApiError::HandleNotFound.into()),
            Some(HandleErrorCode::NotFound)
        );
        assert_eq!(
            code(XchandlesApiError::HandleExpired.into()),
            Some(HandleErrorCode::Expired)
        );
        assert_eq!(
            code(XchandlesError::Expired {
                expiration: 0,
                timestamp: 0
            }),
            Some(HandleErrorCode::Expired)
        );
        for error in [
            XchandlesError::NoPeers,
            XchandlesError::Timeout,
            XchandlesApiError::IndexStale.into(),
            XchandlesError::SlotSpent(Bytes32::default()),
        ] {
            assert_eq!(code(error), Some(HandleErrorCode::Unavailable));
        }
        for error in [
            XchandlesError::InvalidLineage,
            XchandlesError::ResponseMismatch,
            XchandlesError::ResolvedSingletonMelted(Bytes32::default()),
        ] {
            assert_eq!(code(error), Some(HandleErrorCode::VerificationFailed));
        }
        assert_eq!(Error::NotLoggedIn.handle_error_code(), None);
    }
}
