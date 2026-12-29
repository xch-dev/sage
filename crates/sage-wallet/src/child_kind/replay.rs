//! The SDK child parsers use today's consensus rules. When resyncing, replay
//! each layer with the same flags as the confirmed outer spend. The caller
//! always checks the resulting child against the actual output coin.

use std::collections::HashMap;

use chia_wallet_sdk::{
    chia::puzzle_types::{LineageProof, Proof},
    clvm_traits::{clvm_list, clvm_quote},
    clvmr::ClvmFlags,
    driver::Clawback as ClawbackV1,
    prelude::*,
    types::{default_clvm_flags, run_puzzle_with_flags, tree_hash_ptr},
};
use tracing::warn;

type CatChildren = Result<Option<HashMap<Coin, Cat>>, DriverError>;

pub(super) struct ParentReplay {
    pub coin: Coin,
    pub puzzle: Puzzle,
    pub solution: NodePtr,
    pub output: NodePtr,
    flags: ClvmFlags,
    cats: Option<CatChildren>,
    clawbacks: Option<Vec<ClawbackV1>>,
}

impl ParentReplay {
    pub fn new(
        allocator: &mut Allocator,
        coin: Coin,
        puzzle: &Program,
        solution: &Program,
        flags: ClvmFlags,
    ) -> Result<(Self, Vec<Condition>), DriverError> {
        let ptr = puzzle.to_clvm(allocator)?;
        let puzzle = Puzzle::parse(allocator, ptr);
        let solution = solution.to_clvm(allocator)?;
        let output = run_puzzle_with_flags(
            allocator,
            ptr,
            solution,
            MAINNET_CONSTANTS.max_block_cost_clvm,
            flags,
        )?
        .1;
        let conditions = Vec::<Condition>::from_clvm(allocator, output)?;
        Ok((
            Self {
                coin,
                puzzle,
                solution,
                output,
                flags,
                cats: None,
                clawbacks: None,
            },
            conditions,
        ))
    }

    pub fn cats(&mut self, allocator: &mut Allocator) -> &CatChildren {
        self.cats.get_or_insert_with(|| {
            Ok(
                parse_cat_children(allocator, self.coin, self.puzzle, self.solution, self.flags)?
                    .map(|cats| cats.into_iter().map(|cat| (cat.coin, cat)).collect()),
            )
        })
    }

    pub fn clawbacks(&mut self, allocator: &mut Allocator) -> &[ClawbackV1] {
        // Legacy clawbacks use REMARK conditions. Let the SDK parse the
        // existing output without re-executing the original puzzle.
        self.clawbacks.get_or_insert_with(|| {
            let mut parsed = || -> Result<_, DriverError> {
                let quoted = clvm_quote!(self.output).to_clvm(allocator)?;
                let puzzle = Puzzle::parse(allocator, quoted);
                ClawbackV1::parse_children(allocator, puzzle, NodePtr::NIL)
            };
            parsed()
                .unwrap_or_else(|error| {
                    warn!("Failed to parse clawback v1 from parent: {error}");
                    None
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|clawback| i64::try_from(clawback.timelock).is_ok())
                .collect()
        })
    }

    pub fn nft(&self, allocator: &mut Allocator) -> Result<Option<Nft>, DriverError> {
        let (parent, puzzle, solution) = (self.coin, self.puzzle, self.solution);
        if self.flags == default_clvm_flags() {
            return Nft::parse_child(allocator, parent, puzzle, solution);
        }
        let Some((nft, p2, solution)) = Nft::parse(allocator, parent, puzzle, solution)? else {
            return Ok(None);
        };
        let output = self.run(allocator, p2.ptr(), solution)?;
        // The SDK handles both full and abbreviated ownership transfers.
        // Run any updater separately since it too needs the historical rules.
        let mut update = None;
        let mut conditions = Vec::new();
        for node in Vec::<NodePtr>::from_clvm(allocator, output)? {
            if let Condition::UpdateNftMetadata(condition) =
                Condition::<NodePtr>::from_clvm(allocator, node)?
            {
                update = Some(condition);
            } else {
                conditions.push(node);
            }
        }
        let quoted = clvm_quote!(conditions).to_clvm(allocator)?;
        let (mut info, create) = nft
            .info
            .child_from_p2_spend(allocator, Spend::new(quoted, NodePtr::NIL))?;
        if let Some(update) = update {
            let reveal = update.updater_puzzle_reveal;
            if tree_hash_ptr(allocator, reveal) != info.metadata_updater_puzzle_hash.into() {
                return Err(DriverError::MetadataUpdaterPuzzleHashMismatch);
            }
            let args = clvm_list!(
                info.metadata,
                info.metadata_updater_puzzle_hash,
                update.updater_solution
            )
            .to_clvm(allocator)?;
            let result = self.run(allocator, reveal, args)?;
            let change = NewMetadataOutput::<HashedPtr, NodePtr>::from_clvm(allocator, result)?
                .metadata_info;
            info.metadata = change.new_metadata;
            info.metadata_updater_puzzle_hash = change.new_updater_puzzle_hash;
        }
        Ok(Some(nft.child_with(info, create.amount)))
    }

    pub fn did(
        &self,
        allocator: &mut Allocator,
        coin: Coin,
        memos: Memos<NodePtr>,
    ) -> Result<Option<Did>, DriverError> {
        let (parent, puzzle, solution) = (self.coin, self.puzzle, self.solution);
        if self.flags == default_clvm_flags() {
            return Did::parse_child(allocator, parent, puzzle, solution, coin);
        }
        // The singleton preserves the odd child's memos, including on recovery.
        // Derive the candidate owner from them and keep the actual coin for
        // the caller's check against the hinted or clawback puzzle hash.
        let Some((info, _)) = DidInfo::parse(allocator, puzzle)? else {
            return Ok(None);
        };
        let Memos::Some(memos) = memos else {
            return Err(DriverError::MissingHint);
        };
        let (hint, _) = <(Bytes32, NodePtr)>::from_clvm(allocator, memos)?;
        Ok(Some(Did::new(
            coin,
            Proof::Lineage(LineageProof {
                parent_parent_coin_info: parent.parent_coin_info,
                parent_inner_puzzle_hash: info.inner_puzzle_hash().into(),
                parent_amount: parent.amount,
            }),
            DidInfo {
                p2_puzzle_hash: hint,
                ..info
            },
        )))
    }

    pub fn option(&self, allocator: &mut Allocator) -> Result<Option<OptionContract>, DriverError> {
        let (parent, puzzle, solution) = (self.coin, self.puzzle, self.solution);
        if self.flags == default_clvm_flags() {
            return OptionContract::parse_child(allocator, parent, puzzle, solution);
        }
        let Some((option, p2, solution)) =
            OptionContract::parse(allocator, parent, puzzle, solution)?
        else {
            return Ok(None);
        };
        let output = self.run(allocator, p2.ptr(), solution)?;
        Ok(Vec::<Condition>::from_clvm(allocator, output)?
            .into_iter()
            .filter_map(Condition::into_create_coin)
            .find(|create| create.amount % 2 == 1)
            .map(|create| option.child(create.puzzle_hash, create.amount)))
    }

    fn run(
        &self,
        allocator: &mut Allocator,
        puzzle: NodePtr,
        solution: NodePtr,
    ) -> Result<NodePtr, DriverError> {
        Ok(run_puzzle_with_flags(
            allocator,
            puzzle,
            solution,
            MAINNET_CONSTANTS.max_block_cost_clvm,
            self.flags,
        )?
        .1)
    }
}

/// The SDK's default CAT parser executes the p2 spend under current rules.
/// Historical CAT transfers need the same dialect for both puzzle layers.
fn parse_cat_children(
    allocator: &mut Allocator,
    parent: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
    flags: ClvmFlags,
) -> Result<Option<Vec<Cat>>, DriverError> {
    if flags == default_clvm_flags() {
        return Cat::parse_children(allocator, parent, puzzle, solution);
    }
    let Some(parsed) = Cat::parse(allocator, parent, puzzle, solution)? else {
        return Ok(None);
    };
    let output = run_puzzle_with_flags(
        allocator,
        parsed.p2_puzzle.ptr(),
        parsed.p2_solution,
        MAINNET_CONSTANTS.max_block_cost_clvm,
        flags,
    )?
    .1;
    Ok(Some(
        Vec::<Condition>::from_clvm(allocator, output)?
            .into_iter()
            .filter_map(Condition::into_create_coin)
            .map(|create| {
                parsed
                    .cat
                    .child_from_p2_create_coin(allocator, create, parsed.revoked)
            })
            .collect(),
    ))
}
