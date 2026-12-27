use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{driver::decode_offer, prelude::*};
use sage_database::{Database, OfferStatus, PartialOfferRow};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::warn;

use crate::{OfferSettlement, PeerState, SyncEvent, WalletError, decode_partial_offer_coin};

#[derive(Debug)]
pub struct OfferQueue {
    db: Database,
    genesis_challenge: Bytes32,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
}

impl OfferQueue {
    pub fn new(
        db: Database,
        genesis_challenge: Bytes32,
        state: Arc<Mutex<PeerState>>,
        sync_sender: mpsc::Sender<SyncEvent>,
    ) -> Self {
        Self {
            db,
            genesis_challenge,
            state,
            sync_sender,
        }
    }

    pub async fn start(mut self, delay: Duration) -> Result<(), WalletError> {
        loop {
            self.process_batch().await?;
            sleep(delay).await;
        }
    }

    async fn process_batch(&mut self) -> Result<(), WalletError> {
        self.process_partial_offers().await?;

        if self.state.lock().await.peer_count() == 0 {
            return Ok(());
        }

        // Pending offers spend coins that are still being split, and are checked the same way,
        // since they can expire or have their coins spent like any other offer.
        let mut offers = self.db.offers(Some(OfferStatus::Pending)).await?;
        offers.extend(self.db.offers(Some(OfferStatus::Active)).await?);

        if offers.is_empty() {
            return Ok(());
        }

        let mut settlements = HashMap::new();
        let mut pending_offer_coins = HashMap::new();

        for row in &offers {
            let mut allocator = Allocator::new();

            let spend_bundle = decode_offer(&row.encoded_offer)?;
            let offer = Offer::from_spend_bundle(&mut allocator, &spend_bundle)?;

            let inputs = offer.cancellable_coin_spends()?;
            settlements.insert(
                row.offer_id,
                OfferSettlement::new(&offer, &inputs, self.genesis_challenge)?,
            );

            if row.status == OfferStatus::Pending {
                let coins = inputs
                    .into_iter()
                    .map(|input| input.coin)
                    .collect::<Vec<_>>();
                pending_offer_coins.insert(row.offer_id, coins);
            }
        }

        // The parents of a pending offer's coins are the coins being split, which show whether
        // the split can still happen.
        let split_coin_ids = pending_offer_coins
            .values()
            .flatten()
            .map(|coin| coin.parent_coin_info)
            .collect::<HashSet<_>>();

        let Some(peer) = self.state.lock().await.acquire_peer() else {
            return Ok(());
        };

        let coin_states = match peer
            .fetch_coins(
                settlements
                    .values()
                    .flat_map(OfferSettlement::coin_ids)
                    .chain(split_coin_ids.iter().copied())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect(),
                self.genesis_challenge,
            )
            .await
        {
            Ok(coin_states) => coin_states,
            Err(err) => {
                warn!("Coin lookup failed for {}: {}", peer.socket_addr(), err);
                self.state.lock().await.ban(
                    peer.socket_addr().ip(),
                    Duration::from_mins(5),
                    "coin lookup failed",
                );
                return Ok(());
            }
        };

        let chain_coin_states = coin_states
            .into_iter()
            .map(|coin_state| (coin_state.coin.coin_id(), coin_state))
            .collect::<HashMap<_, _>>();

        let mut new_offer_statuses = HashMap::new();

        // Offers whose settlement couldn't be checked are left as they are until the next batch,
        // rather than being considered cancelled or expired when they may have been taken.
        let mut unchecked_offer_ids = HashSet::new();

        let mut successors = HashMap::new();
        for (&offer_id, settlement) in &settlements {
            match settlement
                .status(&peer, &chain_coin_states, &mut successors)
                .await
            {
                Ok(Some(status)) => {
                    new_offer_statuses.insert(offer_id, status);
                }
                Ok(None) => {}
                Err(err) => {
                    warn!(
                        "Settlement lookup for offer {offer_id} failed for {}: {err}",
                        peer.socket_addr()
                    );
                    unchecked_offer_ids.insert(offer_id);
                }
            }
        }

        let peak_height = self.state.lock().await.peak().map_or(0, |peak| peak.0);
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        for offer in &offers {
            if offer
                .expiration_height
                .is_some_and(|height| height <= peak_height)
                || offer.expiration_timestamp.is_some_and(|ts| ts <= timestamp)
            {
                new_offer_statuses
                    .entry(offer.offer_id)
                    .or_insert(OfferStatus::Expired);
            }
        }

        for (offer_id, coins) in pending_offer_coins {
            if new_offer_statuses.contains_key(&offer_id) || unchecked_offer_ids.contains(&offer_id)
            {
                continue;
            }

            if let Some(status) = self
                .pending_offer_status(offer_id, &coins, &chain_coin_states)
                .await?
            {
                new_offer_statuses.insert(offer_id, status);
            }
        }

        new_offer_statuses.retain(|offer_id, _| !unchecked_offer_ids.contains(offer_id));

        for (offer_id, status) in new_offer_statuses {
            self.db.update_offer_status(offer_id, status).await?;

            self.sync_sender
                .send(SyncEvent::OfferUpdated { offer_id, status })
                .await
                .ok();
        }

        Ok(())
    }

    /// Updates the partial offers whose status depends on something other than a spend of their
    /// coin, which is handled as the coin is synced.
    ///
    /// The wallet tracks the coin of a partial offer itself, so this doesn't need a peer.
    async fn process_partial_offers(&mut self) -> Result<(), WalletError> {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut new_statuses = Vec::new();

        // Most of the time there's nothing to do, which is found out without taking the lock
        // that a transaction holds on the database.
        let is_expired = |row: &PartialOfferRow| {
            row.info
                .and_then(|info| info.expiration)
                .is_some_and(|expiration| expiration <= timestamp)
        };

        if self
            .db
            .partial_offers(Some(OfferStatus::Pending))
            .await?
            .is_empty()
            && !self
                .db
                .partial_offers(Some(OfferStatus::Active))
                .await?
                .iter()
                .any(is_expired)
        {
            return Ok(());
        }

        // The offers are read again inside the transaction, so that a spend of an offer's coin
        // can't be recorded in between and then overwritten.
        let mut tx = self.db.tx().await?;

        let pending = tx.partial_offers(Some(OfferStatus::Pending)).await?;
        let active = tx.partial_offers(Some(OfferStatus::Active)).await?;

        for row in pending {
            // The offer is made by a transaction that creates its coin. The wallet forgets the
            // coin if the transaction fails, and syncs it again if it's confirmed after all.
            let Some(heights) = tx.coin_heights(row.offer_id).await? else {
                // A transaction that the wallet gave up on can still be confirmed later, and
                // then the saved terms are the only way to get the funds back. So the offer is
                // only over once the coin it would be made from was spent some other way.
                let parent_coin_id = row
                    .encoded_offer
                    .as_deref()
                    .and_then(|offer| decode_partial_offer_coin(offer).ok())
                    .filter(|partial_offer| partial_offer.coin.coin_id() == row.offer_id)
                    .map(|partial_offer| partial_offer.coin.parent_coin_info);

                if let Some(parent_coin_id) = parent_coin_id
                    && tx
                        .is_coin_spent_with_children_synced(parent_coin_id)
                        .await?
                {
                    tx.set_partial_offer_coin(row.offer_id, None, None, OfferStatus::Cancelled)
                        .await?;
                    new_statuses.push((row.offer_id, OfferStatus::Cancelled));
                }

                continue;
            };

            if heights.created_height.is_some() {
                tx.update_partial_offer_status(row.offer_id, OfferStatus::Active)
                    .await?;
                new_statuses.push((row.offer_id, OfferStatus::Active));
            }
        }

        // An expired offer can no longer be filled, but its funds stay in its coin until the
        // maker claws them back.
        for row in active {
            if is_expired(&row) {
                tx.update_partial_offer_status(row.offer_id, OfferStatus::Expired)
                    .await?;
                new_statuses.push((row.offer_id, OfferStatus::Expired));
            }
        }

        tx.commit().await?;

        for (offer_id, status) in new_statuses {
            self.sync_sender
                .send(SyncEvent::OfferUpdated { offer_id, status })
                .await
                .ok();
        }

        Ok(())
    }

    /// Checks whether the coins a pending offer spends have been created, so it can be shared,
    /// or whether the transaction splitting them can no longer happen.
    async fn pending_offer_status(
        &self,
        offer_id: Bytes32,
        coins: &[Coin],
        chain_coin_states: &HashMap<Bytes32, CoinState>,
    ) -> Result<Option<OfferStatus>, WalletError> {
        let mut is_created = true;
        let mut tx = self.db.tx().await?;

        for coin in coins {
            let coin_id = coin.coin_id();

            if let Some(heights) = tx.coin_heights(coin_id).await? {
                // If the wallet saw the coins being split spent before it saw the split coins
                // created, it forgot the split coins until they synced again, which also dropped
                // their reservation for the offer. Reserving them again on every check keeps
                // them from being selected for long in that case.
                tx.insert_offered_coin(offer_id, coin_id).await?;

                is_created &= heights.created_height.is_some();
                continue;
            }

            is_created = false;

            // The coin isn't known, so it either failed to be created, or it was created and
            // the wallet is still syncing it.
            let Some(parent_heights) = tx.coin_heights(coin.parent_coin_info).await? else {
                // The action system makes split coins before the change, so they come straight
                // from the coins being split, and only the change is made from an intermediate
                // coin if it would be identical to one. In case a split coin is ever made from
                // one instead, the wallet forgets it too if the split fails, so if no peer has
                // seen it either, it was never created.
                if !chain_coin_states.contains_key(&coin.parent_coin_info) {
                    tx.commit().await?;
                    return Ok(Some(OfferStatus::Cancelled));
                }

                continue;
            };

            // When the split is confirmed or fails, the wallet stops tracking the coins it would
            // create. If the coin being split was never spent, the split failed. The wallet may
            // not have synced the spend yet, so a peer has to agree it's unspent.
            let parent_unspent_on_chain = chain_coin_states
                .get(&coin.parent_coin_info)
                .is_some_and(|state| state.spent_height.is_none());

            if parent_heights.spent_height.is_none() {
                if parent_unspent_on_chain {
                    tx.commit().await?;
                    return Ok(Some(OfferStatus::Cancelled));
                }

                continue;
            }

            // Otherwise it was spent, which only means the split failed if it was spent without
            // creating the coin. A peer which has seen the spend has seen the coin created too.
            let parent_spent = chain_coin_states
                .get(&coin.parent_coin_info)
                .is_some_and(|state| state.spent_height.is_some());
            let coin_created = chain_coin_states
                .get(&coin_id)
                .is_some_and(|state| state.created_height.is_some());

            if parent_spent && !coin_created {
                tx.commit().await?;
                return Ok(Some(OfferStatus::Cancelled));
            }
        }

        tx.commit().await?;

        Ok(is_created.then_some(OfferStatus::Active))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chia_wallet_sdk::{
        chia::puzzle_types::{
            LineageProof, Proof,
            offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
            singleton::{SingletonArgs, SingletonSolution},
        },
        driver::encode_offer,
        puzzles::{SETTLEMENT_PAYMENT, SETTLEMENT_PAYMENT_HASH},
        test::PeerSimulator,
    };
    use sage_database::OfferRow;
    use test_log::test;

    use crate::{
        Offered, PreSplitOffer, Requested, TestWallet, WalletPeer, quoted_spend, slow_peer,
    };

    use super::*;

    // A singleton whose inner puzzle returns its solution as the conditions.
    fn singleton_spend(
        parent_parent: Bytes32,
        parent_amount: u64,
        conditions: Conditions,
        next_inner: Option<Bytes32>,
    ) -> anyhow::Result<CoinSpend> {
        let mut ctx = SpendContext::new();
        let inner = ctx.alloc(&1)?;
        let inner_hash = ctx.tree_hash(inner).into();
        let puzzle = ctx.curry(SingletonArgs::new(Bytes32::new([1; 32]), inner))?;
        let parent = Coin::new(parent_parent, ctx.tree_hash(puzzle).into(), parent_amount);
        let solution = SingletonSolution {
            lineage_proof: Proof::Lineage(LineageProof {
                parent_parent_coin_info: parent.parent_coin_info,
                parent_inner_puzzle_hash: inner_hash,
                parent_amount,
            }),
            amount: 1,
            inner_solution: conditions.create_coin(
                next_inner.unwrap_or(inner_hash),
                1,
                Memos::None,
            ),
        };
        Ok(CoinSpend::new(
            Coin::new(parent.coin_id(), parent.puzzle_hash, 1),
            ctx.serialize(&puzzle)?,
            ctx.serialize(&solution)?,
        ))
    }

    async fn active_offer_queue(
        peer: &WalletPeer,
        offers: &[&SpendBundle],
    ) -> anyhow::Result<OfferQueue> {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await?;
        sqlx::migrate!("../../migrations").run(&pool).await?;
        let db = Database::new(pool);
        let mut tx = db.tx().await?;
        for offer in offers {
            tx.insert_offer(OfferRow {
                offer_id: offer.name(),
                encoded_offer: encode_offer(offer)?,
                expiration_height: None,
                expiration_timestamp: None,
                fee: 0,
                status: OfferStatus::Active,
                inserted_timestamp: 0,
            })
            .await?;
        }
        tx.commit().await?;
        let mut state = PeerState::default();
        state.add_peer_at(peer.socket_addr().ip(), peer.clone());
        let (sender, _) = mpsc::channel(1);
        Ok(OfferQueue::new(
            db,
            TESTNET11_CONSTANTS.genesis_challenge,
            Arc::new(Mutex::new(state)),
            sender,
        ))
    }

    #[test(tokio::test)]
    async fn test_fast_forwarded_singleton_settlement() -> anyhow::Result<()> {
        let sim = PeerSimulator::with_mempool().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        let mut ctx = SpendContext::new();
        let payment = quoted_spend(
            Bytes32::new([3; 32]),
            900,
            Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
        )?;
        let bundle = |conditions| -> anyhow::Result<_> {
            Ok(SpendBundle::new(
                vec![
                    payment.clone(),
                    singleton_spend([2; 32].into(), 1, conditions, None)?,
                ],
                Signature::default(),
            ))
        };
        // All three offers create the same settlement coin. Only the singleton
        // solution distinguishes the one taken from the one with a later deadline.
        let taken = bundle(Conditions::new().assert_before_height_absolute(100))?;
        let other = bundle(Conditions::new().assert_before_height_absolute(200))?;
        let original = taken.coin_spends[1].coin;
        let bound = bundle(Conditions::new().assert_my_coin_id(original.coin_id()))?;
        let mut queue = active_offer_queue(&peer, &[&taken, &other, &bound]).await?;

        sim.lock().await.insert_coin(original);
        sim.lock().await.insert_coin(payment.coin);
        // This matches the other offer's solution, but in an earlier block.
        let roll = other.coin_spends[1].clone();
        let mut tip = original;
        for _ in 0..2 {
            let ack = peer
                .send_transaction(SpendBundle::new(vec![roll.clone()], Signature::default()))
                .await?;
            assert_eq!(ack.status, 1, "{ack:?}");
            sim.farm_block(1).await;
            tip = Coin::new(tip.coin_id(), tip.puzzle_hash, tip.amount);
        }
        queue.process_batch().await?;
        for offer in [&taken, &other] {
            assert_eq!(
                queue.db.offer(offer.name()).await?.unwrap().status,
                OfferStatus::Active
            );
        }
        assert_eq!(
            queue.db.offer(bound.name()).await?.unwrap().status,
            OfferStatus::Cancelled
        );

        let offer = Offer::from_spend_bundle(&mut ctx, &taken)?;
        let settlement = OfferSettlement::new(
            &offer,
            &offer.cancellable_coin_spends()?,
            TESTNET11_CONSTANTS.genesis_challenge,
        )?;
        let states = peer
            .fetch_coins(settlement.coin_ids().collect(), queue.genesis_challenge)
            .await?
            .into_iter()
            .map(|s| (s.coin.coin_id(), s))
            .collect();
        // The offer summary may ask a peer behind the coin states for the singleton's child.
        let behind = PeerSimulator::new().await?;
        let stale = WalletPeer::new(behind.connect().await?);
        assert!(
            settlement
                .status(&stale, &states, &mut HashMap::new())
                .await
                .is_err()
        );
        assert_eq!(
            settlement
                .status_on_peers(&[stale, peer.clone()], &states)
                .await?,
            None
        );

        // A different rollover in the settlement block must not mask the take.
        let parent = peer
            .fetch_coin(tip.parent_coin_info, queue.genesis_challenge)
            .await?
            .coin;
        let concurrent = singleton_spend(parent.parent_coin_info, 1, Conditions::new(), None)?;
        let ack = peer
            .send_transaction(SpendBundle::new(vec![concurrent], Signature::default()))
            .await?;
        assert_eq!(ack.status, 1, "{ack:?}");
        let first_in_block = tip;
        tip = Coin::new(tip.coin_id(), tip.puzzle_hash, tip.amount);
        let check = settlement;
        // Submit the unchanged offer. The node rewrites the singleton's lineage.
        let settlement = offer.offered_coins().xch[0];
        let take = CoinSpend::new(
            settlement,
            SETTLEMENT_PAYMENT.to_vec().into(),
            ctx.serialize(&SettlementPaymentsSolution::new(vec![
                NotarizedPayment::new(
                    Bytes32::new([4; 32]),
                    vec![Payment::new(Bytes32::new([5; 32]), 900, Memos::None)],
                ),
            ]))?,
        );

        let ack = peer
            .send_transaction(offer.take(SpendBundle::new(vec![take], Signature::default())))
            .await?;
        assert_eq!(ack.status, 1, "{ack:?}");
        sim.farm_block(1).await;
        let genesis = queue.genesis_challenge;
        let current = peer.fetch_coin(tip.coin_id(), genesis).await?;
        let settled = peer.fetch_coin(settlement.coin_id(), genesis).await?;
        assert_eq!(current.spent_height, settled.created_height);
        assert_eq!(
            peer.fetch_coin(first_in_block.coin_id(), genesis)
                .await?
                .spent_height,
            settled.created_height
        );
        let confirmed = peer.fetch_coin_spend(tip.coin_id(), genesis).await?;
        assert_ne!(taken.coin_spends[1].solution, confirmed.solution);

        // Settlement and a change of puzzle can happen between the initial
        // batch and looking up the descendants. Retry an outdated snapshot.
        let change = singleton_spend(
            tip.parent_coin_info,
            1,
            Conditions::new(),
            Some([7; 32].into()),
        )?;
        let ack = peer
            .send_transaction(SpendBundle::new(vec![change], Signature::default()))
            .await?;
        assert_eq!(ack.status, 1, "{ack:?}");
        sim.farm_block(1).await;
        assert!(
            check
                .status(&peer, &states, &mut HashMap::new())
                .await
                .is_err(),
            "outdated snapshot"
        );

        // An offer requiring both the ancestor and the tip spends cannot use
        // the single confirmed solution as evidence for both of them.
        let mut extra = taken.clone();
        extra.coin_spends.push(confirmed);
        let mut extra_queue = active_offer_queue(&peer, &[&extra]).await?;
        extra_queue.process_batch().await?;
        assert_eq!(
            extra_queue.db.offer(extra.name()).await?.unwrap().status,
            OfferStatus::Cancelled
        );

        queue.process_batch().await?;
        assert_eq!(
            queue.db.offer(taken.name()).await?.unwrap().status,
            OfferStatus::Completed
        );
        assert_eq!(
            queue.db.offer(other.name()).await?.unwrap().status,
            OfferStatus::Cancelled
        );
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_singleton_no_longer_forwardable() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        // A different puzzle breaks the lineage. A different amount in the
        // original lineage proof also prevents the node from rewriting it.
        for (amount, next) in [(1, Some([7; 32].into())), (3, None)] {
            let spend = singleton_spend([2; 32].into(), amount, Conditions::new(), None)?;
            let payment = quoted_spend(
                [3; 32].into(),
                1000,
                Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
            )?;
            sim.lock().await.insert_coin(payment.coin);
            let offer = SpendBundle::new(vec![payment, spend.clone()], Signature::default());
            let mut queue = active_offer_queue(&peer, &[&offer]).await?;
            let roll = singleton_spend([2; 32].into(), amount, Conditions::new(), next)?;
            sim.lock().await.insert_coin(spend.coin);
            sim.lock().await.spend_coins(vec![roll], &[])?;
            if next.is_some() {
                // A different height across peer lookups is inconclusive, even
                // though the child also has the wrong puzzle.
                let parsed = Offer::from_spend_bundle(&mut Allocator::new(), &offer)?;
                let check = OfferSettlement::new(
                    &parsed,
                    &parsed.cancellable_coin_spends()?,
                    queue.genesis_challenge,
                )?;
                let id = spend.coin.coin_id();
                let mut old = peer.fetch_coin(id, queue.genesis_challenge).await?;
                old.spent_height = old.spent_height.map(|height| height + 1);
                assert!(
                    check
                        .status(&peer, &HashMap::from([(id, old)]), &mut HashMap::new())
                        .await
                        .is_err()
                );
            }
            queue.process_batch().await?;
            assert_eq!(
                queue.db.offer(offer.name()).await?.unwrap().status,
                OfferStatus::Cancelled,
                "parent amount {amount}"
            );
        }
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_singleton_uses_offer_network() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        let roll = singleton_spend([2; 32].into(), 1, Conditions::new(), None)?;
        // The mainnet signature suffix is ordinary message data on Testnet11.
        let pk = SecretKey::from_seed(&[42; 32]).public_key();
        let payment = quoted_spend(
            [3; 32].into(),
            1000,
            Conditions::new()
                .with(AggSigUnsafe::new(
                    pk,
                    MAINNET_CONSTANTS.genesis_challenge.to_vec().into(),
                ))
                .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 900, Memos::None),
        )?;
        let bundle = SpendBundle::new(vec![payment, roll.clone()], Signature::default());
        let mut queue = active_offer_queue(&peer, &[&bundle]).await?;
        sim.lock().await.insert_coin(roll.coin);
        sim.lock().await.spend_coins(vec![roll], &[])?;
        queue.process_batch().await?;
        assert_eq!(
            queue.db.offer(bundle.name()).await?.unwrap().status,
            OfferStatus::Active
        );
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_deep_singleton_lineage() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let spend = singleton_spend([2; 32].into(), 1, Conditions::new(), None)?;
        let bundle = SpendBundle::new(vec![spend.clone()], Signature::default());
        let offer = Offer::from_spend_bundle(&mut Allocator::new(), &bundle)?;
        let settlement = OfferSettlement::new(
            &offer,
            &offer.cancellable_coin_spends()?,
            TESTNET11_CONSTANTS.genesis_challenge,
        )?;

        let mut roll = spend;
        {
            let mut chain = sim.lock().await;
            chain.insert_coin(roll.coin);
            for _ in 0..97 {
                let parent = roll.coin;
                chain.spend_coins(vec![roll], &[])?;
                roll = singleton_spend(parent.parent_coin_info, 1, Conditions::new(), None)?;
            }
        }
        let (peer, _receiver) = slow_peer(&sim).await?;
        let peer = WalletPeer::new(peer);
        let states = peer
            .fetch_coins(
                settlement.coin_ids().collect(),
                TESTNET11_CONSTANTS.genesis_challenge,
            )
            .await?
            .into_iter()
            .map(|s| (s.coin.coin_id(), s))
            .collect();
        assert_eq!(
            settlement
                .status(&peer, &states, &mut HashMap::new())
                .await?,
            None
        );
        let tip = singleton_spend(
            roll.coin.parent_coin_info,
            1,
            Conditions::new(),
            Some([7; 32].into()),
        )?;
        // Spend the live tip into a different puzzle after the first batch.
        sim.lock().await.spend_coins(vec![roll], &[])?;
        sim.lock().await.spend_coins(vec![tip], &[])?;
        assert_eq!(
            settlement
                .status(&peer, &states, &mut HashMap::new())
                .await?,
            Some(OfferStatus::Cancelled)
        );
        Ok(())
    }

    /// Makes an offer of 300 mojos from a wallet with a single 1000 mojo coin, so the coin has
    /// to be split.
    async fn pre_split_offer(wallet: &TestWallet) -> anyhow::Result<(SpendBundle, Vec<CoinSpend>)> {
        pre_split_offer_of(wallet, 300).await
    }

    async fn pre_split_offer_of(
        wallet: &TestWallet,
        xch: u64,
    ) -> anyhow::Result<(SpendBundle, Vec<CoinSpend>)> {
        let PreSplitOffer {
            offer,
            split_coin_spends,
        } = wallet
            .wallet
            .make_pre_split_offer(
                Offered {
                    xch,
                    ..Default::default()
                },
                Requested {
                    xch: 1,
                    ..Default::default()
                },
                None,
                0,
            )
            .await?;

        Ok((offer, split_coin_spends.expect("the coin should be split")))
    }

    fn offer_coins(offer: &SpendBundle) -> anyhow::Result<Vec<Coin>> {
        let mut allocator = Allocator::new();

        Ok(Offer::from_spend_bundle(&mut allocator, offer)?
            .cancellable_coin_spends()?
            .into_iter()
            .map(|coin_spend| coin_spend.coin)
            .collect())
    }

    /// Saves an offer as pending, like making a pre-split offer does. Its coins are only
    /// reserved for it if `reserve` is set and the wallet knows about them.
    async fn insert_pending_offer(
        wallet: &TestWallet,
        offer: &SpendBundle,
        reserve: bool,
    ) -> anyhow::Result<Bytes32> {
        let offer_id = offer.name();
        let mut tx = wallet.wallet.db.tx().await?;

        tx.insert_offer(OfferRow {
            offer_id,
            encoded_offer: encode_offer(offer)?,
            expiration_height: None,
            expiration_timestamp: None,
            fee: 0,
            status: OfferStatus::Pending,
            inserted_timestamp: 0,
        })
        .await?;

        if reserve {
            for coin in offer_coins(offer)? {
                tx.insert_offered_coin(offer_id, coin.coin_id()).await?;
            }
        }

        tx.commit().await?;

        Ok(offer_id)
    }

    async fn sign(wallet: &TestWallet, coin_spends: Vec<CoinSpend>) -> anyhow::Result<SpendBundle> {
        Ok(wallet
            .wallet
            .sign_transaction(
                SpendBundle::new(coin_spends, Signature::default()),
                &wallet.agg_sig,
                wallet.master_sk.clone(),
                false,
            )
            .await?)
    }

    /// Waits for the offer's status to change, and returns the new status.
    async fn next_offer_status(wallet: &mut TestWallet, offer_id: Bytes32) -> OfferStatus {
        let status = Cell::new(None);

        wallet
            .consume_until(|event| {
                if let SyncEvent::OfferUpdated {
                    offer_id: updated_id,
                    status: updated_status,
                } = event
                    && updated_id == offer_id
                {
                    status.set(Some(updated_status));
                    return true;
                }

                false
            })
            .await;

        status.get().expect("status should be set")
    }

    async fn selectable_amounts(wallet: &TestWallet) -> anyhow::Result<Vec<u64>> {
        let mut amounts = wallet
            .wallet
            .db
            .selectable_xch_coins()
            .await?
            .into_iter()
            .map(|coin| coin.amount)
            .collect::<Vec<_>>();

        amounts.sort_unstable();

        Ok(amounts)
    }

    #[test(tokio::test)]
    async fn test_pending_offer_cancelled_when_split_fails() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let (offer, split_coin_spends) = pre_split_offer(&alice).await?;

        // An unsigned split is rejected by the mempool, like a split that fails for any reason.
        alice
            .push_bundle(SpendBundle::new(split_coin_spends, Signature::default()))
            .await?;
        let offer_id = insert_pending_offer(&alice, &offer, true).await?;

        assert_eq!(
            next_offer_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );

        // The coin that would have been split can be spent again.
        assert_eq!(selectable_amounts(&alice).await?, vec![1000]);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pending_offer_cancelled_when_split_with_intermediate_coin_fails()
    -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        // The change is the same as the split coin, so it's made from an intermediate coin, which
        // the wallet also tracks and forgets when the split fails.
        let (offer, split_coin_spends) = pre_split_offer_of(&alice, 500).await?;
        assert_eq!(split_coin_spends.len(), 2);

        alice
            .push_bundle(SpendBundle::new(split_coin_spends, Signature::default()))
            .await?;
        let offer_id = insert_pending_offer(&alice, &offer, true).await?;

        assert_eq!(
            next_offer_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );

        assert_eq!(selectable_amounts(&alice).await?, vec![1000]);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pending_offer_cancelled_when_split_coin_spent_elsewhere() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let (offer, _split_coin_spends) = pre_split_offer(&alice).await?;

        // The coin the split would spend is spent by something else instead.
        let mut ctx = SpendContext::new();
        alice
            .wallet
            .spend(
                &mut ctx,
                vec![],
                &[Action::send(
                    Id::Xch,
                    Bytes32::new([1; 32]),
                    1000,
                    Memos::None,
                )],
            )
            .await?;
        alice.transact(ctx.take()).await?;
        alice.wait_for_coins().await;

        let offer_id = insert_pending_offer(&alice, &offer, true).await?;

        assert_eq!(
            next_offer_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pending_offer_not_cancelled_before_split_syncs() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let (offer, split_coin_spends) = pre_split_offer(&alice).await?;
        let split_coins = split_coin_spends
            .iter()
            .map(|coin_spend| coin_spend.coin)
            .collect::<Vec<_>>();
        let split = sign(&alice, split_coin_spends).await?;

        alice.push_bundle(split).await?;
        alice.wait_for_coins().await;

        // Put the wallet back in the state it's in when the split has confirmed, but the wallet
        // hasn't synced it yet: the coin being split looks unspent, and the wallet doesn't know
        // about the split coins.
        let mut tx = alice.wallet.db.tx().await?;

        for coin in offer_coins(&offer)? {
            tx.delete_coin(coin.coin_id()).await?;
        }

        for coin in split_coins {
            let created_height = tx
                .coin_heights(coin.coin_id())
                .await?
                .expect("the coin being split should be known")
                .created_height;

            tx.insert_coin(CoinState::new(coin, None, created_height))
                .await?;
        }

        tx.commit().await?;

        let offer_id = insert_pending_offer(&alice, &offer, true).await?;

        // The wallet never syncs the split again here, so the offer stays pending, rather than
        // being cancelled because the coin being split looks unspent.
        sleep(Duration::from_secs(1)).await;

        let row = alice
            .wallet
            .db
            .offer(offer_id)
            .await?
            .expect("the offer should exist");
        assert_eq!(row.status, OfferStatus::Pending);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pending_offer_reserves_coins_again() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let (offer, split_coin_spends) = pre_split_offer(&alice).await?;
        let split = sign(&alice, split_coin_spends).await?;

        alice.push_bundle(split).await?;
        alice.wait_for_coins().await;

        // The offer's coins aren't reserved, like when the wallet forgot them while syncing.
        let offer_id = insert_pending_offer(&alice, &offer, false).await?;

        assert_eq!(
            next_offer_status(&mut alice, offer_id).await,
            OfferStatus::Active
        );

        // Only the change can be spent, since the split coin is reserved for the offer.
        assert_eq!(selectable_amounts(&alice).await?, vec![700]);

        Ok(())
    }
}
