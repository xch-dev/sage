//! Transactions that use a vault, between being signed and being final.
//!
//! What a puzzle-signed vault signs stays valid after the vault moves on. So when a peer turns a
//! transaction down, or drops it, that doesn't mean it's over: anyone who has seen it can submit it
//! again. If its coins were freed, the user could make the same payment again with other coins, and
//! then both would go through.
//!
//! So Sage keeps the coins of a vault's transaction until it can't be confirmed anymore, which is
//! once one of them is spent, or once it expired far enough in the past. Until then, it submits the
//! transaction that was signed again, rather than another one like it.

#[cfg(test)]
mod tests;

use std::{collections::HashSet, slice};

use chia_wallet_sdk::{
    chia::puzzle_types::singleton::{SingletonArgs, SingletonSolution},
    clvm_traits::FromClvm,
    clvmr::{Allocator, NodePtr},
    driver::{Layer, Puzzle, SingletonLayer},
    prelude::*,
    types::run_puzzle,
};
use sage_database::{Database, VaultHistory};

use crate::{VAULT_MESSAGE_MODE, WalletError};

/// How deep a block has to be before it's treated as final.
pub const VAULT_FINAL_BLOCKS: u32 = 32;

/// How many blocks to go back to find one with a timestamp. Most of them have one, or are next to
/// one that does.
const MAX_TIMESTAMP_ATTEMPTS: u32 = 10;

/// The spend of the vault in a pending transaction.
#[derive(Debug, Clone, Copy)]
pub struct PendingVaultSpend {
    pub index: usize,
    pub coin: Coin,
    pub inner_puzzle_hash: Bytes32,
    /// Whether it can spend a newer coin of the vault instead, without signing it again.
    pub is_movable: bool,
    pub expires_at: Option<u64>,
}

/// What can be done with a pending transaction at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingVaultAction {
    /// It's submitted as it was signed, though the vault coin may be a newer one.
    Submit(Vec<CoinSpend>),
    /// The vault isn't what it was when this was signed, but it could be again.
    Wait,
    /// It was for a vault coin that's gone.
    Failed,
}

impl PendingVaultSpend {
    /// Finds the first spend of the vault, unless the transaction creates that vault coin as well.
    pub fn find(launcher_id: Bytes32, coin_spends: &[CoinSpend]) -> Option<Self> {
        coin_spends
            .iter()
            .enumerate()
            .find_map(|(index, spend)| parse_vault_spend(launcher_id, index, spend).ok().flatten())
    }

    /// Whether the transaction has to be kept until it's final. Sage only signs for a vault with an
    /// expiration, so without one it's somebody else's, and nothing would ever free its coins.
    pub fn is_held(&self) -> bool {
        self.expires_at.is_some()
    }

    pub fn action(
        &self,
        history: &VaultHistory,
        mut coin_spends: Vec<CoinSpend>,
        peak_height: u32,
    ) -> Result<PendingVaultAction, WalletError> {
        let Some(current) = history.current() else {
            return Ok(PendingVaultAction::Wait);
        };

        if current.coin == self.coin {
            return Ok(PendingVaultAction::Submit(coin_spends));
        }

        if !self.is_movable {
            let is_gone = history
                .coins
                .iter()
                .find(|coin| coin.coin == self.coin)
                .and_then(|coin| coin.spent_height)
                .is_some_and(|height| peak_height >= height.saturating_add(VAULT_FINAL_BLOCKS));

            return Ok(if is_gone {
                PendingVaultAction::Failed
            } else {
                PendingVaultAction::Wait
            });
        }

        let Some(proof) = history.current_proof() else {
            return Ok(PendingVaultAction::Wait);
        };

        // The signature is for these keys. They only come back if a recovery is stopped.
        if current.inner_puzzle_hash != Some(self.inner_puzzle_hash)
            || current.coin.amount != self.coin.amount
        {
            return Ok(PendingVaultAction::Wait);
        }

        let spend = &mut coin_spends[self.index];
        let mut ctx = SpendContext::new();
        let solution = ctx.alloc(&spend.solution)?;
        let solution = ctx.extract::<SingletonSolution<NodePtr>>(solution)?;

        spend.coin = current.coin;
        spend.solution = ctx.serialize(&SingletonSolution {
            lineage_proof: proof,
            amount: current.coin.amount,
            inner_solution: solution.inner_solution,
        })?;

        Ok(PendingVaultAction::Submit(coin_spends))
    }
}

fn parse_vault_spend(
    launcher_id: Bytes32,
    index: usize,
    spend: &CoinSpend,
) -> Result<Option<PendingVaultSpend>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);

    let Some(singleton) = SingletonLayer::<Puzzle>::parse_puzzle(&allocator, puzzle)?
        .filter(|singleton| singleton.launcher_id == launcher_id)
    else {
        return Ok(None);
    };

    let inner_puzzle_hash: Bytes32 = singleton.inner_puzzle.curried_puzzle_hash().into();
    let solution = spend.solution.to_clvm(&mut allocator)?;
    let inner_solution =
        SingletonLayer::<Puzzle>::parse_solution(&allocator, solution)?.inner_solution;

    // Without the singleton's own conditions, since those change along with the coin.
    let output = run_puzzle(&mut allocator, singleton.inner_puzzle.ptr(), inner_solution)?;
    let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;

    let puzzle_hash = SingletonArgs::curry_tree_hash(launcher_id, inner_puzzle_hash.into());

    let is_movable = conditions.iter().all(|condition| match condition {
        Condition::CreateCoin(coin) => {
            coin.amount == spend.coin.amount && coin.puzzle_hash == inner_puzzle_hash
        }
        Condition::SendMessage(message) => message.mode == VAULT_MESSAGE_MODE,
        Condition::AssertMyPuzzleHash(condition) => condition.puzzle_hash == puzzle_hash.into(),
        Condition::AggSigPuzzle(_) | Condition::AssertBeforeSecondsAbsolute(_) => true,
        _ => false,
    });

    let expires_at = conditions
        .iter()
        .filter_map(|condition| match condition {
            Condition::AssertBeforeSecondsAbsolute(condition) => Some(condition.seconds),
            _ => None,
        })
        .min();

    Ok(Some(PendingVaultSpend {
        index,
        coin: spend.coin,
        inner_puzzle_hash,
        is_movable,
        expires_at,
    }))
}

/// Whether the coins of a pending transaction have to be kept, even though a peer says that it
/// failed.
pub async fn is_vault_transaction_held(
    db: &Database,
    launcher_id: Option<Bytes32>,
    transaction_id: Bytes32,
) -> Result<bool, WalletError> {
    let Some(launcher_id) = launcher_id else {
        return Ok(false);
    };

    let coin_spends = db.mempool_coin_spends(transaction_id).await?;

    Ok(PendingVaultSpend::find(launcher_id, &coin_spends).is_some_and(|pending| pending.is_held()))
}

/// Whether two transactions are the same one, other than which vault coin they spend.
pub fn is_same_vault_transaction(
    launcher_id: Bytes32,
    first: &[CoinSpend],
    second: &[CoinSpend],
) -> bool {
    let others = |spends: &[CoinSpend]| -> HashSet<Bytes32> {
        spends
            .iter()
            .filter(|&spend| PendingVaultSpend::find(launcher_id, slice::from_ref(spend)).is_none())
            .map(|spend| spend.coin.coin_id())
            .collect()
    };

    let first_others = others(first);

    first.len() == second.len()
        && first_others.len() < first.len()
        && !first_others.is_empty()
        && first_others == others(second)
}

/// Whether a block that's final has a later timestamp, so that nothing which had to be confirmed
/// before then can be anymore. This device's clock doesn't matter, since blocks decide.
///
/// `block_timestamp` returns the timestamp of the block at a height, if it has one.
pub async fn is_final_after<T>(
    block_timestamp: impl Fn(u32) -> T,
    peak_height: u32,
    timestamp: u64,
) -> Result<bool, WalletError>
where
    T: Future<Output = Result<Option<u64>, WalletError>>,
{
    let Some(height) = peak_height.checked_sub(VAULT_FINAL_BLOCKS) else {
        return Ok(false);
    };

    for height in (height.saturating_sub(MAX_TIMESTAMP_ATTEMPTS)..=height).rev() {
        if let Some(block_timestamp) = block_timestamp(height).await? {
            return Ok(block_timestamp >= timestamp);
        }
    }

    Ok(false)
}
