use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::prelude::*;
use sage_database::{Database, MempoolItem, VaultTransaction};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::{info, warn};

use crate::{
    PeerState, PendingVaultAction, PendingVaultSpend, Status, SyncCommand, SyncEvent, VaultStatus,
    WalletError, WalletPeer, do_peers_agree, is_final, is_final_after, is_finally_spent,
    remove_failed_transaction, restore_vault_transaction, submit_to_peers,
    vault_transaction_coin_ids,
};

const RESUBMIT_INTERVAL: Duration = Duration::from_mins(2);
const BATCH_SIZE: usize = 3;

/// How long to wait before submitting a vault's transaction again after it was turned down, unless
/// the vault has moved on in the meantime.
const VAULT_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// How many batches to wait before checking again on a vault's transactions that aren't pending.
const VAULT_CHECK_BATCHES: u32 = 30;

#[derive(Debug)]
pub struct TransactionQueue {
    db: Database,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
    genesis_challenge: Bytes32,
    /// The vault that the wallet is, if it's one.
    launcher_id: Option<Bytes32>,
    /// How many batches are left until the vault's transactions are checked on.
    vault_check_countdown: u32,
    /// The vault coin that each of its transactions was last submitted with.
    vault_attempts: HashMap<Bytes32, (Bytes32, Instant)>,
    /// When each due item was last submitted, whatever the outcome. Only `Status::Pending`
    /// updates the database timestamp, so without this an item that keeps coming back
    /// as `Status::Unknown` would be picked first every batch and starve the rest.
    last_attempts: HashMap<Bytes32, Instant>,
}

impl TransactionQueue {
    pub fn new(
        db: Database,
        state: Arc<Mutex<PeerState>>,
        sync_sender: mpsc::Sender<SyncEvent>,
        command_sender: mpsc::Sender<SyncCommand>,
        genesis_challenge: Bytes32,
        launcher_id: Option<Bytes32>,
    ) -> Self {
        Self {
            db,
            state,
            sync_sender,
            command_sender,
            genesis_challenge,
            launcher_id,
            vault_check_countdown: 0,
            vault_attempts: HashMap::new(),
            last_attempts: HashMap::new(),
        }
    }

    pub async fn start(mut self, delay: Duration) -> Result<(), WalletError> {
        loop {
            self.process_batch().await?;
            sleep(delay).await;
        }
    }

    async fn process_batch(&mut self) -> Result<(), WalletError> {
        let peers = self.state.lock().await.peers();

        if peers.is_empty() {
            return Ok(());
        }

        if let Some(launcher_id) = self.launcher_id {
            self.check_vault_transactions(launcher_id).await?;
        }

        let mut spend_bundles = Vec::new();

        let due = self
            .db
            .mempool_items_to_submit(RESUBMIT_INTERVAL.as_secs().cast_signed())
            .await?;

        let rows = select_batch(due, &mut self.last_attempts);

        if rows.is_empty() {
            return Ok(());
        }

        for row in rows {
            let coin_spends = self.db.mempool_coin_spends(row.hash).await?;
            spend_bundles.push((
                row.hash,
                SpendBundle::new(coin_spends, row.aggregated_signature),
            ));
        }

        for (transaction_id, spend_bundle) in spend_bundles {
            self.last_attempts.insert(transaction_id, Instant::now());

            let pending = self.launcher_id.and_then(|launcher_id| {
                PendingVaultSpend::find(launcher_id, &spend_bundle.coin_spends)
            });

            let Some(spend_bundle) = self
                .prepare_submission(transaction_id, spend_bundle, pending.as_ref())
                .await?
            else {
                continue;
            };

            sleep(Duration::from_secs(1)).await;

            let peers = self.state.lock().await.peers();

            if peers.is_empty() {
                return Ok(());
            }

            info!(
                "Submitting transaction with id {transaction_id}: {:?}",
                spend_bundle
                    .coin_spends
                    .iter()
                    .map(|cs| cs.coin.coin_id())
                    .collect::<Vec<_>>()
            );

            match submit_to_peers(&peers, spend_bundle).await? {
                Status::Pending(_) => {
                    info!("Transaction inclusion in mempool successful, updating timestamp");

                    self.db.update_mempool_item_time(transaction_id).await?;

                    self.sync_sender
                        .send(SyncEvent::TransactionUpdated { transaction_id })
                        .await
                        .ok();
                }
                Status::Failed(status, error)
                    if self.db.is_vault_transaction(transaction_id).await? =>
                {
                    info!(
                        "The vault's transaction was turned down with status {status} and error {error:?}, but it could still be confirmed, so it's kept"
                    );
                }
                Status::Failed(status, error) => {
                    info!(
                        "Transaction inclusion in mempool failed for all peers with status {status} and error {error:?}, removing transaction"
                    );

                    self.fail(transaction_id, error).await?;
                }
                Status::Unknown => {
                    warn!("Transaction inclusion in mempool unknown, retrying later");
                }
            }
        }

        Ok(())
    }

    /// Returns what to submit, if it should be submitted now. A vault's transaction may have to
    /// spend a newer coin of the vault than it did when it was signed.
    async fn prepare_submission(
        &mut self,
        transaction_id: Bytes32,
        spend_bundle: SpendBundle,
        pending: Option<&PendingVaultSpend>,
    ) -> Result<Option<SpendBundle>, WalletError> {
        let (Some(launcher_id), Some(pending)) = (self.launcher_id, pending) else {
            return Ok(Some(spend_bundle));
        };

        let (peers, peak) = {
            let state = self.state.lock().await;
            (state.peers_with_heights(), state.peak())
        };
        let Some((peak_height, _)) = peak else {
            return Ok(None);
        };

        if let Some(expires_at) = pending.expires_at
            && SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() >= expires_at
        {
            if is_expired(&peers, expires_at).await
                && self
                    .is_unconfirmed(launcher_id, &peers, &spend_bundle.coin_spends)
                    .await
            {
                self.fail(
                    transaction_id,
                    Some("The transaction expired before it was included in a block".to_string()),
                )
                .await?;
            }
            return Ok(None);
        }

        let status = VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await?;
        let current = status
            .history
            .current()
            .map(|current| current.coin.coin_id());

        let action = pending.action(&status, spend_bundle.coin_spends.clone(), peak_height)?;

        let coin_spends = match action {
            PendingVaultAction::Submit(coin_spends) => coin_spends,
            // Somebody else's transaction, which takes the vault's offer, is only worth waiting for
            // while it can be confirmed.
            PendingVaultAction::Wait
                if current.is_none() || self.db.is_vault_transaction(transaction_id).await? =>
            {
                return Ok(None);
            }
            PendingVaultAction::Wait | PendingVaultAction::Failed { .. } => {
                let is_over = match action {
                    PendingVaultAction::Failed { coin_id } => {
                        self.is_gone(&peers, &[coin_id]).await
                    }
                    _ => true,
                };

                if is_over
                    && self
                        .is_unconfirmed(launcher_id, &peers, &spend_bundle.coin_spends)
                        .await
                {
                    self.fail(transaction_id, None).await?;
                }
                return Ok(None);
            }
        };

        if let Some(current) = current {
            let is_too_soon =
                self.vault_attempts
                    .get(&transaction_id)
                    .is_some_and(|(coin_id, attempted)| {
                        *coin_id == current && attempted.elapsed() < VAULT_RETRY_INTERVAL
                    });

            if is_too_soon {
                return Ok(None);
            }

            self.vault_attempts
                .insert(transaction_id, (current, Instant::now()));
        }

        Ok(Some(SpendBundle::new(
            coin_spends,
            spend_bundle.aggregated_signature,
        )))
    }

    /// Whether peers agree that a transaction which is over wasn't confirmed. The wallet may not know
    /// yet if it was. It may have happened while Sage was closed, and this can run before the coins
    /// are synced.
    async fn is_unconfirmed(
        &self,
        launcher_id: Bytes32,
        peers: &[(WalletPeer, u32)],
        coin_spends: &[CoinSpend],
    ) -> bool {
        do_peers_agree(peers, |peer, _| async move {
            Ok(!self.is_spent(launcher_id, &peer, coin_spends).await?)
        })
        .await
    }

    /// Whether peers agree that at least one of these coins was spent, and that it's final.
    async fn is_gone(&self, peers: &[(WalletPeer, u32)], coin_ids: &[Bytes32]) -> bool {
        do_peers_agree(peers, |peer, peak_height| async move {
            let coins = peer
                .fetch_coins(coin_ids.to_vec(), self.genesis_challenge)
                .await?;
            Ok(coins
                .into_iter()
                .any(|coin| is_finally_spent(Some(coin), peak_height)))
        })
        .await
    }

    /// Whether a peer says that every coin which the wallet has in a transaction was spent. Syncing
    /// those coins says what happened to the transaction.
    async fn is_spent(
        &self,
        launcher_id: Bytes32,
        peer: &WalletPeer,
        coin_spends: &[CoinSpend],
    ) -> Result<bool, WalletError> {
        let mut coin_ids = vault_transaction_coin_ids(launcher_id, coin_spends)?;
        let known = self.db.coin_heights_by_ids(&coin_ids).await?;
        coin_ids.retain(|coin_id| known.contains_key(coin_id));

        if coin_ids.is_empty() {
            return Ok(false);
        }

        let count = coin_ids.len();
        let coin_states = peer.fetch_coins(coin_ids, self.genesis_challenge).await?;

        Ok(coin_states.len() == count
            && coin_states
                .iter()
                .all(|coin_state| coin_state.spent_height.is_some()))
    }

    /// Checks on the vault's transactions that aren't pending, since they were in a block, the
    /// wallet was resynced, or it doesn't submit them. A reorg can take them out of the block, and
    /// then they're pending again.
    async fn check_vault_transactions(&mut self, launcher_id: Bytes32) -> Result<(), WalletError> {
        if self.vault_check_countdown > 0 {
            self.vault_check_countdown -= 1;
            return Ok(());
        }

        // Until the vault is synced, it isn't clear whether they can be submitted.
        if self
            .db
            .vault_history(launcher_id)
            .await?
            .current()
            .is_none()
        {
            return Ok(());
        }

        self.vault_check_countdown = VAULT_CHECK_BATCHES;

        let mut transactions = self.db.vault_transactions().await?;

        if transactions.is_empty() {
            return Ok(());
        }

        let pending: HashSet<Bytes32> = self
            .db
            .mempool_items()
            .await?
            .into_iter()
            .map(|item| item.hash)
            .collect();
        transactions.retain(|transaction| !pending.contains(&transaction.hash));

        for transaction in transactions {
            let transaction_id = transaction.hash;

            if let Err(error) = self.check_vault_transaction(launcher_id, transaction).await {
                warn!("Failed to check on the vault's transaction {transaction_id}: {error}");
            }
        }

        Ok(())
    }

    async fn check_vault_transaction(
        &mut self,
        launcher_id: Bytes32,
        transaction: VaultTransaction,
    ) -> Result<(), WalletError> {
        let (peer, peers, peak) = {
            let state = self.state.lock().await;
            (
                state.acquire_peer(),
                state.peers_with_heights(),
                state.peak(),
            )
        };
        let (Some(peer), Some((peak_height, _))) = (peer, peak) else {
            return Ok(());
        };

        let transaction_id = transaction.hash;
        let count = transaction.coin_ids.len();
        let coin_states = peer
            .fetch_coins(transaction.coin_ids.clone(), self.genesis_challenge)
            .await?;

        if let Some(spent_height) = coin_states
            .iter()
            .filter_map(|coin_state| coin_state.spent_height)
            .min()
        {
            // Either it was confirmed, or something else was that uses one of its coins.
            if is_final(spent_height, peak_height)
                && self.is_gone(&peers, &transaction.coin_ids).await
            {
                info!("The vault's transaction {transaction_id} is final");
                self.forget_vault_transaction(transaction_id).await?;
            }
            return Ok(());
        }

        let status = VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await?;

        if let Some(coin_id) =
            PendingVaultSpend::find(launcher_id, &transaction.spend_bundle.coin_spends)
                .and_then(|spend| spend.replaced_coin_id(&status, peak_height))
            && self.is_gone(&peers, &[coin_id]).await
        {
            info!(
                "The vault's transaction {transaction_id} was for keys that it doesn't have anymore"
            );
            self.forget_vault_transaction(transaction_id).await?;
            return Ok(());
        }

        let expires_at = transaction.expiration_timestamp;

        if SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() >= expires_at {
            if is_expired(&peers, expires_at).await {
                info!("The vault's transaction {transaction_id} expired");
                self.forget_vault_transaction(transaction_id).await?;
            }
            return Ok(());
        }

        // It's up to somebody else to submit it, or a reorg took one of its coins away, which can
        // still come back.
        if !transaction.is_submitted || coin_states.len() < count {
            return Ok(());
        }

        let Some(subscriptions) =
            restore_vault_transaction(&self.db, &peer, self.genesis_challenge, transaction).await?
        else {
            return Ok(());
        };

        info!("The vault's transaction {transaction_id} is pending again");

        self.vault_attempts.remove(&transaction_id);

        self.command_sender
            .send(SyncCommand::SubscribeCoins {
                coin_ids: subscriptions,
            })
            .await
            .ok();
        self.sync_sender
            .send(SyncEvent::TransactionUpdated { transaction_id })
            .await
            .ok();

        Ok(())
    }

    async fn forget_vault_transaction(&self, transaction_id: Bytes32) -> Result<(), WalletError> {
        let mut tx = self.db.tx().await?;
        tx.delete_vault_transaction(transaction_id).await?;
        tx.commit().await?;

        self.sync_sender.send(SyncEvent::CoinsUpdated).await.ok();

        Ok(())
    }

    /// Frees the coins of a transaction that can't be confirmed anymore.
    async fn fail(
        &mut self,
        transaction_id: Bytes32,
        error: Option<String>,
    ) -> Result<(), WalletError> {
        self.vault_attempts.remove(&transaction_id);

        remove_failed_transaction(&self.db, transaction_id).await?;

        self.sync_sender
            .send(SyncEvent::TransactionFailed {
                transaction_id,
                error,
            })
            .await
            .ok();

        Ok(())
    }
}

/// Whether peers agree that nothing which had to be confirmed before then can be anymore.
async fn is_expired(peers: &[(WalletPeer, u32)], expires_at: u64) -> bool {
    do_peers_agree(peers, |peer, peak_height| async move {
        let block_timestamp = |height| peer.block_timestamp_if_transaction_block(height);
        is_final_after(block_timestamp, peak_height, expires_at).await
    })
    .await
}

/// Picks up to [`BATCH_SIZE`] of the due items. Items never attempted come first, in the
/// order given, then the ones attempted longest ago, so items that keep coming back as
/// `Status::Unknown` take turns instead of holding up the rest. Attempts for items that
/// are no longer due are forgotten.
fn select_batch(
    mut due: Vec<MempoolItem>,
    last_attempts: &mut HashMap<Bytes32, Instant>,
) -> Vec<MempoolItem> {
    let due_hashes: HashSet<Bytes32> = due.iter().map(|item| item.hash).collect();
    last_attempts.retain(|hash, _| due_hashes.contains(hash));

    // `None` sorts before `Some`, and the sort is stable, so ties keep the given order.
    due.sort_by_key(|item| last_attempts.get(&item.hash).copied());
    due.truncate(BATCH_SIZE);
    due
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(byte: u8) -> MempoolItem {
        MempoolItem {
            hash: Bytes32::new([byte; 32]),
            aggregated_signature: Signature::default(),
            fee: 0,
            submitted_timestamp: None,
        }
    }

    fn hashes(items: &[MempoolItem]) -> Vec<Bytes32> {
        items.iter().map(|item| item.hash).collect()
    }

    #[test]
    fn select_batch_takes_at_most_a_batch_in_order() {
        let due: Vec<_> = (1..=5).map(item).collect();
        let batch = select_batch(due.clone(), &mut HashMap::new());
        assert_eq!(hashes(&batch), hashes(&due[..BATCH_SIZE]));
    }

    #[test]
    fn select_batch_rotates_through_unanswered_items() {
        let start = Instant::now();
        let due: Vec<_> = (1..=5).map(item).collect();

        // Items 1 to 3 were just tried and came back unknown, so the next batch takes
        // the never-attempted items 4 and 5 first, then the oldest attempt.
        let mut last_attempts = HashMap::from([
            (due[0].hash, start + Duration::from_secs(2)),
            (due[1].hash, start),
            (due[2].hash, start + Duration::from_secs(1)),
        ]);

        let batch = select_batch(due.clone(), &mut last_attempts);
        assert_eq!(hashes(&batch), vec![due[3].hash, due[4].hash, due[1].hash]);
    }

    #[test]
    fn select_batch_retries_a_lone_unanswered_item() {
        let due = vec![item(1)];
        let mut last_attempts = HashMap::from([(due[0].hash, Instant::now())]);

        let batch = select_batch(due.clone(), &mut last_attempts);
        assert_eq!(hashes(&batch), hashes(&due));
    }

    #[test]
    fn select_batch_forgets_items_that_are_no_longer_due() {
        let now = Instant::now();
        let mut last_attempts = HashMap::from([(item(1).hash, now), (item(2).hash, now)]);

        let batch = select_batch(vec![item(2)], &mut last_attempts);
        assert_eq!(hashes(&batch), vec![item(2).hash]);
        assert_eq!(
            last_attempts.keys().copied().collect::<Vec<_>>(),
            vec![item(2).hash]
        );

        assert!(select_batch(Vec::new(), &mut last_attempts).is_empty());
        assert!(last_attempts.is_empty());
    }
}
