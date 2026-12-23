//! Following a vault from its launcher to its newest coin.
//!
//! The vault's coin isn't at an address of the wallet, so it's never found by puzzle hash. Instead,
//! each spend is run to find out which coin comes next.

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use chia_wallet_sdk::prelude::*;
use sage_database::{DatabaseTx, VaultConfigSource, VaultHistory, VaultLayout};
use tokio::time::timeout;
use tracing::{debug, warn};

use crate::{
    VaultStatus, Wallet, WalletError, WalletPeer, is_vault_puzzle_hash, parse_vault_coin_spend,
    vault_hashes, vault_layout_hashes, vault_marker_puzzle_hash,
};

/// A reorg could still change anything newer than this.
const REORG_BLOCKS: u32 = 32;

/// How many times to start over when the chain changes while the vault is being followed.
const MAX_ROUNDS: usize = 5;

/// How long to wait for the vault's newest coin before saying that it isn't known.
const FOLLOW_TIMEOUT: Duration = Duration::from_secs(5);

impl Wallet {
    /// Whether a coin is the vault's own, rather than one that it holds.
    pub async fn is_vault_coin(&self, coin: Coin) -> Result<bool, WalletError> {
        match self.kind.launcher_id() {
            Some(launcher_id) => Ok(coin.coin_id() == launcher_id
                || self.db.read_tx().await?.is_vault_coin(coin).await?),
            None => Ok(false),
        }
    }

    /// Where the markers go which let the vault's recovery keys find it. There aren't any if the
    /// wallet isn't a vault.
    pub async fn vault_marker_puzzle_hashes(&self) -> Result<Vec<Bytes32>, WalletError> {
        let Some(launcher_id) = self.kind.launcher_id() else {
            return Ok(Vec::new());
        };
        let status = VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await?;

        Ok(status
            .config
            .iter()
            .flat_map(|config| config.recovery.bls_keys())
            .map(vault_marker_puzzle_hash)
            .collect())
    }

    /// What the vault is doing. Whenever it's spent, its newest coin has to be looked up, which is
    /// waited for if that's happening right now.
    pub async fn vault_status(&self) -> Result<VaultStatus, WalletError> {
        let launcher_id = self.launcher_id()?;
        let status = VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await?;

        if status.history.current().is_some() || status.history.is_melted() {
            return Ok(status);
        }

        // If it takes too long, there's no need to keep the user waiting for an error.
        let _guard = timeout(FOLLOW_TIMEOUT, self.vault_follow_lock.lock()).await;

        VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await
    }

    /// Follows the vault to its newest coin, and subscribes to the coins that could still change.
    /// Returns whether anything changed. This does nothing for other kinds of wallets.
    ///
    /// Coins that are already known are checked again from `recheck_from`, or only the ones that a
    /// reorg could reasonably affect if it's `None`.
    ///
    /// A vault that isn't on chain isn't an error, since it could be about to be created, or have
    /// been removed by a reorg. Its history is empty until it is. But a peer that says that a coin
    /// was spent has to know the coin that came after it, unless the vault ended.
    pub async fn follow_vault(
        &self,
        peer: &WalletPeer,
        recheck_from: Option<u32>,
    ) -> Result<bool, WalletError> {
        let Some(launcher_id) = self.kind.launcher_id() else {
            return Ok(false);
        };

        // The initial sync and an update can both get here at the same time.
        let _guard = self.vault_follow_lock.lock().await;

        let before = self.db.vault_history(launcher_id).await?;
        let mut recheck_from = recheck_from;

        for _ in 0..MAX_ROUNDS {
            let history = self.db.vault_history(launcher_id).await?;
            let tip = self
                .recheck_vault(peer, launcher_id, &history, recheck_from)
                .await?;

            // Only the first round needs to look further back.
            recheck_from = None;

            match self.follow_vault_spends(peer, launcher_id, tip).await? {
                // The new coins still have to be subscribed to, which also tells whether they were
                // spent in the meantime.
                Followed::NewCoins | Followed::ChainChanged => {}
                Followed::Nothing => {
                    return Ok(self.db.vault_history(launcher_id).await? != before);
                }
            }
        }

        warn!("The vault kept changing while it was being followed");
        Err(WalletError::PeerMisbehaved)
    }

    /// Checks where the known coins are on chain, and forgets the ones that aren't anymore. Returns
    /// the newest coin that still is, unless there are none.
    async fn recheck_vault(
        &self,
        peer: &WalletPeer,
        launcher_id: Bytes32,
        history: &VaultHistory,
        recheck_from: Option<u32>,
    ) -> Result<Option<CoinState>, WalletError> {
        let newest_height = history
            .tip()
            .and_then(|tip| tip.spent_height.or(tip.created_height))
            .unwrap_or_default();
        let recent_from = newest_height
            .saturating_sub(REORG_BLOCKS)
            .min(recheck_from.unwrap_or(u32::MAX));

        let mut recent = self.db.recent_vault_coin_ids(recent_from).await?;
        if recent.is_empty() {
            recent.push(launcher_id);
        }

        let mut checked = HashSet::new();
        let mut states = HashMap::new();

        for ids in recent.chunks(1000) {
            checked.extend(ids.iter().copied());

            for state in peer
                .subscribe_coins(ids.to_vec(), None, self.genesis_challenge)
                .await?
            {
                states.insert(state.coin.coin_id(), state);
            }
        }

        let mut kept = Vec::new();

        if history.coins.is_empty() {
            kept.extend(
                states
                    .remove(&launcher_id)
                    .filter(|state| state.created_height.is_some()),
            );
        }

        for coin in &history.coins {
            let coin_id = coin.coin.coin_id();
            let known = CoinState::new(coin.coin, coin.spent_height, coin.created_height);

            let state = if !checked.contains(&coin_id) {
                Some(known)
            } else if let Some(state) = states.remove(&coin_id) {
                Some(state)
            } else {
                // A coin that's left out of a reply for several isn't evidence that it's gone.
                peer.fetch_optional_coin(coin_id, self.genesis_challenge)
                    .await?
            };

            let Some(state) = state.filter(|state| state.created_height.is_some()) else {
                break;
            };

            kept.push(state);

            // If it was spent in another way, what came after it could be different too.
            if state.spent_height != known.spent_height {
                break;
            }
        }

        let kept_ids: HashSet<Bytes32> = kept.iter().map(|state| state.coin.coin_id()).collect();

        let mut tx = self.db.tx().await?;

        for coin in &history.coins {
            if !kept_ids.contains(&coin.coin.coin_id()) {
                debug!("Vault coin {} is no longer on chain", coin.coin.coin_id());
                tx.upsert_vault_coin(CoinState::new(coin.coin, None, None), None)
                    .await?;
            }
        }

        for &state in &kept {
            tx.upsert_vault_coin(state, None).await?;
        }

        tx.commit().await?;

        Ok(kept.last().copied())
    }

    async fn follow_vault_spends(
        &self,
        peer: &WalletPeer,
        launcher_id: Bytes32,
        mut tip: Option<CoinState>,
    ) -> Result<Followed, WalletError> {
        let mut followed = Followed::Nothing;

        while let Some(state) = tip
            && let Some(spent_height) = state.spent_height
        {
            let coin_id = state.coin.coin_id();
            let (puzzle_reveal, solution) =
                peer.fetch_puzzle_solution(coin_id, spent_height).await?;
            let spend = parse_vault_coin_spend(
                launcher_id,
                &CoinSpend::new(state.coin, puzzle_reveal, solution),
            )?;

            let Some(child) = spend.child else {
                let mut tx = self.db.tx().await?;
                tx.upsert_vault_coin(state, spend.inner_puzzle_hash).await?;
                tx.set_vault_melted(coin_id, true).await?;
                tx.commit().await?;
                break;
            };

            let child_id = child.coin.coin_id();
            let child_state = peer
                .fetch_optional_coin(child_id, self.genesis_challenge)
                .await?
                .filter(|state| state.created_height.is_some());

            let Some(child_state) = child_state else {
                // Either the chain has just changed, or the peer left out a coin that has to exist.
                let current = peer
                    .fetch_optional_coin(coin_id, self.genesis_challenge)
                    .await?;

                if current.is_some_and(|current| current == state) {
                    warn!(
                        "The peer doesn't have vault coin {child_id}, but has its parent's spend"
                    );
                    return Err(WalletError::PeerMisbehaved);
                }

                return Ok(Followed::ChainChanged);
            };

            let mut tx = self.db.tx().await?;

            let previous = match spend.inner_puzzle_hash {
                Some(inner_puzzle_hash) => tx.vault_layout(inner_puzzle_hash).await?,
                None => None,
            };

            // The launcher may not say what's behind the first coin's puzzle, but it could match
            // something that's already known, such as a recovery kit.
            let inner_puzzle_hash = match child.inner_puzzle_hash {
                Some(inner_puzzle_hash) => Some(inner_puzzle_hash),
                None => tx
                    .vault_config_inner_puzzle_hashes()
                    .await?
                    .into_iter()
                    .find(|&hash| is_vault_puzzle_hash(launcher_id, hash, child.coin.puzzle_hash)),
            };

            tx.upsert_vault_coin(state, spend.inner_puzzle_hash).await?;
            tx.set_vault_melted(coin_id, false).await?;
            tx.upsert_vault_coin(child_state, inner_puzzle_hash).await?;

            if let Some(layout) = &child.layout {
                insert_vault_layout(&mut tx, layout, VaultConfigSource::Memo).await?;
            }

            if let Some(recovery) = child.recovery(previous.as_ref()) {
                tx.upsert_vault_recovery(recovery).await?;
            }

            tx.commit().await?;

            followed = Followed::NewCoins;
            tip = Some(child_state);
        }

        Ok(followed)
    }
}

/// What came of following the vault's spends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Followed {
    /// The newest coin was already known.
    Nothing,
    NewCoins,
    /// A reorg happened in the meantime.
    ChainChanged,
}

/// Saves a layout under the inner puzzle hash that it has, which is returned.
pub async fn insert_vault_layout(
    tx: &mut DatabaseTx<'_>,
    layout: &VaultLayout,
    source: VaultConfigSource,
) -> Result<Bytes32, WalletError> {
    let inner_puzzle_hash = vault_layout_hashes(layout)?.inner_puzzle_hash.into();

    match layout {
        VaultLayout::Active(config) => {
            tx.insert_vault_config(inner_puzzle_hash, config, source)
                .await?;
        }
        VaultLayout::Recovering(config) => {
            let target_inner_puzzle_hash = vault_hashes(&config.target)?.inner_puzzle_hash.into();
            tx.insert_vault_recovery_config(
                inner_puzzle_hash,
                target_inner_puzzle_hash,
                config,
                source,
            )
            .await?;
        }
    }

    Ok(inner_puzzle_hash)
}
