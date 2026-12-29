mod replay;

use chia_wallet_sdk::{
    chia::puzzle_types::{LineageProof, Proof},
    clvmr::ClvmFlags,
    driver::{
        Clawback as ClawbackV1, ClawbackV2, Layer, P2OneOfManyLayer, PartialOfferAsset,
        PartialOfferInfo,
    },
    prelude::*,
    puzzles::{AUGMENTED_CONDITION_HASH, SINGLETON_LAUNCHER_HASH},
    types::{
        default_clvm_flags,
        puzzles::{AugmentedConditionArgs, AugmentedConditionSolution},
        run_puzzle_with_flags,
    },
};
use replay::ParentReplay;
use sage_database::{
    NftUpdaterKindExt, ParsedNftMetadata, SerializePrimitive, SerializedDidInfo, SerializedNftInfo,
};
use tracing::{debug_span, warn};

use crate::{WalletError, coin_kind::is_did_recoverable, parse_published_partial_offer};

/// The terms that the spend which made a partial offer published. Anyone can write some that are
/// true for a coin, with an offer that nobody would want to have made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishedPartialOffer {
    pub info: PartialOfferInfo,
    /// The puzzle that decided what the spend does, which has to be the maker's own for the terms to
    /// mean anything.
    pub authorizing_puzzle_hash: Bytes32,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ChildKind {
    Unknown,
    Launcher,
    Clawback {
        info: ClawbackV2,
    },
    ClawbackV1 {
        info: ClawbackV1,
    },
    Cat {
        info: CatInfo,
        lineage_proof: LineageProof,
        clawback: Option<ClawbackV2>,
    },
    Did {
        info: SerializedDidInfo,
        lineage_proof: LineageProof,
        clawback: Option<ClawbackV2>,
    },
    Nft {
        info: SerializedNftInfo,
        lineage_proof: LineageProof,
        metadata: Option<ParsedNftMetadata>,
        clawback: Option<ClawbackV2>,
    },
    Option {
        info: OptionInfo,
        lineage_proof: LineageProof,
        clawback: Option<ClawbackV2>,
    },
    /// A CHIP-0052 partial offer coin. The first coin of an offer is recognized by its creation
    /// memos, which anyone can write, so it isn't proof of a partial offer until the terms are
    /// known and match the coin's puzzle hash.
    PartialOffer {
        /// The offered CAT and the coin's lineage proof, or [`None`] if XCH is offered.
        cat: Option<(CatInfo, LineageProof)>,
        /// The 1-of-2 puzzle hash that the coin claims to have.
        p2_puzzle_hash: Bytes32,
        maker_puzzle_hash: Bytes32,
        requested_asset: PartialOfferAsset,
        /// The terms, which are only known for a coin that was recreated by a fill.
        info: Option<PartialOfferInfo>,
        /// The terms that the transaction which made the offer published, if they produce the
        /// coin. Vaults do this, so that the funds can be taken back without a saved offer.
        published: Option<PublishedPartialOffer>,
    },
    /// A coin that claims to be reserved for an offer by a vault, which could be any vault. The
    /// memos that say so can be written by anyone, so they have to be checked with
    /// [`verify_vault_reserved`] first.
    VaultReserved {
        /// What the coin would be without the memos, which is [`Self::Unknown`] for XCH.
        asset: Box<ChildKind>,
        p2_puzzle_hash: Bytes32,
        /// The address of the vault that can take the coin back.
        address: Bytes32,
        /// What the coin can do without the vault.
        fixed_conditions: Program,
        /// The puzzle that decided to make the coin, if it's known. Anyone can make one that the
        /// vault can take back, but as long as it hasn't, the coin can also do whatever they decided.
        authorizing_puzzle_hash: Option<Bytes32>,
    },
}

impl ChildKind {
    pub fn from_parent(
        parent_coin: Coin,
        parent_puzzle: &Program,
        parent_solution: &Program,
        coin: Coin,
    ) -> Result<Self, WalletError> {
        Self::from_parent_with_flags(
            parent_coin,
            parent_puzzle,
            parent_solution,
            coin,
            default_clvm_flags(),
        )
    }

    pub(crate) fn from_parent_with_flags(
        parent_coin: Coin,
        parent_puzzle: &Program,
        parent_solution: &Program,
        coin: Coin,
        flags: ClvmFlags,
    ) -> Result<Self, WalletError> {
        let mut allocator = Allocator::new();

        let parent_puzzle_ptr = parent_puzzle.to_clvm(&mut allocator)?;
        let parent_puzzle = Puzzle::parse(&allocator, parent_puzzle_ptr);
        let parent_solution = parent_solution.to_clvm(&mut allocator)?;

        let output = run_puzzle_with_flags(
            &mut allocator,
            parent_puzzle.ptr(),
            parent_solution,
            MAINNET_CONSTANTS.max_block_cost_clvm,
            flags,
        )?
        .1;
        let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;

        let Some(create_coin) = conditions
            .into_iter()
            .filter_map(Condition::into_create_coin)
            .find(|create_coin| {
                let child_coin = Coin::new(
                    parent_coin.coin_id(),
                    create_coin.puzzle_hash,
                    create_coin.amount,
                );

                child_coin == coin
            })
        else {
            return Ok(Self::Unknown);
        };

        Self::from_parent_cached(
            &mut allocator,
            parent_coin,
            parent_puzzle,
            parent_solution,
            create_coin,
            &mut ParentReplay::new(output, flags),
        )
    }

    pub fn parse_children(
        parent_coin: Coin,
        parent_puzzle: &Program,
        parent_solution: &Program,
    ) -> Result<Vec<(Coin, Self)>, WalletError> {
        Self::parse_children_with_flags(
            parent_coin,
            parent_puzzle,
            parent_solution,
            default_clvm_flags(),
        )
    }

    pub(crate) fn parse_children_with_flags(
        parent_coin: Coin,
        parent_puzzle: &Program,
        parent_solution: &Program,
        flags: ClvmFlags,
    ) -> Result<Vec<(Coin, Self)>, WalletError> {
        let mut allocator = Allocator::new();

        let parent_puzzle_ptr = parent_puzzle.to_clvm(&mut allocator)?;
        let parent_puzzle = Puzzle::parse(&allocator, parent_puzzle_ptr);
        let parent_solution = parent_solution.to_clvm(&mut allocator)?;

        let output = run_puzzle_with_flags(
            &mut allocator,
            parent_puzzle.ptr(),
            parent_solution,
            MAINNET_CONSTANTS.max_block_cost_clvm,
            flags,
        )?
        .1;
        let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;

        let mut replay = ParentReplay::new(output, flags);

        Ok(conditions
            .into_iter()
            .filter_map(Condition::into_create_coin)
            .filter_map(|create_coin| {
                Self::from_parent_cached(
                    &mut allocator,
                    parent_coin,
                    parent_puzzle,
                    parent_solution,
                    create_coin,
                    &mut replay,
                )
                .ok()
                .map(|kind| {
                    (
                        Coin::new(
                            parent_coin.coin_id(),
                            create_coin.puzzle_hash,
                            create_coin.amount,
                        ),
                        kind,
                    )
                })
            })
            .collect())
    }

    fn from_parent_cached(
        allocator: &mut Allocator,
        parent_coin: Coin,
        parent_puzzle: Puzzle,
        parent_solution: NodePtr,
        create_coin: CreateCoin<NodePtr>,
        replay: &mut ParentReplay,
    ) -> Result<Self, WalletError> {
        let mut kind = Self::from_parent_puzzle(
            allocator,
            parent_coin,
            parent_puzzle,
            parent_solution,
            create_coin,
            replay,
        )?;

        if let Self::PartialOffer {
            p2_puzzle_hash,
            published,
            ..
        } = &mut kind
            && let Some(info) =
                find_published_partial_offer(allocator, replay.output, *p2_puzzle_hash)
            && let Some(authorizing_puzzle_hash) =
                authorizing_puzzle_hash(allocator, parent_coin, parent_puzzle, parent_solution)
        {
            *published = Some(PublishedPartialOffer {
                info,
                authorizing_puzzle_hash,
            });
        }

        if let Some(p2_puzzle_hash) = kind.offerable_p2_puzzle_hash(create_coin.puzzle_hash)
            && let Some((address, fixed_conditions)) =
                parse_vault_reserved_memos(allocator, &create_coin, p2_puzzle_hash)
        {
            return Ok(Self::VaultReserved {
                asset: Box::new(kind),
                p2_puzzle_hash,
                address,
                fixed_conditions,
                authorizing_puzzle_hash: authorizing_puzzle_hash(
                    allocator,
                    parent_coin,
                    parent_puzzle,
                    parent_solution,
                ),
            });
        }

        Ok(kind)
    }

    /// What the coin is, apart from what its memos say that it's for. Those can be written by
    /// anyone, so they can't be what decides whether a coin is what it should be.
    #[must_use]
    pub fn without_purpose(self) -> Self {
        match self {
            Self::VaultReserved { asset, .. } => *asset,
            Self::PartialOffer {
                cat: Some((info, lineage_proof)),
                ..
            } => Self::Cat {
                info,
                lineage_proof,
                clawback: None,
            },
            Self::PartialOffer { cat: None, .. } => Self::Unknown,
            _ => self,
        }
    }

    /// The p2 puzzle hash of a coin that could be offered, unless it was sent with a take-back.
    pub(crate) fn offerable_p2_puzzle_hash(&self, puzzle_hash: Bytes32) -> Option<Bytes32> {
        match self {
            Self::Unknown => Some(puzzle_hash),
            Self::Cat { info, clawback, .. } if clawback.is_none() => Some(info.p2_puzzle_hash),
            Self::Nft { info, clawback, .. } if clawback.is_none() => Some(info.p2_puzzle_hash),
            Self::Option { info, clawback, .. } if clawback.is_none() => Some(info.p2_puzzle_hash),
            _ => None,
        }
    }

    /// What the coin is, whether or not a vault has reserved it for an offer.
    pub fn asset(&self) -> &Self {
        match self {
            Self::VaultReserved { asset, .. } => asset,
            _ => self,
        }
    }

    fn from_parent_puzzle(
        allocator: &mut Allocator,
        parent_coin: Coin,
        parent_puzzle: Puzzle,
        parent_solution: NodePtr,
        create_coin: CreateCoin<NodePtr>,
        replay: &mut ParentReplay,
    ) -> Result<Self, WalletError> {
        let coin = Coin::new(
            parent_coin.coin_id(),
            create_coin.puzzle_hash,
            create_coin.amount,
        );

        let parse_span = debug_span!(
            "parse from parent",
            parent_coin = %parent_coin.coin_id(),
            coin = %coin.coin_id()
        );
        let _span = parse_span.enter();

        if coin.puzzle_hash == SINGLETON_LAUNCHER_HASH.into() {
            return Ok(Self::Launcher);
        }

        match replay.cats(allocator, parent_coin, parent_puzzle, parent_solution) {
            // If there was an error parsing the CAT, we can exit early.
            Err(error) => {
                warn!("Invalid CAT: {}", error);
                return Ok(Self::Unknown);
            }

            // If the coin is a CAT coin, return the relevant information.
            Ok(Some(cats)) => {
                let Some(cat) = cats.get(&coin) else {
                    warn!("CAT coin not found in children");
                    return Ok(Self::Unknown);
                };

                // We don't support parsing eve CATs during syncing.
                let Some(lineage_proof) = cat.lineage_proof else {
                    return Ok(Self::Unknown);
                };

                if let Some((maker_puzzle_hash, requested_asset)) =
                    parse_partial_offer_memos(allocator, &create_coin, cat.info.p2_puzzle_hash)
                {
                    return Ok(Self::PartialOffer {
                        p2_puzzle_hash: cat.info.p2_puzzle_hash,
                        cat: Some((cat.info, lineage_proof)),
                        maker_puzzle_hash,
                        requested_asset,
                        info: None,
                        published: None,
                    });
                }

                let clawback = parse_clawback_unchecked(allocator, &create_coin, true)
                    .filter(|clawback| clawback.tree_hash() == cat.info.p2_puzzle_hash.into());

                return Ok(Self::Cat {
                    info: cat.info,
                    lineage_proof,
                    clawback,
                });
            }

            // If the coin is not a CAT coin, continue parsing.
            Ok(None) => {}
        }

        if coin.amount % 2 == 1 {
            match replay.nft(allocator, parent_coin, parent_puzzle, parent_solution) {
                // If there was an error parsing the NFT, we can exit early.
                Err(error) => {
                    warn!("Invalid NFT: {}", error);
                    return Ok(Self::Unknown);
                }

                // If the coin is a NFT coin, return the relevant information.
                Ok(Some(nft)) => {
                    if nft.coin != coin {
                        warn!(
                            "NFT coin {:?} does not match expected coin {:?}",
                            nft.coin, coin
                        );
                        return Ok(Self::Unknown);
                    }

                    // We don't support parsing eve NFTs during syncing.
                    let Proof::Lineage(lineage_proof) = nft.proof else {
                        return Ok(Self::Unknown);
                    };

                    let metadata = ParsedNftMetadata::parse(
                        allocator,
                        nft.info.metadata.ptr(),
                        nft.info.metadata_updater_kind(),
                    );

                    let clawback = parse_clawback_unchecked(allocator, &create_coin, true)
                        .filter(|clawback| clawback.tree_hash() == nft.info.p2_puzzle_hash.into());

                    return Ok(Self::Nft {
                        lineage_proof,
                        info: nft.serialize(allocator)?.info,
                        metadata,
                        clawback,
                    });
                }

                // If the coin is not a NFT coin, continue parsing.
                Ok(None) => {}
            }

            match replay.did(
                allocator,
                parent_coin,
                parent_puzzle,
                parent_solution,
                coin,
                create_coin.memos,
            ) {
                // If there was an error parsing the DID, we can exit early.
                Err(error) => {
                    warn!("Invalid DID: {}", error);
                    return Ok(Self::Unknown);
                }

                // If the coin is a DID coin, return the relevant information.
                Ok(Some(did)) => {
                    // We don't support parsing eve DIDs during syncing.
                    let Proof::Lineage(lineage_proof) = did.proof else {
                        return Ok(Self::Unknown);
                    };

                    let clawback = parse_clawback_unchecked(allocator, &create_coin, true);

                    // The clawback memos are only trusted if the DID's puzzle actually
                    // commits to the clawback as its owner.
                    let (did, clawback) = if let Some(clawback) = clawback {
                        let p2_puzzle_hash = clawback.tree_hash().into();

                        let clawback_did = Did::new(
                            did.coin,
                            did.proof,
                            DidInfo::new(
                                did.info.launcher_id,
                                did.info.recovery_list_hash,
                                did.info.num_verifications_required,
                                did.info.metadata,
                                p2_puzzle_hash,
                            ),
                        );

                        if clawback_did.info.puzzle_hash() == coin.puzzle_hash.into() {
                            (clawback_did, Some(clawback))
                        } else {
                            (did, None)
                        }
                    } else {
                        (did, None)
                    };

                    // The p2 puzzle hash comes from the hint, which anyone can choose, so it
                    // must produce the coin that was actually created.
                    if did.info.puzzle_hash() != coin.puzzle_hash.into() {
                        warn!(
                            "DID coin {:?} does not match the puzzle hash implied by its hint",
                            coin.coin_id()
                        );
                        return Ok(Self::Unknown);
                    }

                    return Ok(Self::Did {
                        lineage_proof,
                        info: did.serialize(allocator)?.info,
                        clawback,
                    });
                }

                // If the coin is not a DID coin, continue parsing.
                Ok(None) => {}
            }

            match replay.option(allocator, parent_coin, parent_puzzle, parent_solution) {
                // If there was an error parsing the option contract, we can exit early.
                Err(error) => {
                    warn!("Invalid option contract: {}", error);
                    return Ok(Self::Unknown);
                }

                // If the coin is an option contract, return the relevant information.
                Ok(Some(option)) => {
                    if option.coin != coin {
                        warn!(
                            "Option contract coin {:?} does not match expected coin {:?}",
                            option.coin, coin
                        );
                        return Ok(Self::Unknown);
                    }

                    // We don't support parsing eve option contracts during syncing.
                    let Proof::Lineage(lineage_proof) = option.proof else {
                        return Ok(Self::Unknown);
                    };

                    let clawback = parse_clawback_unchecked(allocator, &create_coin, true).filter(
                        |clawback| clawback.tree_hash() == option.info.p2_puzzle_hash.into(),
                    );

                    return Ok(Self::Option {
                        lineage_proof,
                        info: option.info,
                        clawback,
                    });
                }

                // If the coin is not an option contract, continue parsing.
                Ok(None) => {}
            }
        }

        if let Some(clawback) = parse_clawback_unchecked(allocator, &create_coin, false)
            .filter(|clawback| clawback.tree_hash() == coin.puzzle_hash.into())
        {
            return Ok(Self::Clawback { info: clawback });
        }

        if let Some((maker_puzzle_hash, requested_asset)) =
            parse_partial_offer_memos(allocator, &create_coin, coin.puzzle_hash)
        {
            return Ok(Self::PartialOffer {
                cat: None,
                p2_puzzle_hash: coin.puzzle_hash,
                maker_puzzle_hash,
                requested_asset,
                info: None,
                published: None,
            });
        }

        if let Some(&info) = replay
            .clawbacks(allocator)
            .iter()
            .find(|clawback| clawback.tree_hash() == coin.puzzle_hash.into())
        {
            return Ok(Self::ClawbackV1 { info });
        }

        Ok(Self::Unknown)
    }

    /// What the CAT is, if the coin is one.
    pub fn cat_info(&self) -> Option<&CatInfo> {
        match self {
            Self::Cat { info, .. }
            | Self::PartialOffer {
                cat: Some((info, _)),
                ..
            } => Some(info),
            Self::VaultReserved { asset, .. } => asset.cat_info(),
            _ => None,
        }
    }

    pub fn custody_p2_puzzle_hashes(&self) -> Vec<Bytes32> {
        match self {
            // TODO: Should we add the puzzle hash of the coin as a candidate?
            Self::Launcher | Self::Unknown => vec![],
            Self::Clawback { info } => vec![info.sender_puzzle_hash, info.receiver_puzzle_hash],
            Self::ClawbackV1 { info } => vec![info.sender_puzzle_hash, info.receiver_puzzle_hash],
            Self::PartialOffer {
                maker_puzzle_hash, ..
            } => vec![*maker_puzzle_hash],
            // It may be an ordinary coin of this wallet whose memos say something else.
            Self::VaultReserved { asset, address, .. } => {
                let mut p2_puzzle_hashes = asset.custody_p2_puzzle_hashes();
                p2_puzzle_hashes.push(*address);
                p2_puzzle_hashes
            }
            Self::Cat {
                info: CatInfo { p2_puzzle_hash, .. },
                clawback,
                ..
            }
            | Self::Did {
                info: SerializedDidInfo { p2_puzzle_hash, .. },
                clawback,
                ..
            }
            | Self::Nft {
                info: SerializedNftInfo { p2_puzzle_hash, .. },
                clawback,
                ..
            }
            | Self::Option {
                info: OptionInfo { p2_puzzle_hash, .. },
                clawback,
                ..
            } => clawback.map_or(vec![*p2_puzzle_hash], |clawback| {
                vec![clawback.sender_puzzle_hash, clawback.receiver_puzzle_hash]
            }),
        }
    }

    /// The p2 puzzle hash of the coin itself, without the layers of the asset around it. It's
    /// [`None`] if there aren't any, since it's just the coin's puzzle hash.
    pub fn p2_puzzle_hash(&self) -> Option<Bytes32> {
        match self {
            Self::Launcher | Self::Unknown | Self::Clawback { .. } | Self::ClawbackV1 { .. } => {
                None
            }
            Self::PartialOffer { p2_puzzle_hash, .. }
            | Self::VaultReserved { p2_puzzle_hash, .. } => Some(*p2_puzzle_hash),
            Self::Cat { info, .. } => Some(info.p2_puzzle_hash),
            Self::Did { info, .. } => Some(info.p2_puzzle_hash),
            Self::Nft { info, .. } => Some(info.p2_puzzle_hash),
            Self::Option { info, .. } => Some(info.p2_puzzle_hash),
        }
    }

    /// Who can still take the coin back and who it's meant for, if it's a clawback.
    pub fn clawback_puzzle_hashes(&self) -> Option<(Bytes32, Bytes32)> {
        match self {
            Self::Launcher | Self::Unknown | Self::PartialOffer { .. } => None,
            Self::VaultReserved { asset, .. } => asset.clawback_puzzle_hashes(),
            Self::Clawback { info } => Some((info.sender_puzzle_hash, info.receiver_puzzle_hash)),
            Self::ClawbackV1 { info } => Some((info.sender_puzzle_hash, info.receiver_puzzle_hash)),
            Self::Cat { clawback, .. }
            | Self::Did { clawback, .. }
            | Self::Nft { clawback, .. }
            | Self::Option { clawback, .. } => {
                clawback.map(|info| (info.sender_puzzle_hash, info.receiver_puzzle_hash))
            }
        }
    }

    /// Whether it's a DID that others are able to recover.
    pub fn is_recoverable(&self) -> bool {
        matches!(self.asset(), Self::Did { info, .. } if is_did_recoverable(info))
    }

    pub fn receiver_custody_p2_puzzle_hash(&self) -> Option<Bytes32> {
        match self {
            Self::Launcher | Self::Unknown => None,
            Self::Clawback { info } => Some(info.receiver_puzzle_hash),
            Self::ClawbackV1 { info } => Some(info.receiver_puzzle_hash),
            // The funds are locked in the offer coin rather than received by the maker, who can
            // only get them back by clawing the coin back.
            Self::PartialOffer { p2_puzzle_hash, .. }
            | Self::VaultReserved { p2_puzzle_hash, .. } => Some(*p2_puzzle_hash),
            Self::Cat { info, clawback, .. } => clawback
                .map_or(Some(info.p2_puzzle_hash), |clawback| {
                    Some(clawback.receiver_puzzle_hash)
                }),
            Self::Did { info, clawback, .. } => clawback
                .map_or(Some(info.p2_puzzle_hash), |clawback| {
                    Some(clawback.receiver_puzzle_hash)
                }),
            Self::Nft { info, clawback, .. } => clawback
                .map_or(Some(info.p2_puzzle_hash), |clawback| {
                    Some(clawback.receiver_puzzle_hash)
                }),
            Self::Option { info, clawback, .. } => clawback
                .map_or(Some(info.p2_puzzle_hash), |clawback| {
                    Some(clawback.receiver_puzzle_hash)
                }),
        }
    }

    pub fn subscribe(&self) -> bool {
        matches!(
            self,
            Self::Clawback { .. }
                | Self::ClawbackV1 { .. }
                | Self::Cat { .. }
                | Self::Did { .. }
                | Self::Nft { .. }
                | Self::Option { .. }
                | Self::PartialOffer { .. }
                | Self::VaultReserved { .. }
        )
    }
}

/// Parses the memos that hint the first coin of a partial offer to its maker. A coin which is
/// sent directly to the hinted puzzle hash is an ordinary payment, whatever its memos are.
fn parse_partial_offer_memos(
    allocator: &Allocator,
    create_coin: &CreateCoin<NodePtr>,
    p2_puzzle_hash: Bytes32,
) -> Option<(Bytes32, PartialOfferAsset)> {
    PartialOfferInfo::parse_creation_memos(allocator, create_coin.memos)
        .filter(|(maker_puzzle_hash, _)| *maker_puzzle_hash != p2_puzzle_hash)
}

/// The p2 puzzle of a spend and its solution, without the layers of the asset around it. It's
/// [`None`] if a DID was recovered, which doesn't use it.
pub(crate) fn p2_spend(
    allocator: &Allocator,
    coin: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
) -> Result<Option<(Puzzle, NodePtr)>, WalletError> {
    if let Some(cat) = Cat::parse(allocator, coin, puzzle, solution)? {
        return Ok(Some((cat.p2_puzzle, cat.p2_solution)));
    }

    if let Some((_, puzzle, solution)) = Nft::parse(allocator, coin, puzzle, solution)? {
        return Ok(Some((puzzle, solution)));
    }

    if let Some((_, spend)) = Did::parse(allocator, coin, puzzle, solution)? {
        return Ok(spend);
    }

    if let Some((_, puzzle, solution)) = OptionContract::parse(allocator, coin, puzzle, solution)? {
        return Ok(Some((puzzle, solution)));
    }

    Ok(Some((puzzle, solution)))
}

/// The puzzle that decided what a spend does, which is what somebody had to sign for or
/// approve. It's the p2 puzzle, or one inside of it if the coin could be spent in more than one way,
/// such as one that was sent with a take-back. The p2 puzzle wouldn't say which way it was.
///
/// Anyone can make a spend that looks like one of these but isn't. That only means that it isn't
/// known what decided it, rather than that the coins which come from it can't be synced.
pub(crate) fn authorizing_spend(
    allocator: &Allocator,
    coin: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
) -> Option<(Puzzle, NodePtr)> {
    let (puzzle, solution) = p2_spend(allocator, coin, puzzle, solution).ok()??;

    if P2OneOfManyLayer::parse_puzzle(allocator, puzzle)
        .ok()?
        .is_none()
    {
        return Some((puzzle, solution));
    }

    let path = P2OneOfManyLayer::parse_solution(allocator, solution).ok()?;
    let solution = path.solution;
    let path = Puzzle::parse(allocator, path.puzzle)
        .as_curried()
        .filter(|path| path.mod_hash == AUGMENTED_CONDITION_HASH.into())?;

    // Anything other than a deadline would be something that the puzzle inside didn't decide.
    let args = AugmentedConditionArgs::<NodePtr, Puzzle>::from_clvm(allocator, path.args).ok()?;
    let is_deadline = matches!(
        args.condition,
        Condition::AssertSecondsAbsolute(_) | Condition::AssertBeforeSecondsAbsolute(_)
    );

    let solution = AugmentedConditionSolution::<NodePtr>::from_clvm(allocator, solution).ok()?;

    is_deadline.then_some((args.inner_puzzle, solution.inner_solution))
}

fn authorizing_puzzle_hash(
    allocator: &Allocator,
    coin: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
) -> Option<Bytes32> {
    let (puzzle, _) = authorizing_spend(allocator, coin, puzzle, solution)?;
    Some(puzzle.curried_puzzle_hash().into())
}

/// Finds the terms of a partial offer in the conditions of the spend that made it.
fn find_published_partial_offer(
    allocator: &Allocator,
    output: NodePtr,
    p2_puzzle_hash: Bytes32,
) -> Option<PartialOfferInfo> {
    Vec::<Condition>::from_clvm(allocator, output)
        .ok()?
        .into_iter()
        .filter_map(Condition::into_remark)
        .filter_map(|remark| parse_published_partial_offer(allocator, remark.rest))
        .find(|info| info.p2_puzzle_hash() == p2_puzzle_hash)
}

/// Reads the memos of a coin that a vault reserved for an offer, which are the vault's address and
/// what the coin can do without the vault. A coin that was sent to the address itself isn't one.
fn parse_vault_reserved_memos(
    allocator: &Allocator,
    create_coin: &CreateCoin<NodePtr>,
    p2_puzzle_hash: Bytes32,
) -> Option<(Bytes32, Program)> {
    let Memos::Some(memos) = create_coin.memos else {
        return None;
    };

    let (address, (conditions, _)) =
        <(Bytes32, (NodePtr, NodePtr))>::from_clvm(allocator, memos).ok()?;

    let parsed = Vec::<Condition>::from_clvm(allocator, conditions).ok()?;

    if address == p2_puzzle_hash
        || parsed.is_empty()
        || parsed
            .iter()
            .any(|condition| matches!(condition, Condition::Other(..)))
    {
        return None;
    }

    Some((address, Program::from_clvm(allocator, conditions).ok()?))
}

fn parse_clawback_unchecked(
    allocator: &Allocator,
    create_coin: &CreateCoin<NodePtr>,
    hinted: bool,
) -> Option<ClawbackV2> {
    let Memos::Some(memos) = create_coin.memos else {
        return None;
    };

    let (hint, (clawback_memo, _)) =
        <(Bytes32, (NodePtr, NodePtr))>::from_clvm(allocator, memos).ok()?;

    clawback_from_memo_unchecked(allocator, clawback_memo, hint, create_coin.amount, hinted)
}

pub fn clawback_from_memo_unchecked(
    allocator: &Allocator,
    memo: NodePtr,
    receiver_puzzle_hash: Bytes32,
    amount: u64,
    hinted: bool,
) -> Option<ClawbackV2> {
    let (sender_puzzle_hash, (seconds, ())) =
        <(Bytes32, (u64, ()))>::from_clvm(allocator, memo).ok()?;

    // The database stores seconds as an i64, and Sage never creates clawbacks this far out.
    i64::try_from(seconds).ok()?;

    let clawback = ClawbackV2 {
        sender_puzzle_hash,
        receiver_puzzle_hash,
        seconds,
        amount,
        hinted,
    };

    Some(clawback)
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::test::Simulator;

    use super::*;

    #[test]
    fn historical_cat_recovers_the_hinted_coin_under_its_original_rules() -> anyhow::Result<()> {
        use chia_wallet_sdk::{
            clvm_traits::{clvm_list, clvm_quote},
            driver::SingleCatSpend,
            types::consensus_flags,
        };
        let mut ctx = SpendContext::new();
        let receiver = Bytes32::new([7; 32]);
        let conditions = Conditions::new().create_coin(receiver, 30, ctx.hint(receiver)?);
        // This inner puzzle uses modpow, disabled by soft fork 8.
        let puzzle = ctx.alloc(&clvm_list!(
            3,
            clvm_list!(60, clvm_quote!(2), clvm_quote!(3), clvm_quote!(5)),
            clvm_quote!(conditions),
            ()
        ))?;
        let info = CatInfo::new(Bytes32::new([2; 32]), None, ctx.tree_hash(puzzle).into());
        let grandparent = Cat::new(
            Coin::new(Bytes32::new([3; 32]), info.puzzle_hash().into(), 30),
            None,
            info,
        );
        let parent = grandparent.child(info.p2_puzzle_hash, 30);
        let child = parent.child(receiver, 30);
        parent.spend(
            &mut ctx,
            SingleCatSpend::eve(
                parent.coin,
                info.inner_puzzle_hash().into(),
                Spend::new(puzzle, NodePtr::NIL),
            ),
        )?;
        let spend = ctx.take().remove(0);
        let args = (&spend.puzzle_reveal, &spend.solution);
        assert!(ChildKind::from_parent(parent.coin, args.0, args.1, child.coin).is_err());
        for network in [&*MAINNET_CONSTANTS, &*TESTNET11_CONSTANTS] {
            let historical =
                consensus_flags(network, Some(network.soft_fork8_height - 1)).to_clvm_flags();
            let kind = ChildKind::from_parent_with_flags(
                parent.coin,
                args.0,
                args.1,
                child.coin,
                historical,
            )?;
            let ChildKind::Cat {
                info,
                lineage_proof,
                ..
            } = kind
            else {
                panic!("expected the hinted CAT")
            };
            assert_eq!(info, child.info);
            assert_eq!(Some(lineage_proof), child.lineage_proof);
            let children =
                ChildKind::parse_children_with_flags(parent.coin, args.0, args.1, historical)?;
            assert_eq!(children.len(), 1);
            assert_eq!(children[0].0, child.coin);
            assert_eq!(children[0].1.cat_info(), Some(&child.info));
            let current = consensus_flags(network, Some(network.soft_fork8_height)).to_clvm_flags();
            assert!(
                ChildKind::parse_children_with_flags(parent.coin, args.0, args.1, current).is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn historical_nft_recovers_the_hinted_coin_under_its_original_rules() -> anyhow::Result<()> {
        use chia_wallet_sdk::{
            chia::puzzle_types::{
                nft::{NftOwnershipLayerSolution, NftStateLayerSolution},
                singleton::SingletonSolution,
            },
            clvm_traits::{clvm_list, clvm_quote},
            types::consensus_flags,
        };

        let mut ctx = SpendContext::new();
        let receiver = Bytes32::new([7; 32]);
        // Both the p2 puzzle and the updater use an operator that was valid
        // when this transfer was confirmed.
        let new_metadata = ctx.alloc_hashed(&clvm_list!(1, 2))?;
        let new_updater_puzzle_hash = Bytes32::new([9; 32]);
        let update = NewMetadataOutput {
            metadata_info: NewMetadataInfo {
                new_metadata,
                new_updater_puzzle_hash,
            },
            conditions: NodePtr::NIL,
        };
        let updater = ctx.alloc(&clvm_list!(
            3,
            clvm_list!(60, clvm_quote!(2), clvm_quote!(3), clvm_quote!(5)),
            clvm_quote!(update),
            ()
        ))?;
        let conditions = Conditions::new()
            .create_coin(receiver, 1, ctx.hint(receiver)?)
            .update_nft_metadata(updater, NodePtr::NIL);
        let puzzle = ctx.alloc(&clvm_list!(
            3,
            clvm_list!(60, clvm_quote!(2), clvm_quote!(3), clvm_quote!(5)),
            clvm_quote!(conditions),
            ()
        ))?;
        let mut mint = NftMint::new(HashedPtr::NIL, ctx.tree_hash(puzzle).into(), 0, None);
        mint.metadata_updater_puzzle_hash = ctx.tree_hash(updater).into();
        let (_, nft) = Launcher::new(Bytes32::new([4; 32]), 1).mint_nft(&mut ctx, &mint)?;
        ctx.take();
        // Construct the spend without asking today's SDK to infer its child.
        let spend = nft.info.into_layers(puzzle).construct_spend(
            &mut ctx,
            SingletonSolution {
                lineage_proof: nft.proof,
                amount: nft.coin.amount,
                inner_solution: NftStateLayerSolution {
                    inner_solution: NftOwnershipLayerSolution {
                        inner_solution: NodePtr::NIL,
                    },
                },
            },
        )?;
        ctx.spend(nft.coin, spend)?;
        let spend = ctx.take().remove(0);
        let child = nft.child_with(
            NftInfo {
                p2_puzzle_hash: receiver,
                metadata: new_metadata,
                metadata_updater_puzzle_hash: new_updater_puzzle_hash,
                ..nft.info
            },
            1,
        );
        let flags = consensus_flags(
            &MAINNET_CONSTANTS,
            Some(MAINNET_CONSTANTS.soft_fork8_height - 1),
        )
        .to_clvm_flags();
        let kind = ChildKind::from_parent_with_flags(
            nft.coin,
            &spend.puzzle_reveal,
            &spend.solution,
            child.coin,
            flags,
        )?;
        let ChildKind::Nft {
            info,
            lineage_proof,
            ..
        } = kind
        else {
            panic!("expected the hinted NFT")
        };
        assert_eq!(info.p2_puzzle_hash, receiver);
        assert_eq!(info.launcher_id, nft.info.launcher_id);
        assert_eq!(info.metadata_updater_puzzle_hash, new_updater_puzzle_hash);
        assert_eq!(lineage_proof, nft.child_lineage_proof());
        Ok(())
    }

    /// Sends a DID to the given p2 puzzle hash, with memos that hint the given puzzle hash
    /// and always claim a clawback, whether or not the DID is actually sent to one.
    fn transfer_did(p2_puzzle_hash: Bytes32, hint: Bytes32) -> anyhow::Result<ChildKind> {
        let mut sim = Simulator::new();
        let alice = sim.bls(1);
        let mut ctx = SpendContext::new();

        let (conditions, did) = Launcher::new(alice.coin.coin_id(), 1)
            .create_simple_did(&mut ctx, &StandardLayer::new(alice.pk))?;
        StandardLayer::new(alice.pk).spend(&mut ctx, alice.coin, conditions)?;
        ctx.take();

        let new_info = DidInfo {
            p2_puzzle_hash,
            ..did.info
        };

        let memos = ctx.memos(&(hint, ((Bytes32::new([7; 32]), (100_u64, ())), ())))?;
        did.spend_with(
            &mut ctx,
            &StandardLayer::new(alice.pk),
            Conditions::new().create_coin(new_info.inner_puzzle_hash().into(), 1, memos),
        )?;
        let child = did.child(p2_puzzle_hash, did.info.metadata, 1);

        let spend = ctx.take().remove(0);

        Ok(ChildKind::from_parent(
            spend.coin,
            &spend.puzzle_reveal,
            &spend.solution,
            child.coin,
        )?)
    }

    #[test]
    fn test_did_clawback_memos_must_match_puzzle() -> anyhow::Result<()> {
        let receiver = Bytes32::new([8; 32]);

        let ChildKind::Did { info, clawback, .. } = transfer_did(receiver, receiver)? else {
            panic!("expected a DID");
        };
        assert_eq!(info.p2_puzzle_hash, receiver);
        assert_eq!(clawback, None);

        let real = ClawbackV2::new(Bytes32::new([7; 32]), receiver, 100, 1, true);
        let ChildKind::Did { info, clawback, .. } =
            transfer_did(real.tree_hash().into(), receiver)?
        else {
            panic!("expected a DID");
        };
        assert_eq!(info.p2_puzzle_hash, real.tree_hash().into());
        assert_eq!(clawback, Some(real));

        Ok(())
    }

    #[test]
    fn test_did_hint_must_match_puzzle() -> anyhow::Result<()> {
        let kind = transfer_did(Bytes32::new([8; 32]), Bytes32::new([9; 32]))?;
        assert!(matches!(kind, ChildKind::Unknown));
        Ok(())
    }
}
