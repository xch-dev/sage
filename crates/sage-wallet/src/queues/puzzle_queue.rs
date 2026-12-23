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
    /// The batch that each coin last failed in. Others go first,
    /// and then the ones that have waited the longest.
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

        while let Some((addr, root, fetched)) = futures.next().await {
            let root_id = root.coin_state.coin.coin_id();

            let result = match fetched {
                Ok(fetched) => self
                    .save_coins(generation, root, fetched)
                    .await
                    .inspect_err(|error| warn!("Failed to save {root_id}: {error}")),
                Err(error) => Err(error),
            };

            if result.is_ok() {
                self.failed.remove(&root_id);
            } else {
                self.failed.insert(root_id, self.batch);
            }

            match result {
                Ok(saved) => {
                    send_events |= saved.has_changed;
                    subscriptions.extend(saved.subscriptions);
                    offer_updates.extend(saved.offer_update);
                }
                Err(error) => {
                    debug!("Failed to sync {} from peer {}: {}", root_id, addr, error);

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

    /// Saves what was found out about a coin, or nothing at all if any of it can't be.
    async fn save_coins(
        &self,
        generation: u64,
        root: UnsyncedCoin,
        fetched: FetchedPuzzles,
    ) -> Result<SavedCoins, WalletError> {
        let FetchedPuzzles {
            synced_coins,
            partial_offer_spend,
            are_children_deferred,
        } = fetched;
        let mut saved = SavedCoins::default();
        let mut tx = self.wallet.db.tx().await?;

        // The write lock orders this check against the replay transaction.
        // Leave stale lookups for the next batch, even for a same-height fork.
        if generation != self.wallet.offer_replay_generation.load(Ordering::Relaxed)
            || !tx.matches_coin_state(root.coin_state).await?
        {
            return Ok(SavedCoins::default());
        }

        // This comes before the coins are inserted, since the coin that a fill
        // recreates is only accepted once the fill is recorded.
        if let Some((row, spend)) = partial_offer_spend {
            let status = apply_partial_offer_spend(&mut tx, &row, root.coin_state, spend).await?;
            saved.offer_update = Some((row.offer_id, status));
            saved.has_changed = true;
        }

        if root.is_children_unsynced && !are_children_deferred {
            debug!(
                "Children have been synced for coin {}",
                root.coin_state.coin.coin_id()
            );
            tx.set_children_synced(root.coin_state.coin.coin_id())
                .await?;
            saved.has_changed = true;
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
                saved.has_changed = true;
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
                    saved.has_changed = true;
                } else {
                    debug!("Skipping coin {coin_id} because it is not relevant to this wallet");
                }
                continue;
            }

            if is_root {
                debug!("Synced puzzle for coin {coin_id}");
            } else {
                debug!("Found relevant child coin {coin_id} which wasn't synced");
            }

            saved.has_changed = true;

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
                    saved.subscriptions.push(coin_id);
                }

                if let PuzzleContext::Option(context) = item.context {
                    saved.subscriptions.push(context.underlying.coin.coin_id());
                }
            }
        }

        tx.commit().await?;

        Ok(saved)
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

/// What to do once a coin has been saved.
#[derive(Debug, Default)]
struct SavedCoins {
    subscriptions: Vec<Bytes32>,
    offer_update: Option<(Bytes32, OfferStatus)>,
    has_changed: bool,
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
    use std::time::Duration;

    use chia_wallet_sdk::{
        chia::puzzle_types::nft::NftMetadata,
        driver::{HashedPtr, Launcher, NftMint, OptionLauncher, OptionLauncherInfo, OptionType},
        prelude::*,
        test::{BlsPair, sign_transaction},
    };
    use sage_database::{NftFilter, NftSortMode};
    use test_log::test;
    use tokio::time::{sleep, timeout};

    use crate::TestWallet;

    fn payer() -> BlsPair {
        BlsPair::new(1000)
    }

    fn payer_layer() -> StandardLayer {
        StandardLayer::new(payer().pk)
    }

    /// Makes a coin which belongs to somebody else.
    async fn payer_coin(alice: &TestWallet, amount: u64) -> Coin {
        let puzzle_hash = payer_layer().tree_hash().into();
        alice.sim.lock().await.new_coin(puzzle_hash, amount)
    }

    async fn push(alice: &TestWallet, coin_spends: Vec<CoinSpend>) -> anyhow::Result<()> {
        let signature = sign_transaction(&coin_spends, &[payer().sk])?;
        let ack = alice
            .peer
            .send_transaction(SpendBundle::new(coin_spends, signature))
            .await?;
        anyhow::ensure!(ack.status == 1, "transaction failed: {:?}", ack.error);
        Ok(())
    }

    async fn send_did(
        alice: &TestWallet,
        num_verifications_required: u64,
    ) -> anyhow::Result<Bytes32> {
        let layer = payer_layer();
        let coin = payer_coin(alice, 1).await;
        let mut ctx = SpendContext::new();
        let (create, did) = Launcher::new(coin.coin_id(), 1).create_did(
            &mut ctx,
            None,
            num_verifications_required,
            HashedPtr::NIL,
            &layer,
        )?;
        layer.spend(&mut ctx, coin, create)?;
        let _did = did.transfer(&mut ctx, &layer, alice.puzzle_hash, Conditions::new())?;
        push(alice, ctx.take()).await?;
        Ok(did.info.launcher_id)
    }

    async fn send_nft(alice: &TestWallet, metadata: NftMetadata) -> anyhow::Result<Bytes32> {
        let layer = payer_layer();
        let coin = payer_coin(alice, 1).await;
        let mut ctx = SpendContext::new();
        let metadata = ctx.alloc_hashed(&metadata)?;
        let mint = NftMint::new(metadata, alice.puzzle_hash, 0, None);
        let (mint_nft, nft) = Launcher::new(coin.coin_id(), 1).mint_nft(&mut ctx, &mint)?;
        layer.spend(&mut ctx, coin, mint_nft)?;
        push(alice, ctx.take()).await?;
        Ok(nft.info.launcher_id)
    }

    async fn send_option(alice: &TestWallet, seconds: u64) -> anyhow::Result<Bytes32> {
        let layer = payer_layer();
        let coin = payer_coin(alice, 1).await;
        let underlying_parent = payer_coin(alice, 500).await;
        let mut ctx = SpendContext::new();
        let launcher = OptionLauncher::new(
            &mut ctx,
            coin.coin_id(),
            OptionLauncherInfo::new(
                layer.tree_hash().into(),
                alice.puzzle_hash,
                seconds,
                500,
                OptionType::Xch { amount: 5 },
            ),
            1,
        )?;
        let p2_puzzle_hash = launcher.p2_puzzle_hash();
        layer.spend(
            &mut ctx,
            underlying_parent,
            Conditions::new().create_coin(p2_puzzle_hash, 500, Memos::None),
        )?;
        let underlying = Coin::new(underlying_parent.coin_id(), p2_puzzle_hash, 500);
        let (mint, option) = launcher
            .with_underlying(underlying.coin_id())
            .mint(&mut ctx)?;
        layer.spend(&mut ctx, coin, mint)?;
        push(alice, ctx.take()).await?;
        Ok(option.info.launcher_id)
    }

    /// Waits until the puzzle queue has nothing left to do.
    async fn wait_until_synced(alice: &TestWallet) -> anyhow::Result<()> {
        timeout(Duration::from_secs(10), async {
            while !alice.wallet.db.unsynced_coins(100).await?.is_empty() {
                sleep(Duration::from_millis(50)).await;
            }
            anyhow::Ok(())
        })
        .await?
    }

    async fn wait_for_did(alice: &TestWallet, launcher_id: Bytes32) -> anyhow::Result<()> {
        timeout(Duration::from_secs(10), async {
            while alice.wallet.db.did(launcher_id).await?.is_none() {
                sleep(Duration::from_millis(50)).await;
            }
            anyhow::Ok(())
        })
        .await?
    }

    /// Coins that can't be saved are tried again later, without holding up the ones after them.
    #[test(tokio::test)]
    async fn test_failed_coins_do_not_block_others() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;

        sqlx::raw_sql(
            "
            CREATE TRIGGER reject_dids BEFORE INSERT ON dids
            WHEN NEW.num_verifications_required = 7
            BEGIN SELECT RAISE(ABORT, 'rejected'); END;
            CREATE TRIGGER reject_last_did BEFORE INSERT ON dids
            WHEN NEW.num_verifications_required = 8
            BEGIN SELECT RAISE(ABORT, 'rejected'); END
            ",
        )
        .execute(&alice.pool)
        .await?;

        // This is more than fits in a batch.
        let mut rejected = Vec::new();
        for _ in 0..12 {
            rejected.push(send_did(&alice, 7).await?);
        }
        let last = send_did(&alice, 8).await?;
        let accepted = send_did(&alice, 1).await?;

        wait_for_did(&alice, accepted).await?;

        // Failing before doesn't keep a coin from being tried again, however many others fail.
        sqlx::raw_sql("DROP TRIGGER reject_last_did")
            .execute(&alice.pool)
            .await?;
        wait_for_did(&alice, last).await?;
        for &launcher_id in &rejected {
            assert!(alice.wallet.db.did(launcher_id).await?.is_none());
        }

        // Once they can be saved, they are.
        sqlx::raw_sql("DROP TRIGGER reject_dids")
            .execute(&alice.pool)
            .await?;
        for launcher_id in rejected {
            wait_for_did(&alice, launcher_id).await?;
        }
        wait_until_synced(&alice).await?;

        Ok(())
    }

    /// The database can't store when this one expires.
    #[test(tokio::test)]
    async fn test_option_with_distant_expiration() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;

        let unsupported = send_option(&alice, u64::MAX).await?;
        let supported = send_option(&alice, i64::MAX as u64).await?;
        let did = send_did(&alice, 1).await?;

        wait_for_did(&alice, did).await?;
        wait_until_synced(&alice).await?;

        assert!(alice.wallet.db.option(unsupported).await?.is_none());
        assert!(alice.wallet.db.option(supported).await?.is_some());

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_did_with_many_verifications() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;

        let launcher_id = send_did(&alice, u64::MAX).await?;
        wait_for_did(&alice, launcher_id).await?;

        let did = alice
            .wallet
            .db
            .did(launcher_id)
            .await?
            .expect("missing DID");
        assert_eq!(did.info.num_verifications_required, u64::MAX);
        let dids = alice.wallet.db.owned_dids().await?;
        assert_eq!(dids[0].did_info.num_verifications_required, u64::MAX);

        // The number is part of the puzzle, so the DID can only be spent if it's exactly the same.
        let coin_spends = alice
            .wallet
            .transfer_dids(vec![launcher_id], Bytes32::new([9; 32]), 0, None)
            .await?;
        alice.transact(coin_spends).await?;

        timeout(Duration::from_secs(10), async {
            while alice.wallet.db.did(launcher_id).await?.is_some() {
                sleep(Duration::from_millis(50)).await;
            }
            anyhow::Ok(())
        })
        .await?
    }

    #[test(tokio::test)]
    async fn test_nft_with_large_edition() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;

        let launcher_id = send_nft(
            &alice,
            NftMetadata {
                edition_number: u64::MAX,
                edition_total: u64::MAX,
                ..Default::default()
            },
        )
        .await?;
        let did = send_did(&alice, 1).await?;

        wait_for_did(&alice, did).await?;
        wait_until_synced(&alice).await?;

        assert!(alice.wallet.db.nft(launcher_id).await?.is_some());
        let row = alice.wallet.db.wallet_nft(launcher_id).await?;
        assert_eq!(
            row.expect("missing NFT").nft_info.edition_number,
            Some(u64::MAX)
        );
        let (nfts, _) = alice
            .wallet
            .db
            .owned_nfts(NftFilter::default(), NftSortMode::Name, true, 10, 0)
            .await?;
        assert_eq!(nfts[0].nft_info.edition_number, Some(u64::MAX));

        Ok(())
    }
}
