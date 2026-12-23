use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use chia_wallet_sdk::prelude::*;
use futures_util::{StreamExt, stream::FuturesUnordered};
use sage_database::{OfferStatus, PartialOfferRow, UnsyncedCoin};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::{debug, info, warn};

use crate::{
    ChildKind, PartialOfferSpend, PeerState, PuzzleContext, SyncCommand, SyncEvent, Wallet,
    WalletError, WalletPeer, apply_partial_offer_spend, insert_puzzle, parse_partial_offer_spend,
    validate_wallet_coin,
};

#[derive(Debug)]
pub struct PuzzleQueue {
    wallet: Arc<Wallet>,
    batch_size_per_peer: usize,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
    /// The batch that each coin last failed in. Anyone can send a coin that can't be synced, so
    /// others go first, and then the ones that have waited the longest.
    failed: HashMap<Bytes32, u64>,
    batch: u64,
}

impl PuzzleQueue {
    pub fn new(
        wallet: Arc<Wallet>,
        batch_size_per_peer: usize,
        state: Arc<Mutex<PeerState>>,
        sync_sender: mpsc::Sender<SyncEvent>,
        command_sender: mpsc::Sender<SyncCommand>,
    ) -> Self {
        Self {
            wallet,
            batch_size_per_peer,
            state,
            sync_sender,
            command_sender,
            failed: HashMap::new(),
            batch: 0,
        }
    }

    pub async fn start(mut self, delay: Duration) -> Result<(), WalletError> {
        loop {
            Box::pin(self.process_batch()).await?;
            sleep(delay).await;
        }
    }

    async fn process_batch(&mut self) -> Result<(), WalletError> {
        let generation = self.wallet.offer_replay_generation.load(Ordering::Relaxed);
        let (peers, sync_peer) = {
            let state = self.state.lock().await;
            let sync_peer = state
                .sync_peer
                .and_then(|ip| state.peer(ip))
                .map(|info| info.peer.clone());
            (state.peers(), sync_peer)
        };

        if peers.is_empty() {
            return Ok(());
        }

        let limit = peers.len() * self.batch_size_per_peer;

        let coin_states = self.next_coins(limit).await?;

        if coin_states.is_empty() {
            return Ok(());
        }

        info!(
            "Syncing a batch of {} coins from {} peers",
            coin_states.len(),
            peers.len()
        );

        let mut futures = FuturesUnordered::new();
        let mut remaining = coin_states.into_iter();
        let mut sync_slots = self.batch_size_per_peer;

        for peer in peers {
            for _ in 0..self.batch_size_per_peer {
                let Some(row) = remaining.next() else {
                    break;
                };

                let genesis_challenge = self.wallet.genesis_challenge;
                let is_custody_p2_puzzle_hash = self
                    .wallet
                    .db
                    .is_custody_p2_puzzle_hash(row.coin_state.coin.puzzle_hash)
                    .await?;

                // The spend of a partial offer's coin is either a fill or a claw back.
                let partial_offer = if row.is_children_unsynced {
                    self.wallet
                        .db
                        .partial_offer_for_coin(row.coin_state.coin.coin_id())
                        .await?
                } else {
                    None
                };

                // Another connected peer may still have the orphaned spend at
                // exactly this height, even if it agrees about the coin state.
                let peer = if partial_offer.is_some() {
                    let Some(peer) = sync_peer.clone() else {
                        continue;
                    };
                    peer
                } else {
                    peer.clone()
                };
                if Some(peer.socket_addr()) == sync_peer.as_ref().map(WalletPeer::socket_addr) {
                    if sync_slots == 0 {
                        continue;
                    }
                    sync_slots -= 1;
                }
                futures.push(async move {
                    let result = fetch_puzzles(
                        &peer,
                        genesis_challenge,
                        row,
                        is_custody_p2_puzzle_hash,
                        partial_offer,
                    )
                    .await;
                    (peer.socket_addr(), row, result)
                });
            }
        }

        let mut subscriptions = Vec::new();
        let mut send_events = false;
        let mut offer_updates: Vec<(Bytes32, OfferStatus)> = Vec::new();

        while let Some((addr, root, synced_coins)) = futures.next().await {
            let root_id = root.coin_state.coin.coin_id();

            if synced_coins.is_ok() {
                self.failed.remove(&root_id);
            } else {
                self.failed.insert(root_id, self.batch);
            }

            match synced_coins {
                Ok(FetchedPuzzles {
                    synced_coins,
                    partial_offer_spend,
                    are_children_deferred,
                }) => {
                    let mut tx = self.wallet.db.tx().await?;

                    // The write lock orders this check against the replay transaction.
                    // Leave stale lookups for the next batch, even for a same-height fork.
                    if generation != self.wallet.offer_replay_generation.load(Ordering::Relaxed)
                        || !tx.matches_coin_state(root.coin_state).await?
                    {
                        continue;
                    }

                    // This comes before the coins are inserted, since the coin that a fill
                    // recreates is only accepted once the fill is recorded.
                    if let Some((row, spend)) = partial_offer_spend {
                        let status =
                            apply_partial_offer_spend(&mut tx, &row, root.coin_state, spend)
                                .await?;
                        offer_updates.push((row.offer_id, status));
                        send_events = true;
                    }

                    if root.is_children_unsynced && !are_children_deferred {
                        debug!(
                            "Children have been synced for coin {}",
                            root.coin_state.coin.coin_id()
                        );
                        tx.set_children_synced(root.coin_state.coin.coin_id())
                            .await?;
                        send_events = true;
                    }

                    for item in synced_coins {
                        let coin_id = item.coin_state.coin.coin_id();
                        let is_root = root.coin_state.coin.coin_id() == coin_id;

                        // We want to skip children that we already know about
                        if !is_root && tx.is_known_coin(coin_id).await? {
                            debug!("Skipping child coin {coin_id} because it is already known");
                            continue;
                        }

                        let is_custody_p2_puzzle_hash = tx
                            .is_custody_p2_puzzle_hash(item.coin_state.coin.puzzle_hash)
                            .await?;

                        let Some(kind) = item.kind.filter(|_| !is_custody_p2_puzzle_hash) else {
                            // A child at one of our own puzzle hashes isn't in the database yet,
                            // but syncing that puzzle hash delivers it, so it's left for then.
                            if !is_root {
                                continue;
                            }

                            warn!(
                                "Retroactively inserting XCH coin that should have already been synced: {coin_id}"
                            );

                            // This goes through the open transaction, which holds the write lock.
                            tx.update_coin(
                                coin_id,
                                Bytes32::default(),
                                item.coin_state.coin.puzzle_hash,
                            )
                            .await?;
                            send_events = true;
                            continue;
                        };

                        // We don't want to insert child coins that we don't own.
                        let custody_p2_puzzle_hashes = kind.custody_p2_puzzle_hashes();

                        let mut is_relevant = false;

                        for custody_p2_puzzle_hash in custody_p2_puzzle_hashes {
                            if tx.is_custody_p2_puzzle_hash(custody_p2_puzzle_hash).await? {
                                is_relevant = true;
                                break;
                            }
                        }

                        if !is_relevant {
                            if is_root {
                                warn!(
                                    "Deleting unexpected coin {coin_id} because it is not relevant to this wallet"
                                );
                                tx.delete_coin(coin_id).await?;
                                send_events = true;
                            } else {
                                debug!(
                                    "Skipping coin {coin_id} because it is not relevant to this wallet"
                                );
                            }
                            continue;
                        }

                        if is_root {
                            debug!("Synced puzzle for coin {coin_id}");
                        } else {
                            debug!("Found relevant child coin {coin_id} which wasn't synced");
                        }

                        send_events = true;

                        if let Some(height) = item.coin_state.created_height {
                            tx.insert_height(height).await?;
                        }

                        if let Some(height) = item.coin_state.spent_height {
                            tx.insert_height(height).await?;
                        }

                        tx.insert_coin(item.coin_state).await?;

                        let is_inserted = validate_wallet_coin(&mut tx, coin_id, &kind).await?
                            && insert_puzzle(
                                &mut tx,
                                item.coin_state,
                                kind.clone(),
                                item.context.clone(),
                                None,
                            )
                            .await?;

                        if is_inserted {
                            if kind.subscribe()
                                && (item.coin_state.spent_height.is_none()
                                    || !matches!(kind, ChildKind::PartialOffer { .. }))
                            {
                                subscriptions.push(coin_id);
                            }

                            if let PuzzleContext::Option(context) = item.context {
                                subscriptions.push(context.underlying.coin.coin_id());
                            }
                        }
                    }

                    tx.commit().await?;
                }
                Err(error) => {
                    debug!(
                        "Failed to sync {} from peer {}: {}",
                        root.coin_state.coin.coin_id(),
                        addr,
                        error
                    );

                    if error.is_peer_fault() {
                        self.state.lock().await.ban(
                            addr.ip(),
                            Duration::from_mins(5),
                            "failed puzzle lookup",
                        );
                    }
                }
            }
        }

        if send_events {
            self.command_sender
                .send(SyncCommand::SubscribeCoins {
                    coin_ids: subscriptions,
                })
                .await
                .ok();

            self.sync_sender
                .send(SyncEvent::PuzzleBatchSynced)
                .await
                .ok();
        }

        for (offer_id, status) in offer_updates {
            self.sync_sender
                .send(SyncEvent::OfferUpdated { offer_id, status })
                .await
                .ok();
        }

        Ok(())
    }

    async fn next_coins(&mut self, limit: usize) -> Result<Vec<UnsyncedCoin>, WalletError> {
        let count = limit.saturating_add(self.failed.len());
        let mut coins = self.wallet.db.unsynced_coins(count).await?;

        // If these are all of them, the rest of the ones that failed aren't there anymore.
        if coins.len() < count {
            let coin_ids: HashSet<Bytes32> = coins
                .iter()
                .map(|row| row.coin_state.coin.coin_id())
                .collect();
            self.failed.retain(|coin_id, _| coin_ids.contains(coin_id));
        }

        coins.sort_by_key(|row| self.failed.get(&row.coin_state.coin.coin_id()).copied());
        coins.truncate(limit);
        self.batch += 1;

        Ok(coins)
    }
}

#[derive(Debug, Clone)]
struct FetchedPuzzles {
    synced_coins: Vec<SyncedCoin>,
    /// What the spend of the coin did to the partial offer that the coin belongs to.
    partial_offer_spend: Option<(PartialOfferRow, PartialOfferSpend)>,
    /// Whether the coin's children are left for the next batch. The spend of a partial offer
    /// coin can only be understood once the offer is saved, which happens as the coin's own
    /// puzzle is synced.
    are_children_deferred: bool,
}

#[derive(Debug, Clone)]
struct SyncedCoin {
    coin_state: CoinState,
    kind: Option<ChildKind>,
    context: PuzzleContext,
}

async fn fetch_puzzles(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    unsynced_coin: UnsyncedCoin,
    is_custody_p2_puzzle_hash: bool,
    partial_offer: Option<PartialOfferRow>,
) -> Result<FetchedPuzzles, WalletError> {
    let coin = unsynced_coin.coin_state.coin;

    let mut synced_coins = Vec::new();
    let mut partial_offer_spend = None;
    let mut are_children_deferred = false;

    if unsynced_coin.is_asset_unsynced {
        let parent_spend = if is_custody_p2_puzzle_hash {
            None
        } else {
            peer.fetch_optional_coin_spend(coin.parent_coin_info, genesis_challenge)
                .await?
        };

        if let Some(parent_spend) = parent_spend {
            let kind = ChildKind::from_parent(
                parent_spend.coin,
                &parent_spend.puzzle_reveal,
                &parent_spend.solution,
                coin,
            )?;

            let context = PuzzleContext::fetch(peer, genesis_challenge, &kind).await?;

            are_children_deferred =
                partial_offer.is_none() && matches!(kind, ChildKind::PartialOffer { .. });

            synced_coins.push(SyncedCoin {
                coin_state: unsynced_coin.coin_state,
                kind: Some(kind),
                context,
            });
        } else {
            synced_coins.push(SyncedCoin {
                coin_state: unsynced_coin.coin_state,
                kind: None,
                context: PuzzleContext::None,
            });
        }
    }

    if unsynced_coin.is_children_unsynced
        && !are_children_deferred
        && let Some(spent_height) = unsynced_coin.coin_state.spent_height
    {
        let (puzzle_reveal, solution) = peer
            .fetch_puzzle_solution(coin.coin_id(), spent_height)
            .await?;

        let mut children = ChildKind::parse_children(coin, &puzzle_reveal, &solution)?;

        if let Some(row) = partial_offer {
            let spend = parse_partial_offer_spend(coin, &puzzle_reveal, &solution, &row)?;

            // The coin that a fill recreates isn't hinted to the maker, so it's only found here.
            if let PartialOfferSpend::Fill {
                info,
                child: Some(child),
                ..
            } = &spend
            {
                let kind = ChildKind::PartialOffer {
                    cat: child
                        .cat()
                        .and_then(|cat| Some((cat.info, cat.lineage_proof?))),
                    p2_puzzle_hash: info.p2_puzzle_hash(),
                    maker_puzzle_hash: info.maker_puzzle_hash,
                    requested_asset: info.requested_asset,
                    info: Some(*info),
                    published: None,
                };

                children.retain(|(coin, _)| *coin != child.coin);
                children.push((child.coin, kind));
            }

            partial_offer_spend = Some((row, spend));
        }

        let coin_states = peer
            .fetch_coins(
                children.iter().map(|(child, _)| child.coin_id()).collect(),
                genesis_challenge,
            )
            .await?;

        // The coin that a fill recreates holds the rest of the offer's funds, and nothing else
        // leads the wallet to it. So the fill isn't recorded until the coin can be saved with it.
        if let Some((_, spend)) = &partial_offer_spend {
            spend.require_recreated_coin(&coin_states)?;
        }

        for (child_coin, kind) in children {
            let Some(&coin_state) = coin_states
                .iter()
                .find(|coin_state| coin_state.coin.coin_id() == child_coin.coin_id())
            else {
                continue;
            };

            let context = PuzzleContext::fetch(peer, genesis_challenge, &kind).await?;

            synced_coins.push(SyncedCoin {
                coin_state,
                kind: Some(kind),
                context,
            });
        }
    }

    Ok(FetchedPuzzles {
        synced_coins,
        partial_offer_spend,
        are_children_deferred,
    })
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::signer::AggSigConstants;
    use test_log::test;

    use crate::{WalletKind, test_databases};

    use super::*;

    /// Coins that can't be synced don't keep others from being synced, and take turns.
    #[test(tokio::test)]
    async fn test_coins_that_failed_go_last() -> anyhow::Result<()> {
        let (_folder, _pool, db, shared_db) = test_databases().await?;
        let genesis_challenge = TESTNET11_CONSTANTS.genesis_challenge;
        let wallet = Wallet::new(
            db.clone(),
            shared_db,
            0,
            WalletKind::Watch,
            genesis_challenge,
            AggSigConstants::new(genesis_challenge),
            None,
        );
        let mut queue = PuzzleQueue::new(
            Arc::new(wallet),
            1,
            Arc::default(),
            mpsc::channel(1).0,
            mpsc::channel(1).0,
        );

        let coins: Vec<Coin> = (1..=4)
            .map(|amount| Coin::new(Bytes32::new([1; 32]), Bytes32::new([2; 32]), amount))
            .collect();

        let mut tx = db.tx().await?;
        tx.insert_height(1).await?;
        for &coin in &coins {
            tx.insert_coin(CoinState::new(coin, None, Some(1))).await?;
        }
        tx.commit().await?;

        let mut synced = Vec::new();

        for _ in 0..4 {
            for row in queue.next_coins(2).await? {
                let coin = row.coin_state.coin;
                queue.failed.insert(coin.coin_id(), queue.batch);
                synced.push(coin);
            }
        }

        assert_eq!(synced, [coins.clone(), coins].concat());

        Ok(())
    }
}
