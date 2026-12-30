use chia_wallet_sdk::{prelude::*, puzzles::SINGLETON_LAUNCHER_HASH};
use sage_database::{
    NftUpdaterKindExt, ParsedNftMetadata, SerializePrimitive, SerializedDidInfo, SerializedNftInfo,
};
use tracing::{debug_span, warn};

use crate::WalletError;

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum CoinKind {
    Unknown,
    Launcher,
    Cat {
        info: CatInfo,
    },
    Did {
        info: SerializedDidInfo,
    },
    Nft {
        info: SerializedNftInfo,
        metadata: Option<ParsedNftMetadata>,
    },
    Option {
        info: OptionInfo,
    },
}

/// Whether others are able to recover a DID, which makes it theirs. Some wallets always have a
/// recovery list, but nobody can use an empty one.
pub(crate) fn is_did_recoverable(info: &SerializedDidInfo) -> bool {
    info.num_verifications_required > 0
        && info
            .recovery_list_hash
            .is_some_and(|hash| hash != ().tree_hash().into())
}

impl CoinKind {
    /// Whether somebody else can spend the coin as well, no matter what its p2 puzzle is. The issuer
    /// of a revocable token can, and so can those who are able to recover a DID.
    pub fn has_other_owner(&self) -> bool {
        match self {
            Self::Cat { info } => info.hidden_puzzle_hash.is_some(),
            Self::Did { info } => is_did_recoverable(info),
            Self::Unknown | Self::Launcher | Self::Nft { .. } | Self::Option { .. } => false,
        }
    }

    pub fn from_puzzle(puzzle: &Program) -> Result<Self, WalletError> {
        let mut allocator = Allocator::new();

        let puzzle_ptr = puzzle.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle_ptr);

        Self::from_puzzle_cached(&allocator, puzzle)
    }

    pub fn from_puzzle_cached(allocator: &Allocator, puzzle: Puzzle) -> Result<Self, WalletError> {
        let parse_span = debug_span!("parse puzzle");
        let _span = parse_span.enter();

        if puzzle.curried_puzzle_hash() == SINGLETON_LAUNCHER_HASH.into() {
            return Ok(Self::Launcher);
        }

        match CatInfo::parse(allocator, puzzle) {
            // If there was an error parsing the CAT, we can exit early.
            Err(error) => {
                warn!("Invalid CAT: {}", error);
                return Ok(Self::Unknown);
            }

            // If the coin is a CAT coin, return the relevant information.
            Ok(Some((cat, _inner_puzzle))) => {
                return Ok(Self::Cat { info: cat });
            }

            // If the coin is not a CAT coin, continue parsing.
            Ok(None) => {}
        }

        match NftInfo::parse(allocator, puzzle) {
            // If there was an error parsing the NFT, we can exit early.
            Err(error) => {
                warn!("Invalid NFT: {}", error);
                return Ok(Self::Unknown);
            }

            // If the coin is a NFT coin, return the relevant information.
            Ok(Some((nft, _inner_puzzle))) => {
                let metadata = ParsedNftMetadata::parse(
                    allocator,
                    nft.metadata.ptr(),
                    nft.metadata_updater_kind(),
                );

                return Ok(Self::Nft {
                    info: nft.serialize(allocator)?,
                    metadata,
                });
            }

            // If the coin is not a NFT coin, continue parsing.
            Ok(None) => {}
        }

        match DidInfo::parse(allocator, puzzle) {
            // If there was an error parsing the DID, we can exit early.
            Err(error) => {
                warn!("Invalid DID: {}", error);
                return Ok(Self::Unknown);
            }

            // If the coin is a DID coin, return the relevant information.
            Ok(Some((did, _inner_puzzle))) => {
                return Ok(Self::Did {
                    info: did.serialize(allocator)?,
                });
            }

            // If the coin is not a DID coin, continue parsing.
            Ok(None) => {}
        }

        match OptionInfo::parse(allocator, puzzle) {
            // If there was an error parsing the option contract, we can exit early.
            Err(error) => {
                warn!("Invalid option contract: {}", error);
                return Ok(Self::Unknown);
            }

            // If the coin is an option contract coin, return the relevant information.
            Ok(Some((option, _inner_puzzle))) => {
                return Ok(Self::Option { info: option });
            }

            // If the coin is not an option contract coin, continue parsing.
            Ok(None) => {}
        }

        Ok(Self::Unknown)
    }
}
