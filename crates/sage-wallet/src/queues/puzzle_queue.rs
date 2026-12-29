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
        let mut ignored_tokens = Vec::new();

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
                    ignored_tokens.extend(saved.ignored_tokens);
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

        for (asset_id, was_held) in ignored_tokens {
            self.sync_sender
                .send(SyncEvent::RevocableTokenIgnored { asset_id, was_held })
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

            let is_valid = validate_wallet_coin(&mut tx, coin_id, &kind).await?;

            if is_valid
                && let Some(info) = kind.cat_info()
                && let Some(existing) = tx.existing_hidden_puzzle_hash(info.asset_id).await?
                && existing != info.hidden_puzzle_hash
            {
                let was_held = info.hidden_puzzle_hash.is_none();
                saved.ignored_tokens.push((info.asset_id, was_held));
            }

            let is_inserted = is_valid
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
    /// See [`SyncEvent::RevocableTokenIgnored`].
    ignored_tokens: Vec<(Bytes32, bool)>,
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
            let height = unsynced_coin
                .coin_state
                .created_height
                .filter(|_| !peer.is_pending_spend(coin.parent_coin_info));
            let kind = ChildKind::from_parent_with_flags(
                parent_spend.coin,
                &parent_spend.puzzle_reveal,
                &parent_spend.solution,
                coin,
                peer.replay_flags(genesis_challenge, height).await?,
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
            // A farming reward has no parent, but a peer that doesn't have the coin either just
            // hasn't caught up yet.
            if !is_custody_p2_puzzle_hash {
                peer.fetch_coin(coin.coin_id(), genesis_challenge).await?;
            }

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

        let height = (!peer.is_pending_spend(coin.coin_id())).then_some(spent_height);
        let mut children = ChildKind::parse_children_with_flags(
            coin,
            &puzzle_reveal,
            &solution,
            peer.replay_flags(genesis_challenge, height).await?,
        )?;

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
    use std::{collections::HashMap, time::Duration};

    use chia_wallet_sdk::{
        chia::puzzle_types::{
            EveProof, LineageProof, Proof, nft::NftMetadata, singleton::SingletonSolution,
        },
        driver::{
            HashedPtr, InnerPuzzleSpend, Launcher, MipsSpend, NftMint, OptionMetadata, OptionType,
            OptionUnderlying, P2OneOfManyLayer, SingletonInfo, SingletonLayer,
        },
        prelude::*,
        test::{BlsPair, sign_transaction},
        types::puzzles::{P2OneOfManySolution, SingletonMember, SingletonMemberSolution},
    };
    use sage_database::{
        Asset, AssetKind, NftFilter, NftSortMode, OptionCoinInfo, OptionFilter, OptionSortMode,
        UnsyncedCoin,
    };
    use test_log::test;
    use tokio::time::{sleep, timeout};

    use super::fetch_puzzles;
    use crate::{SyncEvent, TestWallet, WalletPeer};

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
        let strike = OptionType::Xch { amount: 5 };
        let sent = send_option_with(alice, seconds, strike, strike, Backing::Xch).await?;
        Ok(sent.option.info.launcher_id)
    }

    /// The coin that an option points at.
    #[derive(Debug, Clone, Copy)]
    enum Backing {
        /// XCH that's locked for the option.
        Xch,
        /// A CAT that's locked for the option.
        Cat,
        /// A CAT that somebody else can spend.
        UnlockedCat,
        /// A coin that has nothing to do with the option.
        Other(Coin),
        /// XCH that was locked for the option, but was taken back before it became one.
        TakenBack,
    }

    struct SentOption {
        option: OptionContract,
        /// What's needed to exercise the option.
        underlying: OptionUnderlying,
        underlying_coin: Coin,
        underlying_p2_puzzle_hash: Bytes32,
    }

    /// Sends an option for 500 of something to Alice, which says that its strike is `claimed`.
    async fn send_option_with(
        alice: &TestWallet,
        seconds: u64,
        strike: OptionType,
        claimed: OptionType,
        backing: Backing,
    ) -> anyhow::Result<SentOption> {
        let layer = payer_layer();
        let own: Bytes32 = layer.tree_hash().into();
        let coin = payer_coin(alice, 1).await;
        let mut ctx = SpendContext::new();

        let launcher = Launcher::with_memos(coin.coin_id(), 1, ctx.hint(own)?);
        let launcher_coin = launcher.coin();
        let launcher_id = launcher_coin.coin_id();
        let underlying = OptionUnderlying::new(launcher_id, own, seconds, 500, strike);
        let locked: Bytes32 = underlying.tree_hash().into();

        let underlying_coin = match backing {
            Backing::Xch | Backing::TakenBack => {
                let parent = payer_coin(alice, 500).await;
                let conditions = Conditions::new().create_coin(locked, 500, Memos::None);
                layer.spend(&mut ctx, parent, conditions)?;
                Coin::new(parent.coin_id(), locked, 500)
            }
            Backing::Cat | Backing::UnlockedCat => {
                let is_locked = matches!(backing, Backing::Cat);
                let puzzle_hash = if is_locked { locked } else { own };
                let parent = payer_coin(alice, 500).await;
                let hint = ctx.hint(puzzle_hash)?;
                let (issue, cats) = Cat::single_issuance(
                    &mut ctx,
                    parent.coin_id(),
                    None,
                    500,
                    Conditions::new().create_coin(puzzle_hash, 500, hint),
                )?;
                layer.spend(&mut ctx, parent, issue)?;
                cats[0].coin
            }
            Backing::Other(coin) => coin,
        };

        if matches!(backing, Backing::TakenBack) {
            let option = take_back(&mut ctx, launcher, coin, &underlying, underlying_coin)?;
            let option = option.transfer(&mut ctx, &layer, alice.puzzle_hash, Conditions::new())?;
            push(alice, ctx.take()).await?;

            return Ok(SentOption {
                option,
                underlying,
                underlying_coin,
                underlying_p2_puzzle_hash: locked,
            });
        }

        let hint = ctx.hint(alice.puzzle_hash)?;
        let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1, hint);
        let eve_spend = ctx.delegated_spend(conditions)?;
        let eve_info = OptionInfo::new(
            launcher_id,
            underlying_coin.coin_id(),
            underlying.delegated_puzzle().tree_hash().into(),
            ctx.tree_hash(eve_spend.puzzle).into(),
        );
        let (launch, eve_coin) = launcher.spend(
            &mut ctx,
            eve_info.inner_puzzle_hash().into(),
            OptionMetadata::new(seconds, claimed),
        )?;
        layer.spend(&mut ctx, coin, launch)?;

        let proof = Proof::Eve(EveProof {
            parent_parent_coin_info: launcher_coin.parent_coin_info,
            parent_amount: launcher_coin.amount,
        });
        let eve = OptionContract::new(eve_coin, proof, eve_info);
        eve.spend(&mut ctx, eve_spend)?;
        push(alice, ctx.take()).await?;

        Ok(SentOption {
            option: eve.child(alice.puzzle_hash, 1),
            underlying,
            underlying_coin,
            underlying_p2_puzzle_hash: match backing {
                Backing::Xch | Backing::Cat | Backing::TakenBack => locked,
                Backing::UnlockedCat => own,
                Backing::Other(coin) => coin.puzzle_hash,
            },
        })
    }

    /// Launches a singleton that spends the underlying coin, and only then becomes the option.
    fn take_back(
        ctx: &mut SpendContext,
        launcher: Launcher,
        coin: Coin,
        underlying: &OptionUnderlying,
        underlying_coin: Coin,
    ) -> anyhow::Result<OptionContract> {
        let layer = payer_layer();
        let own: Bytes32 = layer.tree_hash().into();
        let launcher_id = underlying.launcher_id;
        let info = OptionInfo::new(
            launcher_id,
            underlying_coin.coin_id(),
            underlying.delegated_puzzle().tree_hash().into(),
            own,
        );

        let taken = ctx.delegated_spend(Conditions::new().create_coin(own, 500, Memos::None))?;
        let taken_hash = ctx.tree_hash(taken.puzzle);
        let receiver = ctx.alloc(&underlying_coin.coin_id())?;
        let eve_inner = ctx.delegated_spend(
            Conditions::new()
                .send_message(23, taken_hash.to_vec().into(), vec![receiver])
                .create_coin(info.inner_puzzle_hash().into(), 1, Memos::None),
        )?;
        let eve_inner_hash: Bytes32 = ctx.tree_hash(eve_inner.puzzle).into();

        let launcher_coin = launcher.coin();
        let metadata = OptionMetadata::new(underlying.seconds, underlying.strike_type);
        let (launch, eve_coin) = launcher.spend(ctx, eve_inner_hash, metadata)?;
        layer.spend(ctx, coin, launch)?;
        let eve_spend = SingletonLayer::new(launcher_id, eve_inner.puzzle).construct_spend(
            ctx,
            SingletonSolution {
                lineage_proof: Proof::Eve(EveProof {
                    parent_parent_coin_info: launcher_coin.parent_coin_info,
                    parent_amount: launcher_coin.amount,
                }),
                amount: 1,
                inner_solution: eve_inner.solution,
            },
        )?;
        ctx.spend(eve_coin, eve_spend)?;

        let member_puzzle = ctx.curry(SingletonMember::new(launcher_id))?;
        let member_solution = ctx.alloc(&SingletonMemberSolution::new(eve_inner_hash, 1))?;
        let path_hash = underlying.exercise_path_hash();
        let mut mips = MipsSpend::new(taken);
        mips.members.insert(
            path_hash.into(),
            InnerPuzzleSpend::new(0, Vec::new(), Spend::new(member_puzzle, member_solution)),
        );
        let path = mips.spend(ctx, path_hash.into())?;
        let merkle_tree = underlying.merkle_tree();
        let merkle_proof = merkle_tree.proof(path_hash).expect("no such path");
        let spend = P2OneOfManyLayer::new(merkle_tree.root()).construct_spend(
            ctx,
            P2OneOfManySolution::new(merkle_proof, path.puzzle, path.solution),
        )?;
        ctx.spend(underlying_coin, spend)?;

        let proof = Proof::Lineage(LineageProof {
            parent_parent_coin_info: launcher_id,
            parent_inner_puzzle_hash: eve_inner_hash,
            parent_amount: 1,
        });
        let option_coin = Coin::new(eve_coin.coin_id(), info.puzzle_hash().into(), 1);
        Ok(OptionContract::new(option_coin, proof, info))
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

    const EXPIRATION: u64 = 1 << 40;
    const TOKEN: Bytes32 = Bytes32::new([6; 32]);

    /// An option is only worth something if its underlying coin can't be spent without it, and if
    /// it can be exercised for what it says.
    #[test(tokio::test)]
    async fn test_only_backed_options_are_saved() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;
        let own_coin = alice.wallet.db.selectable_xch_coins().await?[0];
        let peer = alice.state.lock().await.acquire_peer().expect("no peer");
        let strike = OptionType::Xch { amount: 5 };
        let asset_id = Bytes32::new([7; 32]);

        let cat = |asset_id| OptionType::Cat {
            asset_id,
            amount: 5,
        };
        let nonexistent = cat(Bytes32::default());

        for (strike, claimed, backing) in [
            (strike, strike, Backing::UnlockedCat),
            (strike, strike, Backing::Other(own_coin)),
            (strike, strike, Backing::TakenBack),
            (strike, OptionType::Xch { amount: 4 }, Backing::Xch),
            (strike, cat(asset_id), Backing::Cat),
            (nonexistent, nonexistent, Backing::Cat),
        ] {
            let sent = send_option_with(&alice, EXPIRATION, strike, claimed, backing).await?;
            let launcher_id = sent.option.info.launcher_id;
            wait_for_did(&alice, send_did(&alice, 1).await?).await?;
            wait_until_synced(&alice).await?;

            let db = &alice.wallet.db;
            assert!(db.option(launcher_id).await?.is_none(), "{backing:?}");
            assert!(db.option_assets(launcher_id).await?.is_none());
            assert!(db.offer_option_info(launcher_id).await?.is_none());

            // The same goes for looking it up, such as for an offer.
            let info = alice
                .wallet
                .fetch_offer_option_info(Some(&peer), launcher_id)
                .await?;
            assert!(info.is_none(), "{backing:?}");
            assert!(db.option_assets(launcher_id).await?.is_none());

            // Whatever an option points at, the wallet's own coins aren't forgotten.
            assert_eq!(db.xch_balance().await?, 1000);
        }

        for backing in [Backing::Xch, Backing::Cat] {
            let sent = send_option_with(&alice, EXPIRATION, strike, strike, backing).await?;
            wait_for_did(&alice, send_did(&alice, 1).await?).await?;
            wait_until_synced(&alice).await?;
            assert_is_saved(&alice, &sent).await?;
        }

        Ok(())
    }

    /// Checks that the wallet has everything it needs to exercise the option.
    async fn assert_is_saved(alice: &TestWallet, sent: &SentOption) -> anyhow::Result<()> {
        let db = &alice.wallet.db;
        let launcher_id = sent.option.info.launcher_id;
        assert_eq!(db.option(launcher_id).await?, Some(sent.option));
        assert_eq!(
            db.option_underlying(launcher_id).await?,
            Some(sent.underlying)
        );

        let hidden_puzzle_hash = match sent.underlying.strike_type {
            OptionType::RevocableCat {
                hidden_puzzle_hash, ..
            } => Some(hidden_puzzle_hash),
            _ => None,
        };
        let row = db.wallet_option(launcher_id).await?.expect("no option");
        assert_eq!(row.strike_asset.hidden_puzzle_hash, hidden_puzzle_hash);
        assert_eq!(row.underlying_coin_id, sent.underlying_coin.coin_id());

        let row = db.option_assets(launcher_id).await?.expect("no assets");
        assert_eq!(row.strike_asset.hidden_puzzle_hash, hidden_puzzle_hash);
        assert_eq!(row.strike_amount, sent.underlying.strike_type.amount());
        assert_eq!(row.underlying_amount, 500);

        let (rows, _) = db
            .owned_options(
                100,
                0,
                OptionSortMode::Name,
                true,
                None,
                true,
                OptionFilter::All,
            )
            .await?;
        let row = rows
            .iter()
            .find(|row| row.asset.hash == launcher_id)
            .expect("the option isn't listed");
        assert_eq!(row.strike_asset.hidden_puzzle_hash, hidden_puzzle_hash);

        Ok(())
    }

    /// The option says whether its strike is paid in a revocable CAT, which isn't necessarily what
    /// the wallet knows about the CAT. An option can't change that either.
    #[test(tokio::test)]
    async fn test_option_with_revocable_strike() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let asset_id = Bytes32::new([7; 32]);

        for hidden_puzzle_hash in [Bytes32::new([8; 32]), Bytes32::new([9; 32])] {
            let strike = OptionType::RevocableCat {
                asset_id,
                hidden_puzzle_hash,
                amount: 5,
            };
            let sent = send_option_with(&alice, EXPIRATION, strike, strike, Backing::Cat).await?;
            wait_for_did(&alice, send_did(&alice, 1).await?).await?;
            wait_until_synced(&alice).await?;
            assert_is_saved(&alice, &sent).await?;

            let asset = alice.wallet.db.asset(asset_id).await?.expect("no asset");
            assert_eq!(asset.hidden_puzzle_hash, None);
        }

        Ok(())
    }

    /// Anyone can name any asset in an option, before the wallet knows what it really is.
    #[test(tokio::test)]
    async fn test_option_does_not_decide_the_kind_of_an_asset() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1).await?;
        let coin = payer_coin(&alice, 1).await;
        let nft_id = Launcher::new(coin.coin_id(), 1).coin().coin_id();
        let strike = OptionType::Cat {
            asset_id: nft_id,
            amount: 5,
        };

        let sent = send_option_with(&alice, EXPIRATION, strike, strike, Backing::Xch).await?;
        wait_for_did(&alice, send_did(&alice, 1).await?).await?;
        wait_until_synced(&alice).await?;
        assert_is_saved(&alice, &sent).await?;

        let layer = payer_layer();
        let mut ctx = SpendContext::new();
        let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
        let mint = NftMint::new(metadata, alice.puzzle_hash, 0, None);
        let (mint_nft, _nft) = Launcher::new(coin.coin_id(), 1).mint_nft(&mut ctx, &mint)?;
        layer.spend(&mut ctx, coin, mint_nft)?;
        push(&alice, ctx.take()).await?;
        wait_for_did(&alice, send_did(&alice, 1).await?).await?;
        wait_until_synced(&alice).await?;

        let db = &alice.wallet.db;
        let asset = db.asset(nft_id).await?.expect("no asset");
        assert_eq!((asset.kind, asset.precision), (AssetKind::Nft, 1));
        let coin_spends = alice
            .wallet
            .transfer_nfts(vec![nft_id], alice.puzzle_hash, 0, None)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        // Now that it's known, it can't be the strike of an option.
        let sent = send_option_with(&alice, EXPIRATION, strike, strike, Backing::Xch).await?;
        wait_for_did(&alice, send_did(&alice, 1).await?).await?;
        wait_until_synced(&alice).await?;
        let launcher_id = sent.option.info.launcher_id;
        assert!(alice.wallet.db.option(launcher_id).await?.is_none());

        // An offer can say that a CAT is an NFT, but that doesn't make the option invalid.
        let asset_id = Bytes32::new([5; 32]);
        let mut asset = alice.wallet.db.asset(nft_id).await?.expect("no asset");
        asset.hash = asset_id;
        alice.wallet.db.insert_asset(asset).await?;
        let strike = OptionType::Cat {
            asset_id,
            amount: 5,
        };
        let sent = send_option_with(&alice, EXPIRATION, strike, strike, Backing::Xch).await?;
        wait_for_did(&alice, send_did(&alice, 1).await?).await?;
        wait_until_synced(&alice).await?;
        assert_is_saved(&alice, &sent).await?;

        Ok(())
    }

    /// Saves an option the way it was before the migration.
    async fn save_unchecked(
        alice: &TestWallet,
        sent: &SentOption,
        claimed: OptionType,
    ) -> anyhow::Result<()> {
        let info = sent.option.info;
        let claimed = OptionUnderlying {
            strike_type: claimed,
            ..sent.underlying
        };
        let coin_states = {
            let sim = alice.sim.lock().await;
            [sent.underlying_coin, sent.option.coin]
                .map(|coin| sim.coin_state(coin.coin_id()).expect("no coin"))
        };
        let Proof::Lineage(lineage_proof) = sent.option.proof else {
            anyhow::bail!("the option has no lineage proof");
        };

        let mut tx = alice.wallet.db.tx().await?;
        for (hash, kind) in [
            (info.launcher_id, AssetKind::Option),
            (TOKEN, AssetKind::Token),
        ] {
            tx.insert_asset(Asset {
                hash,
                name: None,
                ticker: None,
                precision: 1,
                icon_url: None,
                description: None,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash: None,
                kind,
            })
            .await?;
        }
        for coin_state in coin_states {
            tx.insert_height(coin_state.created_height.expect("not created"))
                .await?;
            tx.insert_coin(coin_state).await?;
        }
        let coin_info = OptionCoinInfo {
            underlying_coin_hash: info.underlying_coin_id,
            underlying_delegated_puzzle_hash: claimed.delegated_puzzle().tree_hash().into(),
            strike_asset_hash: Bytes32::default(),
            strike_hidden_puzzle_hash: None,
            strike_amount: claimed.strike_type.amount(),
        };
        tx.insert_option(info.launcher_id, &coin_info).await?;
        tx.insert_option_p2_puzzle(claimed).await?;
        // The database only knows this p2 puzzle hash if the coin is locked for the option.
        tx.update_coin(
            info.underlying_coin_id,
            TOKEN,
            sent.underlying_p2_puzzle_hash,
        )
        .await?;
        tx.insert_lineage_proof(sent.option.coin.coin_id(), lineage_proof)
            .await?;
        tx.update_coin(
            sent.option.coin.coin_id(),
            info.launcher_id,
            alice.puzzle_hash,
        )
        .await?;
        tx.commit().await?;

        Ok(())
    }

    type OptionCoin = (Vec<u8>, i64, i64, Option<i64>, Option<i64>, bool);

    /// What the wallet lists, and every option coin that it has or had.
    async fn saved_options(alice: &TestWallet) -> anyhow::Result<(String, Vec<OptionCoin>)> {
        let sort_mode = OptionSortMode::CreatedHeight;
        let filter = OptionFilter::All;
        let options = alice
            .wallet
            .db
            .owned_options(100, 0, sort_mode, true, None, true, filter)
            .await?;
        let coins = sqlx::query_as(
            "SELECT hash, asset_id, p2_puzzle_id, created_height, spent_height, is_children_synced
            FROM coins WHERE asset_id IN (SELECT id FROM assets WHERE kind = 3) ORDER BY id",
        )
        .fetch_all(&alice.pool)
        .await?;
        Ok((format!("{options:#?}"), coins))
    }

    /// Updates a wallet that was last used before options were checked.
    async fn update_wallet(alice: &TestWallet) -> anyhow::Result<()> {
        // Another connection might not know yet that the columns are gone.
        let mut connection = alice.pool.acquire().await?;
        sqlx::raw_sql(
            "ALTER TABLE options DROP COLUMN strike_hidden_puzzle_hash;
            ALTER TABLE options DROP COLUMN is_verified;",
        )
        .execute(&mut *connection)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0015_verified_options.sql"
        ))
        .execute(&mut *connection)
        .await?;
        Ok(())
    }

    /// Waits until the wallet's transactions are confirmed, and their coins are synced.
    async fn wait_until_confirmed(alice: &TestWallet) -> anyhow::Result<()> {
        timeout(Duration::from_secs(20), async {
            while sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mempool_items")
                .fetch_one(&alice.pool)
                .await?
                > 0
            {
                sleep(Duration::from_millis(50)).await;
            }
            anyhow::Ok(())
        })
        .await??;
        wait_until_synced(alice).await
    }

    /// Options that were saved before these checks are checked once the wallet is updated.
    #[test(tokio::test)]
    async fn test_saved_options_are_looked_up_again() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let strike = OptionType::Xch { amount: 5 };
        let hidden_puzzle_hash = Bytes32::new([8; 32]);

        let mut genuine = Vec::new();
        for (strike, backing) in [
            (strike, Backing::Xch),
            (strike, Backing::Cat),
            (
                OptionType::Cat {
                    asset_id: Bytes32::new([1; 32]),
                    amount: 5,
                },
                Backing::Cat,
            ),
            (
                OptionType::RevocableCat {
                    asset_id: Bytes32::new([2; 32]),
                    hidden_puzzle_hash,
                    amount: 5,
                },
                Backing::Xch,
            ),
        ] {
            genuine.push(send_option_with(&alice, EXPIRATION, strike, strike, backing).await?);
        }
        wait_for_did(&alice, send_did(&alice, 1).await?).await?;
        wait_until_synced(&alice).await?;

        // Some of them have been moved since, or can still be clawed back.
        for (index, clawback) in [(0, None), (1, Some(EXPIRATION))] {
            let sent = &mut genuine[index];
            let id = sent.option.info.launcher_id;
            let coin_spends = alice
                .wallet
                .transfer_options(vec![id], alice.puzzle_hash, 0, clawback)
                .await?;
            alice.transact(coin_spends).await?;
            wait_until_confirmed(&alice).await?;
            sent.option = alice.wallet.db.option(id).await?.expect("no option");
        }
        let saved = saved_options(&alice).await?;

        // This is how options used to be saved, along with the terms of their strike.
        let mut fake = Vec::new();
        for (claimed, backing) in [
            (strike, Backing::UnlockedCat),
            (strike, Backing::TakenBack),
            (OptionType::Xch { amount: 4 }, Backing::Xch),
        ] {
            let sent = send_option_with(&alice, EXPIRATION, strike, claimed, backing).await?;
            wait_for_did(&alice, send_did(&alice, 1).await?).await?;
            wait_until_synced(&alice).await?;
            save_unchecked(&alice, &sent, claimed).await?;
            let launcher_id = sent.option.info.launcher_id;
            assert!(alice.wallet.db.option(launcher_id).await?.is_some());
            fake.push(launcher_id);
        }
        update_wallet(&alice).await?;
        wait_until_synced(&alice).await?;
        let db = &alice.wallet.db;

        for sent in &genuine {
            assert_is_saved(&alice, sent).await?;
        }
        for launcher_id in fake {
            assert!(db.option(launcher_id).await?.is_none());
            assert!(db.wallet_option(launcher_id).await?.is_none());
            assert!(db.option_assets(launcher_id).await?.is_none());
            assert!(db.offer_option_info(launcher_id).await?.is_none());
        }

        // Nothing else about the genuine ones has changed, including the coins they had before.
        assert_eq!(saved_options(&alice).await?, saved);

        // One can also be in the middle of a transaction.
        let id = genuine[2].option.info.launcher_id;
        let coin_spends = alice
            .wallet
            .transfer_options(vec![id], alice.puzzle_hash, 0, None)
            .await?;
        alice.transact(coin_spends).await?;
        update_wallet(&alice).await?;
        wait_until_confirmed(&alice).await?;
        let previous = genuine[2].option.coin.coin_id();
        genuine[2].option = db.option(id).await?.expect("no option");
        assert_eq!(genuine[2].option.coin.parent_coin_info, previous);
        assert_is_saved(&alice, &genuine[2]).await?;

        Ok(())
    }

    /// A peer that hasn't caught up yet doesn't know what a coin is, which isn't the same as the
    /// coin being something else.
    #[test(tokio::test)]
    async fn test_coins_that_a_peer_does_not_have_yet() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let other = TestWallet::new(0).await?;
        let genesis_challenge = alice.wallet.genesis_challenge;
        let peer = WalletPeer::new(alice.peer.clone());
        let behind = WalletPeer::new(other.peer.clone());

        let strike = OptionType::Xch { amount: 5 };
        let sent = send_option_with(&alice, EXPIRATION, strike, strike, Backing::Xch).await?;
        let eve_id = sent.option.coin.parent_coin_info;
        let eve = peer.fetch_coin_spend(eve_id, genesis_challenge).await?;
        let reward = {
            let mut sim = alice.sim.lock().await;
            sim.new_coin(Bytes32::new([9; 32]), 1)
        };
        let unsynced = |coin| UnsyncedCoin {
            coin_state: CoinState::new(coin, None, Some(1)),
            is_asset_unsynced: true,
            is_children_unsynced: false,
        };

        // It has either none of the coins, or only the last ones.
        for peer in [
            behind.clone(),
            behind.with_pending(HashMap::new(), HashMap::from([(eve_id, eve)])),
        ] {
            let row = unsynced(sent.option.coin);
            let error = fetch_puzzles(&peer, genesis_challenge, row, false, None)
                .await
                .expect_err("the option was looked up");
            assert!(!error.is_peer_fault(), "{error}");
        }

        for (coin, is_option) in [(sent.option.coin, true), (reward, false)] {
            let row = unsynced(coin);
            let fetched = fetch_puzzles(&peer, genesis_challenge, row, false, None).await?;
            let kind = &fetched.synced_coins[0].kind;
            assert_eq!(kind.is_some(), is_option);
        }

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

    /// A token that can be taken back isn't mixed up with the same one that can't be, and the wallet
    /// says so, since the coins would otherwise be missing without a reason.
    #[test(tokio::test)]
    async fn test_ignored_revocable_token() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(0).await?;
        let layer = payer_layer();
        let own: Bytes32 = layer.tree_hash().into();
        let hidden_puzzle_hash = Bytes32::new([8; 32]);

        for is_revocable_first in [false, true] {
            let mut ctx = SpendContext::new();
            let parent = payer_coin(&alice, 1000).await;
            let own_hint = ctx.hint(own)?;
            let hint = ctx.hint(alice.puzzle_hash)?;
            let (issue, cats) = Cat::single_issuance(
                &mut ctx,
                parent.coin_id(),
                None,
                1000,
                Conditions::new()
                    .create_coin(own, 600, own_hint)
                    .create_coin(own, 400, own_hint),
            )?;
            layer.spend(&mut ctx, parent, issue)?;
            let asset_id = cats[0].info.asset_id;

            // Anyone can make their own coins revocable.
            let info = CatInfo::new(asset_id, Some(hidden_puzzle_hash), own);
            let wrapped =
                Conditions::new().create_coin(info.inner_puzzle_hash().into(), 600, own_hint);
            let wrap = layer.spend_with_conditions(&mut ctx, wrapped)?;
            let mut revocable = cats[0].child(info.inner_puzzle_hash().into(), 600);
            revocable.info = info;
            Cat::spend_all(&mut ctx, &[CatSpend::new(cats[0], wrap)])?;
            push(&alice, ctx.take()).await?;

            let mut coins = [cats[1], revocable];
            if is_revocable_first {
                coins.reverse();
            }

            for cat in coins {
                let sent = Conditions::new().create_coin(alice.puzzle_hash, cat.coin.amount, hint);
                let sent = layer.spend_with_conditions(&mut ctx, sent)?;
                Cat::spend_all(&mut ctx, &[CatSpend::new(cat, sent)])?;
                push(&alice, ctx.take()).await?;
                alice.wait_for_puzzles().await;
            }

            alice
                .consume_until(|event| {
                    event
                        == SyncEvent::RevocableTokenIgnored {
                            asset_id,
                            was_held: is_revocable_first,
                        }
                })
                .await;
            assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 400);
        }

        Ok(())
    }
}
