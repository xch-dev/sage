use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::prelude::*;
use futures_util::future::join_all;
use sage_database::{Database, VaultOperationKind, VaultOperationRow};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::{info, warn};

use crate::{
    PeerState, Status, SyncEvent, VAULT_FINAL_BLOCKS, VaultOperationStep, VaultStatus, WalletError,
    WalletPeer, do_peers_agree, is_final_after, is_finally_spent, submit_to_peers,
    vault_operation_step, vault_payment_coin_id,
};

/// How long to wait before submitting something again that nodes accepted.
const RESUBMIT_INTERVAL: Duration = Duration::from_mins(2);

/// How long to wait before submitting something again that nodes turned down, or didn't answer.
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// Submits a vault's operations until they're final, so that neither a restart nor a reorg can lose
/// one halfway.
#[derive(Debug)]
pub struct VaultOperationQueue {
    db: Database,
    launcher_id: Bytes32,
    genesis_challenge: Bytes32,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
    /// Whether peers can be asked when blocks were made, which the simulator doesn't support.
    has_block_times: bool,
    /// When each transaction can be submitted again.
    submit_at: HashMap<Bytes32, Instant>,
    /// The recovery whose start was looked up last, and when it can be looked up again.
    recovery_checked: Option<(u32, Instant)>,
    /// When peers can be asked again whether what the vault was before is final.
    settle_at: Option<Instant>,
}

/// How long to wait before asking again when a recovery started, for as long as it can't be finished.
const RECOVERY_CHECK_INTERVAL: Duration = Duration::from_mins(10);

/// How an operation is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Progress {
    /// It isn't in a block, so it has to be submitted.
    Pending,
    /// It's in a block, which isn't deep enough yet to be final.
    Confirmed(u32),
    Final,
    /// Something else that's final made it impossible.
    Failed,
    /// Peers don't agree, or something else that isn't final yet is in its way.
    Unclear,
}

impl VaultOperationQueue {
    pub fn new(
        db: Database,
        launcher_id: Bytes32,
        genesis_challenge: Bytes32,
        state: Arc<Mutex<PeerState>>,
        sync_sender: mpsc::Sender<SyncEvent>,
        has_block_times: bool,
    ) -> Self {
        Self {
            db,
            launcher_id,
            genesis_challenge,
            state,
            sync_sender,
            has_block_times,
            submit_at: HashMap::new(),
            recovery_checked: None,
            settle_at: None,
        }
    }

    pub async fn start(mut self, delay: Duration) -> Result<(), WalletError> {
        loop {
            self.process_batch().await?;
            sleep(delay).await;
        }
    }

    async fn process_batch(&mut self) -> Result<(), WalletError> {
        for row in self.db.vault_operations().await? {
            if row.operation.kind == VaultOperationKind::Create {
                self.process_creation(row).await?;
            } else {
                self.process_change(row).await?;
            }
        }

        if self.has_block_times {
            self.check_recovery_time().await?;
        }

        self.settle_changes().await
    }

    /// Notes when nothing can bring back what the vault was before. The user can delete the old keys
    /// from then on, so one peer's word isn't enough.
    async fn settle_changes(&mut self) -> Result<(), WalletError> {
        let now = Instant::now();

        if self.settle_at.is_some_and(|settle_at| now < settle_at) {
            return Ok(());
        }

        let history = self
            .db
            .read_tx()
            .await?
            .vault_history(self.launcher_id)
            .await?;
        let (Some(current), Some(replaced)) = (history.current(), history.replaced()) else {
            return Ok(());
        };
        let (peers, peak) = {
            let state = self.state.lock().await;
            (state.peers_with_heights(), state.peak())
        };
        let is_deep = replaced
            .spent_height
            .zip(peak)
            .is_some_and(|(height, (peak, _))| peak >= height.saturating_add(VAULT_FINAL_BLOCKS));

        if current.is_settled || !is_deep {
            return Ok(());
        }

        self.settle_at = Some(now + RETRY_INTERVAL);

        let ids = [replaced.coin.coin_id(), current.coin.coin_id()];
        let genesis_challenge = self.genesis_challenge;
        let is_settled = do_peers_agree(&peers, |peer, peak_height| async move {
            let coins = peer.fetch_coins(ids.to_vec(), genesis_challenge).await?;
            let coin = |id| {
                coins
                    .iter()
                    .find(|state| state.coin.coin_id() == id)
                    .copied()
            };

            Ok(is_finally_spent(coin(ids[0]), peak_height)
                && coin(ids[1]).is_some_and(|state| {
                    state.created_height.is_some() && state.spent_height.is_none()
                }))
        })
        .await;

        if is_settled {
            let mut tx = self.db.tx().await?;
            tx.settle_vault_coin(ids[1]).await?;
            tx.commit().await?;
            self.settle_at = None;
            self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
        }

        Ok(())
    }

    async fn process_creation(&mut self, row: VaultOperationRow) -> Result<(), WalletError> {
        let peers = self.state.lock().await.peers_with_heights();

        match self.creation_progress(&row, &peers).await {
            Progress::Pending => {
                let error = self.submit(&row).await?;
                self.update(row.id, None, false, error.as_deref()).await
            }
            Progress::Confirmed(height) => {
                // If a reorg undoes it, it's submitted again right away.
                self.submit_at.clear();
                self.update(row.id, Some(height), false, None).await
            }
            Progress::Final => {
                info!("Vault {} is final", self.launcher_id);
                self.delete(row.id).await
            }
            Progress::Failed => self.update(row.id, None, true, row.error.as_deref()).await,
            Progress::Unclear => {
                // One wrong peer can't keep it from being submitted, which never does any harm. But
                // why it's turned down says nothing in this case.
                self.submit(&row).await?;
                Ok(())
            }
        }
    }

    async fn process_change(&mut self, row: VaultOperationRow) -> Result<(), WalletError> {
        let (peers, peak) = {
            let state = self.state.lock().await;
            (state.peers_with_heights(), state.peak())
        };
        let Some((peak_height, _)) = peak else {
            return Ok(());
        };

        let genesis_challenge = self.genesis_challenge;
        let status = VaultStatus::load(&mut self.db.read_tx().await?, self.launcher_id).await?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let step = vault_operation_step(self.launcher_id, &row, &status.history, peak_height, now);

        // The user was told that it won't happen anymore, and the keys that it's for could be gone.
        if row.is_failed && !matches!(step, VaultOperationStep::Confirmed { .. }) {
            return Ok(());
        }

        match step {
            VaultOperationStep::Submit => {
                let has_to_wait = match row.operation.kind {
                    // It's only valid for one coin of the vault, which the vault's other
                    // transactions spend as well. Unlike this one, they can't be signed again.
                    VaultOperationKind::ChangeKeys => {
                        self.db.is_vault_transaction_pending().await?
                    }
                    // Nodes don't keep anything that can't be confirmed yet.
                    VaultOperationKind::FinishRecovery => {
                        status.is_wait_over(self.db.chain_timestamp().await?) == Some(false)
                    }
                    // Somebody else could be using the vault right now, so these can't wait.
                    VaultOperationKind::Create
                    | VaultOperationKind::StartRecovery
                    | VaultOperationKind::StopRecovery => false,
                };

                if has_to_wait {
                    return self.update(row.id, None, false, None).await;
                }

                let error = self.submit(&row).await?;
                self.update(row.id, None, false, error.as_deref()).await
            }
            VaultOperationStep::Sign | VaultOperationStep::Wait => {
                self.update(row.id, None, false, row.error.as_deref()).await
            }
            VaultOperationStep::Confirmed { coin_id, height } => {
                self.submit_at.clear();
                self.update(row.id, Some(height), false, None).await?;

                if peak_height >= height.saturating_add(VAULT_FINAL_BLOCKS)
                    && self.is_final_coin(coin_id, &peers).await
                {
                    info!("What was changed about vault {} is final", self.launcher_id);
                    self.delete(row.id).await?;
                }
                Ok(())
            }
            VaultOperationStep::Replaced { coin_id } => {
                let is_over = do_peers_agree(&peers, |peer, peak_height| async move {
                    let coin = peer.fetch_optional_coin(coin_id, genesis_challenge).await?;
                    Ok(is_finally_spent(coin, peak_height))
                })
                .await;

                self.end(&row, is_over).await
            }
            VaultOperationStep::Expiring { coin_id } => {
                let is_known_to_be_spent = status
                    .history
                    .coins
                    .iter()
                    .any(|coin| coin.coin.coin_id() == coin_id && coin.spent_height.is_some());

                let is_over = match row.last_expiration_timestamp {
                    Some(expires_at) if now >= expires_at => {
                        do_peers_agree(&peers, |peer, peak_height| async move {
                            let coin = peer.fetch_optional_coin(coin_id, genesis_challenge).await?;

                            // It could be what spent the coin, which has yet to be synced.
                            if coin.is_some_and(|coin| coin.spent_height.is_some())
                                && !is_known_to_be_spent
                            {
                                return Ok(false);
                            }

                            let block_timestamp =
                                |height| peer.block_timestamp_if_transaction_block(height);
                            is_final_after(block_timestamp, peak_height, expires_at).await
                        })
                        .await
                    }
                    _ => false,
                };

                self.end(&row, is_over).await
            }
        }
    }

    /// Gives up on an operation once it can't be confirmed anymore.
    async fn end(&self, row: &VaultOperationRow, is_over: bool) -> Result<(), WalletError> {
        if is_over && row.is_cancelled {
            self.delete(row.id).await
        } else {
            self.update(row.id, None, is_over, row.error.as_deref())
                .await
        }
    }

    /// Asks every peer when the running recovery started. If only one were asked and got it wrong,
    /// it could look like the recovery can't be finished for years.
    async fn check_recovery_time(&mut self) -> Result<(), WalletError> {
        let status = VaultStatus::load(&mut self.db.read_tx().await?, self.launcher_id).await?;

        if status.is_wait_over(self.db.chain_timestamp().await?) != Some(false) {
            return Ok(());
        }

        let Some((height, known)) = status
            .history
            .current()
            .and_then(|coin| coin.created_height.zip(coin.created_timestamp))
        else {
            return Ok(());
        };
        let now = Instant::now();

        if self
            .recovery_checked
            .is_some_and(|(checked, check_at)| checked == height && now < check_at)
        {
            return Ok(());
        }

        let peers = self.state.lock().await.peers();
        let answers = join_all(peers.iter().map(|peer| peer.block_timestamp(height)))
            .await
            .into_iter()
            .filter_map(Result::ok)
            .collect();

        let interval = match median_timestamp(answers) {
            Some((header_hash, timestamp)) => {
                if timestamp != known {
                    warn!("The recovery started at {timestamp} rather than {known}");
                    self.db
                        .insert_block(height, header_hash, Some(timestamp.try_into()?), false)
                        .await?;
                    self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
                }
                RECOVERY_CHECK_INTERVAL
            }
            None => RETRY_INTERVAL,
        };
        self.recovery_checked = Some((height, now + interval));

        Ok(())
    }

    /// Whether every peer that answers has a coin, deep enough that it can't disappear. The user can
    /// delete the vault's old keys once this is the case.
    async fn is_final_coin(&self, coin_id: Bytes32, peers: &[(WalletPeer, u32)]) -> bool {
        do_peers_agree(peers, |peer, peak_height| async move {
            Ok(peer
                .fetch_optional_coin(coin_id, self.genesis_challenge)
                .await?
                .and_then(|state| state.created_height)
                .is_some_and(|height| peak_height >= height.saturating_add(VAULT_FINAL_BLOCKS)))
        })
        .await
    }

    /// The vault exists if its launcher does, and it can't exist anymore once the coin that would
    /// create the launcher was used for something else.
    ///
    /// Saying that it's final frees the coins that pay for it, or lets the user delete what they
    /// have of it, so every peer that answers has to agree.
    async fn creation_progress(
        &self,
        row: &VaultOperationRow,
        peers: &[(WalletPeer, u32)],
    ) -> Progress {
        let Some(payment_coin_id) =
            vault_payment_coin_id(self.launcher_id, &row.operation.spend_bundle.coin_spends)
        else {
            warn!("The vault's creation doesn't create it");
            return Progress::Unclear;
        };

        let mut agreed = None;

        for (peer, peak_height) in peers {
            let is_final = |height: u32| *peak_height >= height.saturating_add(VAULT_FINAL_BLOCKS);

            let coin_ids = vec![self.launcher_id, payment_coin_id];

            let coins = match peer.fetch_coins(coin_ids, self.genesis_challenge).await {
                Ok(coins) => coins,
                Err(error) => {
                    warn!("Failed to check on the vault's creation: {error}");
                    continue;
                }
            };

            let coin = |coin_id| coins.iter().find(|state| state.coin.coin_id() == coin_id);
            let created_height = coin(self.launcher_id).and_then(|state| state.created_height);
            let spent_height = coin(payment_coin_id).and_then(|state| state.spent_height);

            let progress = match (created_height, spent_height) {
                (Some(height), _) if is_final(height) => Progress::Final,
                (Some(height), _) => Progress::Confirmed(height),
                (None, Some(height)) if is_final(height) => Progress::Failed,
                (None, Some(_)) => Progress::Unclear,
                (None, None) => Progress::Pending,
            };

            agreed = Some(match (agreed, progress) {
                (None, progress) => progress,
                (Some(agreed), progress) if agreed == progress => agreed,
                // It isn't as deep for some of them.
                (Some(Progress::Final), Progress::Confirmed(height))
                | (Some(Progress::Confirmed(height)), Progress::Final) => {
                    Progress::Confirmed(height)
                }
                _ => Progress::Unclear,
            });
        }

        agreed.unwrap_or(Progress::Unclear)
    }

    /// Submits an operation if it's time to, and returns why it was turned down the last time.
    async fn submit(&mut self, row: &VaultOperationRow) -> Result<Option<String>, WalletError> {
        let spend_bundle = row.spend_bundle();
        let transaction_id = spend_bundle.name();
        let now = Instant::now();

        self.submit_at.retain(|_, submit_at| *submit_at > now);

        if self.submit_at.contains_key(&transaction_id) {
            return Ok(row.error.clone());
        }

        info!("Submitting the vault's transaction with id {transaction_id}");

        let peers = self.state.lock().await.peers();

        let (interval, error) = match submit_to_peers(&peers, spend_bundle.clone()).await? {
            Status::Pending(_) => (RESUBMIT_INTERVAL, None),
            Status::Failed(status, error) => (
                RETRY_INTERVAL,
                Some(error.unwrap_or_else(|| format!("Status {status}"))),
            ),
            Status::Unknown => (RETRY_INTERVAL, row.error.clone()),
        };

        self.submit_at.insert(transaction_id, now + interval);
        Ok(error)
    }

    async fn delete(&self, id: i64) -> Result<(), WalletError> {
        let mut tx = self.db.tx().await?;
        tx.delete_vault_operation(id).await?;
        tx.commit().await?;
        self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
        Ok(())
    }

    async fn update(
        &self,
        id: i64,
        confirmed_height: Option<u32>,
        is_failed: bool,
        error: Option<&str>,
    ) -> Result<(), WalletError> {
        let mut tx = self.db.tx().await?;
        let has_changed = tx
            .set_vault_operation_progress(id, confirmed_height, is_failed, error)
            .await?;
        tx.commit().await?;

        if has_changed {
            self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
        }

        Ok(())
    }
}

/// The answer in the middle, or the earlier one of two. If that's too early, nodes just turn down
/// what comes too soon.
fn median_timestamp(mut answers: Vec<(Bytes32, u64)>) -> Option<(Bytes32, u64)> {
    answers.sort_by_key(|(_, timestamp)| *timestamp);
    answers.get(answers.len().checked_sub(1)? / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_median_timestamp() {
        let median = |timestamps: &[u64]| {
            median_timestamp(
                timestamps
                    .iter()
                    .map(|&timestamp| (Bytes32::default(), timestamp))
                    .collect(),
            )
            .map(|(_, timestamp)| timestamp)
        };

        assert_eq!(median(&[]), None);
        assert_eq!(median(&[5]), Some(5));
        assert_eq!(median(&[u64::MAX, 5]), Some(5));
        assert_eq!(median(&[6, u64::MAX, 5]), Some(6));
        assert_eq!(median(&[6, 0, 7]), Some(6));
    }
}
