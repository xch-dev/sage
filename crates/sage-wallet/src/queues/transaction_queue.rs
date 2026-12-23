use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::prelude::*;
use sage_database::{Database, MempoolItem};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::{info, warn};

use crate::{
    PeerState, PendingVaultAction, PendingVaultSpend, Status, SyncEvent, WalletError,
    is_final_after, remove_failed_transaction, submit_to_peers,
};

const RESUBMIT_INTERVAL: Duration = Duration::from_mins(2);
const BATCH_SIZE: usize = 3;

/// How long to wait before submitting a vault's transaction again after it was turned down, unless
/// the vault has moved on in the meantime.
const VAULT_RETRY_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct TransactionQueue {
    db: Database,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
    /// The vault that the wallet is, if it's one.
    launcher_id: Option<Bytes32>,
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
        launcher_id: Option<Bytes32>,
    ) -> Self {
        Self {
            db,
            state,
            sync_sender,
            launcher_id,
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
                    if pending.as_ref().is_some_and(PendingVaultSpend::is_held) =>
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

        let (peer, peak) = {
            let state = self.state.lock().await;
            (state.acquire_peer(), state.peak())
        };
        let (Some(peer), Some((peak_height, _))) = (peer, peak) else {
            return Ok(None);
        };

        if let Some(expires_at) = pending.expires_at
            && SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() >= expires_at
        {
            // If it's in a block, or in one that's yet to be synced, its coins say so.
            let block_timestamp = |height| peer.block_timestamp_if_transaction_block(height);

            match is_final_after(block_timestamp, peak_height, expires_at).await {
                Ok(true) => {
                    self.fail(
                        transaction_id,
                        Some(
                            "The transaction expired before it was included in a block".to_string(),
                        ),
                    )
                    .await?;
                }
                Ok(false) => {}
                Err(error) => warn!("Failed to check whether a transaction expired: {error}"),
            }
            return Ok(None);
        }

        let history = self.db.vault_history(launcher_id).await?;
        let current = history.current().map(|current| current.coin.coin_id());

        let coin_spends = match pending.action(&history, spend_bundle.coin_spends, peak_height)? {
            PendingVaultAction::Submit(coin_spends) => coin_spends,
            PendingVaultAction::Wait => return Ok(None),
            PendingVaultAction::Failed => {
                self.fail(transaction_id, None).await?;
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
