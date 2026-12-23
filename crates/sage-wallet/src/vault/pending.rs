//! Transactions that use a vault, between being signed and being final.
//!
//! What a puzzle-signed vault signs stays valid after the vault moves on. So when a peer turns a
//! transaction down, or drops it, that doesn't mean it's over: anyone who has seen it can submit it
//! again. If its coins were freed, the user could make the same payment again with other coins, and
//! then both would go through.
//!
//! So Sage saves what it submits for a vault, and doesn't use its coins for anything else until it
//! can't be confirmed anymore. That's once one of them was spent, or it expired, far enough in the
//! past. Until then, it submits the transaction that was signed again, rather than another one like
//! it. That's still the case if the transaction was in a block that a reorg took away, or if the
//! wallet was resynced in between.
//!
//! Only transactions that Sage submitted are kept like this. Somebody who takes the vault's offer
//! spends it too, but that's up to them.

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
use sage_database::{VaultHistory, VaultTransaction};

use crate::{
    Transaction, VAULT_MESSAGE_MODE, Wallet, WalletError, WalletPeer, insert_transaction,
    insert_vault_transaction, is_fully_signed, is_placeholder_spend,
};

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

impl Wallet {
    /// Whether a transaction has to be saved before it's submitted.
    pub fn is_vault_transaction(&self, spend_bundle: &SpendBundle) -> Result<bool, WalletError> {
        let Some(launcher_id) = self.kind.launcher_id() else {
            return Ok(false);
        };

        Ok(
            submitted_vault_transaction(launcher_id, spend_bundle, &self.agg_sig_constants)?
                .is_some(),
        )
    }

    /// Saves a transaction for the transaction queue to submit, and returns the coin IDs to
    /// subscribe to. If a vault signed it, its coins are kept until it's final.
    pub async fn insert_submitted_transaction(
        &self,
        peer: &WalletPeer,
        spend_bundle: SpendBundle,
    ) -> Result<Vec<Bytes32>, WalletError> {
        if let Some(launcher_id) = self.kind.launcher_id()
            && let Some(transaction) =
                submitted_vault_transaction(launcher_id, &spend_bundle, &self.agg_sig_constants)?
        {
            return insert_vault_transaction(&self.db, peer, self.genesis_challenge, transaction)
                .await;
        }

        insert_transaction(
            &self.db,
            peer,
            self.genesis_challenge,
            spend_bundle.name(),
            Transaction::from_coin_spends(spend_bundle.coin_spends)?,
            spend_bundle.aggregated_signature,
        )
        .await
    }
}

/// What has to be saved about a transaction that's about to be submitted, if it could be confirmed
/// long after that. Without an expiration, nothing would ever free its coins.
pub fn submitted_vault_transaction(
    launcher_id: Bytes32,
    spend_bundle: &SpendBundle,
    agg_sig_constants: &AggSigConstants,
) -> Result<Option<VaultTransaction>, WalletError> {
    let coin_spends = &spend_bundle.coin_spends;

    let Some(expiration_timestamp) =
        PendingVaultSpend::find(launcher_id, coin_spends).and_then(|pending| pending.expires_at)
    else {
        return Ok(None);
    };

    let coin_ids = vault_transaction_coin_ids(launcher_id, coin_spends)?;

    if coin_ids.is_empty()
        || !is_fully_signed(
            coin_spends,
            &spend_bundle.aggregated_signature,
            agg_sig_constants,
        )?
    {
        return Ok(None);
    }

    Ok(Some(VaultTransaction {
        hash: spend_bundle.name(),
        spend_bundle: spend_bundle.clone(),
        expiration_timestamp,
        coin_ids,
    }))
}

/// The coins that a transaction spends and doesn't create itself, other than the vault. Those have
/// to be there for it to be confirmed, while the vault can move on.
pub fn vault_transaction_coin_ids(
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
) -> Result<Vec<Bytes32>, WalletError> {
    let created: HashSet<Bytes32> = Transaction::from_coin_spends(coin_spends.to_vec())?
        .inputs
        .into_iter()
        .flat_map(|input| input.outputs)
        .map(|output| output.coin.coin_id())
        .collect();

    Ok(coin_spends
        .iter()
        .filter(|&spend| {
            !is_placeholder_spend(spend)
                && !created.contains(&spend.coin.coin_id())
                && PendingVaultSpend::find(launcher_id, slice::from_ref(spend)).is_none()
        })
        .map(|spend| spend.coin.coin_id())
        .collect())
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
