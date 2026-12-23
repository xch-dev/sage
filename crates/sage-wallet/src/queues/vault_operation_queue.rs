use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use chia_wallet_sdk::prelude::*;
use sage_database::{Database, VaultOperationKind, VaultOperationRow};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::{info, warn};

use crate::{
    PeerState, Status, SyncEvent, VAULT_FINAL_BLOCKS, WalletError, WalletPeer, submit_to_peers,
    vault_payment_coin_id,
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
    /// When each transaction can be submitted again.
    submit_at: HashMap<Bytes32, Instant>,
}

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
    ) -> Self {
        Self {
            db,
            launcher_id,
            genesis_challenge,
            state,
            sync_sender,
            submit_at: HashMap::new(),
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
            }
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

                let mut tx = self.db.tx().await?;
                tx.delete_vault_operation(row.id).await?;
                tx.commit().await?;
                self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
                Ok(())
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
