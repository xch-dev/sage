use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use chia_wallet_sdk::prelude::*;
use itertools::Itertools;
use sage_database::Database;
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::warn;

use crate::{
    MAX_PEER_ATTEMPTS, PeerState, SyncEvent, VaultStatus, WalletError, find_vault_markers,
};

/// How long reading a recovery key's markers can take, since anyone can put coins next to them.
const MARKER_TIME_LIMIT: Duration = Duration::from_secs(30);

/// How long to wait before looking for a marker again that wasn't there. The vault being used is a
/// reason to look right away.
const MISSING_MARKER_INTERVAL: Duration = Duration::from_mins(2);

/// How long to wait before making sure that a marker is still there. Only a reorg removes one.
const FOUND_MARKER_INTERVAL: Duration = Duration::from_hours(1);

/// Looks up what else there is to know about a vault, which following its coins doesn't tell:
/// whether its recovery keys have their markers, and what time it is on chain during a recovery.
#[derive(Debug)]
pub struct VaultWatchQueue {
    db: Database,
    launcher_id: Bytes32,
    genesis_challenge: Bytes32,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
    /// The simulator can't tell when its blocks were made.
    has_block_times: bool,
    /// The peak that the time on chain was last looked up for.
    time_height: Option<u32>,
    /// The vault coin that the markers were last looked up for, and when to do it again.
    checked_markers: Option<(Bytes32, Instant)>,
}

impl VaultWatchQueue {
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
            time_height: None,
            checked_markers: None,
        }
    }

    pub async fn start(mut self, delay: Duration) -> Result<(), WalletError> {
        loop {
            let status = VaultStatus::load(&mut self.db.read_tx().await?, self.launcher_id).await?;
            self.update_time(&status).await?;
            self.check_markers(&status).await?;
            sleep(delay).await;
        }
    }

    /// Finds out whether a recovery's wait is over.
    async fn update_time(&mut self, status: &VaultStatus) -> Result<(), WalletError> {
        if status.recovery.is_none() || !self.has_block_times {
            return Ok(());
        }

        let was_over = status.is_wait_over(self.db.chain_timestamp().await?);

        if was_over == Some(true) {
            return Ok(());
        }

        let (peer, peak) = {
            let state = self.state.lock().await;
            (state.acquire_peer(), state.peak())
        };
        let (Some(peer), Some((peak_height, _))) = (peer, peak) else {
            return Ok(());
        };

        if self.time_height == Some(peak_height) {
            return Ok(());
        }

        let block = match peer.latest_transaction_block(peak_height).await {
            Ok(block) => block,
            Err(error) => {
                warn!("Failed to find out what time it is on chain: {error}");
                return Ok(());
            }
        };

        self.time_height = Some(peak_height);
        self.db
            .insert_block(
                block.height,
                block.header_hash,
                Some(block.timestamp.try_into()?),
                false,
            )
            .await?;

        if status.is_wait_over(Some(block.timestamp)) != was_over {
            self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
        }

        Ok(())
    }

    /// Finds out whether the recovery keys alone are enough to find the vault.
    async fn check_markers(&mut self, status: &VaultStatus) -> Result<(), WalletError> {
        let (Some(config), Some(current)) = (&status.config, status.history.current()) else {
            return Ok(());
        };
        let coin_id = current.coin.coin_id();

        if self
            .checked_markers
            .is_some_and(|(checked, again_at)| checked == coin_id && Instant::now() < again_at)
        {
            return Ok(());
        }

        let peers = self
            .state
            .lock()
            .await
            .peers_by_peak()
            .take(MAX_PEER_ATTEMPTS)
            .cloned()
            .collect_vec();

        if peers.is_empty() {
            return Ok(());
        }

        let mut has_all = true;

        for key in config.recovery.bls_keys() {
            let found =
                find_vault_markers(&peers, key, self.genesis_challenge, MARKER_TIME_LIMIT).await;

            let found = match found {
                Ok(found) => found,
                Err(error) => {
                    warn!("Failed to check on a recovery key's marker: {error}");
                    has_all = false;
                    continue;
                }
            };

            let marker = found
                .markers
                .iter()
                .find(|marker| marker.launcher_id == self.launcher_id)
                .map(|marker| (marker.coin_id, marker.height));

            if marker.is_none() {
                has_all = false;

                // It could be one of the coins that there was no time for.
                if !found.is_complete
                    && self
                        .db
                        .vault_marker(key)
                        .await?
                        .is_some_and(|row| row.coin_id.is_some())
                {
                    continue;
                }
            }

            let mut tx = self.db.tx().await?;
            let has_changed = tx.set_vault_marker_coin(key, marker).await?;
            tx.commit().await?;

            if has_changed {
                self.sync_sender.send(SyncEvent::VaultUpdated).await.ok();
            }
        }

        let interval = if has_all {
            FOUND_MARKER_INTERVAL
        } else {
            MISSING_MARKER_INTERVAL
        };
        self.checked_markers = Some((coin_id, Instant::now() + interval));

        Ok(())
    }
}
