//! Reading what a spend did to a vault, by running it.

use chia_wallet_sdk::{
    chia::puzzle_types::{Memos, singleton::SingletonArgs},
    clvm_traits::{FromClvm, ToClvm},
    clvm_utils::tree_hash,
    clvmr::{Allocator, NodePtr},
    driver::{Layer, Puzzle, SingletonLayer, mips_puzzle_hash},
    prelude::*,
    puzzles::SINGLETON_LAUNCHER_HASH,
    types::{
        Mod,
        puzzles::{
            AddDelegatedPuzzleWrapper, AddDelegatedPuzzleWrapperSolution,
            DelegatedPuzzleFeederSolution, Force1of2RestrictedVariable,
            Force1of2RestrictedVariableSolution, INDEX_WRAPPER_HASH,
        },
        run_puzzle,
    },
};
use sage_database::{VaultConfig, VaultLayout, VaultRecoveryOrigin, VaultRecoveryRow};

use crate::{
    VaultHashes, WalletError, claimed_inner_puzzle_hash, read_vault_memos, vault_hashes,
    vault_layout_hashes, wait_restriction,
};

/// A spend of a vault coin, or of the launcher that creates the vault.
#[derive(Debug, Clone)]
pub struct VaultCoinSpend {
    /// Whether this has the outer puzzle that every vault has. Other singletons, such as NFTs, have
    /// launchers too. A launcher doesn't always say what it creates, so it counts as a vault.
    pub is_vault: bool,
    /// The inner puzzle hash of the coin that was spent, or `None` if it's the launcher.
    pub inner_puzzle_hash: Option<Bytes32>,
    /// The vault's next coin, or `None` if the spend ended the vault.
    pub child: Option<VaultChild>,
}

/// A vault coin, as told by the spend that created it.
#[derive(Debug, Clone)]
pub struct VaultChild {
    pub coin: Coin,
    /// A launcher only gives the hash of the whole puzzle, so this may only become known once the
    /// coin is spent.
    pub inner_puzzle_hash: Option<Bytes32>,
    /// The layout in the coin's memo, if the coin has one that matches its puzzle.
    pub layout: Option<VaultLayout>,
    /// The hash of the finish side without its wait, if the spend started a recovery.
    pub finish_member_hash: Option<Bytes32>,
}

impl VaultChild {
    /// The recovery that the vault is in, if it can be told from the coin's memo, or from the
    /// layout that the vault had before.
    pub fn recovery(&self, previous: Option<&VaultLayout>) -> Option<VaultRecoveryRow> {
        let inner_puzzle_hash = self.inner_puzzle_hash?;

        let hashes = match (&self.layout, previous) {
            (Some(layout @ VaultLayout::Recovering(_)), _) => vault_layout_hashes(layout).ok()?,
            (None, Some(VaultLayout::Active(config))) => {
                started_recovery_hashes(config, self.finish_member_hash?)?
            }
            _ => return None,
        };

        (hashes.inner_puzzle_hash == inner_puzzle_hash.into()).then(|| VaultRecoveryRow {
            inner_puzzle_hash,
            custody_side_hash: hashes.custody_side_hash.into(),
            finish_hash: hashes.recovery_hash.into(),
            origin: VaultRecoveryOrigin::Unknown,
        })
    }
}

/// The hashes that a vault has once a recovery is started with this finish.
fn started_recovery_hashes(
    config: &VaultConfig,
    finish_member_hash: Bytes32,
) -> Option<VaultHashes> {
    let custody_side_hash = vault_hashes(config).ok()?.custody_side_hash;

    Some(VaultHashes::new(
        custody_side_hash,
        mips_puzzle_hash(
            0,
            vec![wait_restriction(config.wait)],
            finish_member_hash.into(),
            false,
        ),
    ))
}

/// Runs a spend of the vault to find out what it did. The peer that sent it is only trusted to have
/// picked the right solution, which the caller has to check by looking up the child.
pub fn parse_vault_coin_spend(
    launcher_id: Bytes32,
    spend: &CoinSpend,
) -> Result<VaultCoinSpend, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let solution = spend.solution.to_clvm(&mut allocator)?;

    if tree_hash(&allocator, puzzle) != spend.coin.puzzle_hash.into() {
        return Err(WalletError::PeerMisbehaved);
    }

    if spend.coin.coin_id() == launcher_id {
        return parse_launcher_spend(&mut allocator, launcher_id, spend.coin, solution);
    }

    let puzzle = Puzzle::parse(&allocator, puzzle);
    let Some(singleton) = SingletonLayer::<Puzzle>::parse_puzzle(&allocator, puzzle)? else {
        return Err(WalletError::InvalidVault(launcher_id));
    };

    if singleton.launcher_id != launcher_id {
        return Err(WalletError::InvalidVault(launcher_id));
    }

    let inner_solution =
        SingletonLayer::<Puzzle>::parse_solution(&allocator, solution)?.inner_solution;
    let output = run_puzzle(&mut allocator, singleton.inner_puzzle.ptr(), inner_solution)?;
    let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;

    let mut child = None;
    let mut is_melted = false;

    for condition in conditions {
        match condition {
            Condition::CreateCoin(condition) if condition.amount % 2 == 1 => {
                child = Some(condition);
            }
            Condition::MeltSingleton(_) => is_melted = true,
            _ => {}
        }
    }

    let child = match child {
        Some(create_coin) => {
            let inner_puzzle_hash = create_coin.puzzle_hash;
            let layout = match create_coin.memos {
                Memos::Some(memos) => {
                    read_vault_memos(&mut allocator, memos, inner_puzzle_hash).ok()
                }
                Memos::None => None,
            };

            Some(VaultChild {
                coin: Coin::new(
                    spend.coin.coin_id(),
                    SingletonArgs::curry_tree_hash(launcher_id, inner_puzzle_hash.into()).into(),
                    create_coin.amount,
                ),
                inner_puzzle_hash: Some(inner_puzzle_hash),
                layout,
                finish_member_hash: parse_finish_member_hash(&allocator, inner_solution),
            })
        }
        None if is_melted => None,
        // The singleton puzzle fails if it does neither, so this isn't the solution on chain.
        None => return Err(WalletError::PeerMisbehaved),
    };

    Ok(VaultCoinSpend {
        is_vault: singleton
            .inner_puzzle
            .as_curried()
            .is_some_and(|puzzle| puzzle.mod_hash == INDEX_WRAPPER_HASH),
        inner_puzzle_hash: Some(singleton.inner_puzzle.curried_puzzle_hash().into()),
        child,
    })
}

fn parse_launcher_spend(
    allocator: &mut Allocator,
    launcher_id: Bytes32,
    coin: Coin,
    solution: NodePtr,
) -> Result<VaultCoinSpend, WalletError> {
    if coin.puzzle_hash != SINGLETON_LAUNCHER_HASH.into() {
        return Err(WalletError::InvalidVault(launcher_id));
    }

    let (puzzle_hash, (amount, (memos, _))) =
        <(Bytes32, (u64, (NodePtr, NodePtr)))>::from_clvm(allocator, solution)
            .map_err(|_| WalletError::PeerMisbehaved)?;

    // The memo can claim anything, so it's only used if it leads to the vault's puzzle.
    let inner_puzzle_hash = claimed_inner_puzzle_hash(allocator, memos)
        .filter(|&hash| is_vault_puzzle_hash(launcher_id, hash, puzzle_hash));

    Ok(VaultCoinSpend {
        is_vault: true,
        inner_puzzle_hash: None,
        child: Some(VaultChild {
            coin: Coin::new(launcher_id, puzzle_hash, amount),
            inner_puzzle_hash,
            layout: inner_puzzle_hash
                .and_then(|hash| read_vault_memos(allocator, memos, hash).ok()),
            finish_member_hash: None,
        }),
    })
}

/// Whether a vault coin with this puzzle hash has this inner puzzle hash.
pub fn is_vault_puzzle_hash(
    launcher_id: Bytes32,
    inner_puzzle_hash: Bytes32,
    puzzle_hash: Bytes32,
) -> bool {
    SingletonArgs::curry_tree_hash(launcher_id, inner_puzzle_hash.into()) == puzzle_hash.into()
}

/// The hash of the finish side without its wait, which is in the solution of a spend that starts a
/// recovery even if the spend has no memo.
fn parse_finish_member_hash(allocator: &Allocator, inner_solution: NodePtr) -> Option<Bytes32> {
    type Wrapper = AddDelegatedPuzzleWrapper<NodePtr, NodePtr>;

    // The index wrapper passes its solution through to the delegated puzzle feeder.
    let feeder = DelegatedPuzzleFeederSolution::<NodePtr, NodePtr, NodePtr>::from_clvm(
        allocator,
        inner_solution,
    )
    .ok()?;

    let delegated = Puzzle::parse(allocator, feeder.delegated_puzzle).as_curried()?;
    if delegated.mod_hash != Wrapper::mod_hash() {
        return None;
    }

    // Moving to the recovery state is always the outermost wrapper.
    let wrapper = Wrapper::from_clvm(allocator, delegated.args).ok()?.wrapper;
    let wrapper = Puzzle::parse(allocator, wrapper).as_curried()?;
    if wrapper.mod_hash != Force1of2RestrictedVariable::mod_hash() {
        return None;
    }

    let solution = AddDelegatedPuzzleWrapperSolution::<NodePtr, NodePtr>::from_clvm(
        allocator,
        feeder.delegated_solution,
    )
    .ok()?
    .wrapper_solution;

    Force1of2RestrictedVariableSolution::from_clvm(allocator, solution)
        .ok()
        .map(|solution| solution.new_right_side_member_hash)
}
