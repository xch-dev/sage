//! Transactions that use a vault, between being signed and being final.
//!
//! What a puzzle-signed vault signs stays valid after the vault moves on. So when a peer turns a
//! transaction down, or drops it, that doesn't mean it's over: anyone who has seen it can submit it
//! again. If its coins were freed, the user could make the same payment again with other coins, and
//! then both would go through.
//!
//! So Sage saves what it signs for a vault, and doesn't use its coins for anything else until it
//! can't be confirmed anymore. That's once one of them was spent, or it expired, far enough in the
//! past. Until then, it submits the transaction that was signed again, rather than another one like
//! it. That's still the case if the transaction was in a block that a reorg took away, or if the
//! wallet was resynced in between.
//!
//! Something that's signed for a connected app is saved too, but it's up to the app to submit it.
//! And somebody who takes the vault's offer spends it as well, but that's up to them. The offer
//! already keeps its coins.

#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    slice,
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    chia::puzzle_types::singleton::{SingletonArgs, SingletonSolution},
    clvm_traits::FromClvm,
    clvmr::{Allocator, NodePtr},
    driver::{Layer, Puzzle, SingletonLayer, decode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::run_puzzle,
};
use indexmap::IndexSet;
use sage_database::VaultTransaction;

use crate::{
    MAX_REQUEST_DURATION, Transaction, VAULT_MESSAGE_MODE, VaultStatus, Wallet, WalletError,
    WalletPeer, insert_transaction, insert_vault_transaction, is_fully_signed,
    is_placeholder_spend, is_vault_offer_over,
};

/// How deep a block has to be before it's treated as final.
pub const VAULT_FINAL_BLOCKS: u32 = 32;

/// Whether what happened at a height is so deep that a reorg can't change it.
pub fn is_final(height: u32, peak_height: u32) -> bool {
    peak_height >= height.saturating_add(VAULT_FINAL_BLOCKS)
}

/// How many blocks to go back to find one with a timestamp. Most of them have one, or are next to
/// one that does.
const MAX_TIMESTAMP_ATTEMPTS: u32 = 10;

/// The spend of the vault in a pending transaction.
#[derive(Debug, Clone)]
pub struct PendingVaultSpend {
    pub index: usize,
    pub coin: Coin,
    pub inner_puzzle_hash: Bytes32,
    /// Whether it can spend a newer coin of the vault instead, without signing it again.
    pub is_movable: bool,
    /// Whether the vault stays how it was.
    pub is_unchanged: bool,
    pub expires_at: Option<u64>,
    /// The coins that it approves the spends of, and how. It can't be confirmed unless they're all
    /// spent that way. Any other spends which come with it can be left out or changed.
    pub approvals: Vec<(Bytes32, Bytes)>,
}

/// What can be done with a pending transaction at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingVaultAction {
    /// It's submitted as it was signed, though the vault coin may be a newer one.
    Submit(Vec<CoinSpend>),
    /// The vault isn't what it was when this was signed, but it could be again.
    Wait,
    /// It can't be confirmed anymore, since something else spent this vault coin.
    Failed { coin_id: Bytes32 },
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
        status: &VaultStatus,
        mut coin_spends: Vec<CoinSpend>,
        peak_height: u32,
    ) -> Result<PendingVaultAction, WalletError> {
        let history = &status.history;

        let Some(current) = history.current() else {
            return Ok(PendingVaultAction::Wait);
        };

        if current.coin == self.coin {
            return Ok(PendingVaultAction::Submit(coin_spends));
        }

        if let Some(coin_id) = self.replaced_coin_id(status, peak_height) {
            return Ok(PendingVaultAction::Failed { coin_id });
        }

        if !self.is_movable {
            let is_gone = history
                .coins
                .iter()
                .find(|coin| coin.coin == self.coin)
                .and_then(|coin| coin.spent_height)
                .is_some_and(|height| is_final(height, peak_height));

            return Ok(if is_gone {
                PendingVaultAction::Failed {
                    coin_id: self.coin.coin_id(),
                }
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

    /// The last coin of the vault from before its newest change, if that change is final and the keys
    /// which signed this were replaced. Sage never gives a vault back the exact keys that it had
    /// before, but a recovery can still be stopped if a reorg undoes how it was finished.
    pub fn replaced_coin_id(&self, status: &VaultStatus, peak_height: u32) -> Option<Bytes32> {
        if !is_vault_offer_over(self, status) {
            return None;
        }

        let history = &status.history;

        if !history.has_had(self.inner_puzzle_hash) {
            return None;
        }

        let last = if history.is_melted() {
            history.tip()
        } else {
            history.replaced()
        };

        last.filter(|coin| {
            coin.spent_height
                .is_some_and(|height| is_final(height, peak_height))
        })
        .map(|coin| coin.coin.coin_id())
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
    let puzzle_hash: Bytes32 =
        SingletonArgs::curry_tree_hash(launcher_id, inner_puzzle_hash.into()).into();

    if spend.coin.puzzle_hash != puzzle_hash {
        return Ok(None);
    }

    let solution = spend.solution.to_clvm(&mut allocator)?;
    let inner_solution =
        SingletonLayer::<Puzzle>::parse_solution(&allocator, solution)?.inner_solution;

    // Without the singleton's own conditions, since those change along with the coin.
    let output = run_puzzle(&mut allocator, singleton.inner_puzzle.ptr(), inner_solution)?;
    let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;

    let is_movable = conditions.iter().all(|condition| match condition {
        Condition::CreateCoin(coin) => {
            coin.amount == spend.coin.amount && coin.puzzle_hash == inner_puzzle_hash
        }
        Condition::SendMessage(message) => message.mode == VAULT_MESSAGE_MODE,
        Condition::AssertMyPuzzleHash(condition) => condition.puzzle_hash == puzzle_hash,
        Condition::AggSigPuzzle(_) | Condition::AssertBeforeSecondsAbsolute(_) => true,
        _ => false,
    });

    let is_unchanged = conditions.iter().any(|condition| {
        matches!(condition, Condition::CreateCoin(coin) if coin.puzzle_hash == inner_puzzle_hash)
    });

    let expires_at = conditions
        .iter()
        .filter_map(|condition| match condition {
            Condition::AssertBeforeSecondsAbsolute(condition) => Some(condition.seconds),
            _ => None,
        })
        .min();

    let mut approvals = Vec::new();

    for condition in &conditions {
        if let Condition::SendMessage(message) = condition
            && message.mode == VAULT_MESSAGE_MODE
            && let [coin_id] = message.data.as_slice()
        {
            approvals.push((
                Bytes32::from_clvm(&allocator, *coin_id)?,
                message.message.clone(),
            ));
        }
    }

    Ok(Some(PendingVaultSpend {
        index,
        coin: spend.coin,
        inner_puzzle_hash,
        is_movable,
        is_unchanged,
        expires_at,
        approvals,
    }))
}

impl Wallet {
    /// Whether a transaction has to be saved before it's submitted.
    pub async fn is_vault_transaction(
        &self,
        spend_bundle: &SpendBundle,
    ) -> Result<bool, WalletError> {
        Ok(self
            .submitted_vault_transaction(spend_bundle, false)
            .await?
            .is_some())
    }

    /// Saves a transaction for the transaction queue to submit, and returns the coin IDs to
    /// subscribe to. If a vault signed it, its coins are kept until it's final. `is_own` is whether
    /// this wallet just signed it.
    pub async fn insert_submitted_transaction(
        &self,
        peer: &WalletPeer,
        spend_bundle: SpendBundle,
        is_own: bool,
    ) -> Result<Vec<Bytes32>, WalletError> {
        let transaction = self
            .submitted_vault_transaction(&spend_bundle, is_own)
            .await?;

        if let Some(transaction) = transaction {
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

    /// Keeps the coins of something that the vault signed and this wallet doesn't submit, such as
    /// for a connected app. Whoever has it can submit it, or add any signatures that it still needs.
    pub async fn hold_signed_transaction(
        &self,
        spend_bundle: &SpendBundle,
    ) -> Result<(), WalletError> {
        let Some(launcher_id) = self.kind.launcher_id() else {
            return Ok(());
        };

        let Some(transaction) = vault_transaction(launcher_id, spend_bundle, false)? else {
            return Ok(());
        };

        let mut tx = self.db.tx().await?;
        tx.insert_vault_transaction(&transaction).await?;
        tx.commit().await?;

        Ok(())
    }

    /// What has to be saved about a transaction that's in the mempool, if it's one that the vault
    /// signed. It may have been submitted by a connected app or on another device.
    pub(crate) async fn discovered_vault_transaction(
        &self,
        spend_bundle: &SpendBundle,
    ) -> Result<Option<VaultTransaction>, WalletError> {
        self.submitted_vault_transaction(spend_bundle, false).await
    }

    /// What has to be saved about a transaction that's submitted, if it could be confirmed long
    /// after that. Until all of its signatures are there, it can't be. It doesn't have to be one
    /// that this wallet signed, since an app can ask to submit anything.
    async fn submitted_vault_transaction(
        &self,
        spend_bundle: &SpendBundle,
        is_own: bool,
    ) -> Result<Option<VaultTransaction>, WalletError> {
        let Some(launcher_id) = self.kind.launcher_id() else {
            return Ok(None);
        };

        let Some(vault_spend) = PendingVaultSpend::find(launcher_id, &spend_bundle.coin_spends)
        else {
            return Ok(None);
        };

        // Anyone can sign for a puzzle that they made up, and whoever has a key that was replaced
        // can still sign for the one that it was in. Neither can be confirmed.
        let status = VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await?;

        if !status.can_have(vault_spend.inner_puzzle_hash) {
            return Ok(None);
        }

        let Some(transaction) = vault_transaction(launcher_id, spend_bundle, true)? else {
            return Ok(None);
        };

        if !is_fully_signed(
            &spend_bundle.coin_spends,
            &spend_bundle.aggregated_signature,
            &self.agg_sig_constants,
        )? || self
            .is_own_offer(launcher_id, &spend_bundle.coin_spends)
            .await?
        {
            return Ok(None);
        }

        let is_own = is_own
            || self.db.vault_transactions().await?.iter().any(|signed| {
                is_same_vault_transaction(
                    launcher_id,
                    &signed.spend_bundle.coin_spends,
                    &spend_bundle.coin_spends,
                )
            });

        if is_own {
            return Ok(Some(transaction));
        }

        // Nothing from elsewhere should keep the coins for longer than what an app can ask for.
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        if transaction.expiration_timestamp > now.saturating_add(MAX_REQUEST_DURATION) {
            return Ok(None);
        }

        if pays_into_trade(&transaction)?
            && !self
                .insists_on_paying(launcher_id, &spend_bundle.coin_spends)
                .await?
        {
            return Ok(None);
        }

        Ok(Some(transaction))
    }

    /// Whether a transaction takes one of the vault's own offers. The offer already keeps its coins,
    /// and if this transaction fails, somebody else can still take it.
    async fn is_own_offer(
        &self,
        launcher_id: Bytes32,
        coin_spends: &[CoinSpend],
    ) -> Result<bool, WalletError> {
        let Some(vault_spend) = PendingVaultSpend::find(launcher_id, coin_spends) else {
            return Ok(false);
        };

        for row in self.db.offers(None).await? {
            let offer = decode_offer(&row.encoded_offer)?;

            let is_same = PendingVaultSpend::find(launcher_id, &offer.coin_spends).is_some_and(
                |offer_spend| {
                    offer_spend.inner_puzzle_hash == vault_spend.inner_puzzle_hash
                        && offer_spend.expires_at == vault_spend.expires_at
                        && offer_spend.approvals == vault_spend.approvals
                },
            );

            if is_same {
                return Ok(true);
            }
        }

        Ok(false)
    }
}

/// Whether the vault's coins are traded for something. If the other side falls through, so does the
/// trade, and making it again can't pay for it twice. It could be the vault's own offer, which may
/// have been made on another device.
///
/// That isn't the case if the vault only pays somebody that way, and insists on it.
fn pays_into_trade(transaction: &VaultTransaction) -> Result<bool, WalletError> {
    let inputs =
        Transaction::from_coin_spends(transaction.spend_bundle.coin_spends.clone())?.inputs;

    Ok(inputs
        .iter()
        .filter(|input| {
            transaction
                .coin_ids
                .contains(&input.coin_spend.coin.coin_id())
        })
        .flat_map(|input| &input.outputs)
        .any(|output| {
            output
                .kind
                .offerable_p2_puzzle_hash(output.coin.puzzle_hash)
                == Some(SETTLEMENT_PAYMENT_HASH.into())
        }))
}

/// What has to be saved about something that the vault signed. Without an expiration, nothing would
/// ever free its coins. And changing the vault is only valid for one of its coins, so that's
/// followed separately. It might not even need a signature.
fn vault_transaction(
    launcher_id: Bytes32,
    spend_bundle: &SpendBundle,
    is_submitted: bool,
) -> Result<Option<VaultTransaction>, WalletError> {
    let coin_spends = &spend_bundle.coin_spends;

    let Some(expiration_timestamp) = PendingVaultSpend::find(launcher_id, coin_spends)
        .filter(|spend| spend.is_unchanged)
        .and_then(|spend| spend.expires_at)
    else {
        return Ok(None);
    };

    let coin_ids = vault_transaction_coin_ids(launcher_id, coin_spends)?;

    if coin_ids.is_empty() {
        return Ok(None);
    }

    Ok(Some(VaultTransaction {
        hash: spend_bundle.name(),
        spend_bundle: spend_bundle.clone(),
        expiration_timestamp,
        coin_ids,
        is_submitted,
    }))
}

/// The coins that have to be there for a transaction to be confirmed, while the vault can move on.
/// Those are the ones that the vault approves the spends of, unless they come from each other.
///
/// Others don't count, even though the transaction has them now. Once one of those is spent, the
/// rest could still be confirmed without it.
pub fn vault_transaction_coin_ids(
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
) -> Result<Vec<Bytes32>, WalletError> {
    Ok(TiedCoins::find(launcher_id, coin_spends)?.starting)
}

/// The coins that are only spent if the vault's signature is used.
#[derive(Debug, Clone)]
pub(crate) struct TiedCoins {
    /// The coins of [`vault_transaction_coin_ids`].
    pub starting: Vec<Bytes32>,
    /// Every coin that the vault approves the spend of, which can be one that's created first.
    pub approved: IndexSet<Bytes32>,
    /// The vault itself, what it approves the spends of, and what comes from those.
    pub all: HashSet<Bytes32>,
}

impl TiedCoins {
    pub(crate) fn find(
        launcher_id: Bytes32,
        coin_spends: &[CoinSpend],
    ) -> Result<Self, WalletError> {
        let mut approved = IndexSet::new();
        let mut tied = HashSet::new();

        // The vault can be spent more than once, such as when its keys change.
        for (index, spend) in coin_spends.iter().enumerate() {
            if let Some(vault_spend) = parse_vault_spend(launcher_id, index, spend).ok().flatten() {
                tied.insert(vault_spend.coin.coin_id());
                approved.extend(
                    vault_spend
                        .approvals
                        .into_iter()
                        .map(|(coin_id, _)| coin_id),
                );
            }
        }

        tied.extend(&approved);

        // What an offer asks for isn't there yet, and can't always be run.
        let coin_spends = coin_spends
            .iter()
            .filter(|spend| !is_placeholder_spend(spend))
            .cloned()
            .collect();

        // What comes from those coins can't be there before they're spent.
        let inputs = Transaction::from_coin_spends(coin_spends)?.inputs;
        let mut created = HashSet::new();

        loop {
            let count = created.len();

            for input in &inputs {
                if tied.contains(&input.coin_spend.coin.coin_id()) {
                    let coin_ids = input.outputs.iter().map(|output| output.coin.coin_id());
                    created.extend(coin_ids);
                }
            }

            if created.len() == count {
                break;
            }

            tied.extend(&created);
        }

        let starting = approved
            .iter()
            .copied()
            .filter(|coin_id| !created.contains(coin_id))
            .collect();

        Ok(Self {
            starting,
            approved,
            all: tied,
        })
    }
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
