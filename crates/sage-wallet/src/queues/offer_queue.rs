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

use crate::{
    OfferSettlement, PeerState, PendingVaultSpend, SyncEvent, VaultStatus, WalletError,
    decode_partial_offer_hint, is_vault_offer_over, parse_maker_spends, saved_offer_inputs,
};

#[derive(Debug)]
pub struct OfferQueue {
    db: Database,
    /// The vault that the wallet is for, if it's for one.
    launcher_id: Option<Bytes32>,
    genesis_challenge: Bytes32,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
}

impl OfferQueue {
    pub fn new(
        db: Database,
        launcher_id: Option<Bytes32>,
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
        let mut input_coin_ids = HashMap::new();
        let mut pending_offer_coins = HashMap::new();
        let mut over_offer_ids = HashSet::new();
        let mut unchecked_offer_ids = HashSet::new();

        let vault_status = match self.launcher_id {
            Some(launcher_id) => {
                Some(VaultStatus::load(&mut self.db.read_tx().await?, launcher_id).await?)
            }
            None => None,
        };

        for row in &offers {
            let mut allocator = Allocator::new();

            let offer = match decode_offer(&row.encoded_offer)
                .and_then(|bundle| parse_maker_spends(&mut allocator, bundle))
            {
                Ok(offer) => offer,
                Err(error) => {
                    warn!(%error, offer_id = %row.offer_id, "Cannot check saved offer");
                    unchecked_offer_ids.insert(row.offer_id);
                    continue;
                }
            };

            // Using the vault for something else only cancels the offer if its spend can't move to
            // the vault's newest coin.
            let vault_spend = self
                .launcher_id
                .and_then(|launcher_id| {
                    PendingVaultSpend::find(launcher_id, &offer.spend_bundle().coin_spends)
                })
                .filter(|spend| spend.is_movable);

            let movable_coin_ids = vault_spend
                .iter()
                .map(|spend| spend.coin.coin_id())
                .collect::<HashSet<_>>();

            settlements.insert(
                row.offer_id,
                OfferSettlement::new(&offer, &movable_coin_ids),
            );

            let input_coins = saved_offer_inputs(offer.spend_bundle())
                .filter(|coin| !movable_coin_ids.contains(&coin.coin_id()))
                .collect::<Vec<_>>();

            if let (Some(vault_spend), Some(vault_status)) = (&vault_spend, &vault_status)
                && is_vault_offer_over(vault_spend, vault_status)
            {
                over_offer_ids.insert(row.offer_id);
            }

            for coin in &input_coins {
                input_coin_ids
                    .entry(coin.coin_id())
                    .or_insert(HashSet::new())
                    .insert(row.offer_id);
            }

            if row.status == OfferStatus::Pending {
                pending_offer_coins.insert(row.offer_id, input_coins);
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
                    .chain(input_coin_ids.keys().copied())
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
        for (&offer_id, settlement) in &settlements {
            match settlement.is_settled(&peer, &chain_coin_states).await {
                Ok(true) => {
                    new_offer_statuses.insert(offer_id, OfferStatus::Completed);
                }
                Ok(false) => {}
                Err(err) => {
                    warn!(
                        "Settlement lookup for offer {offer_id} failed for {}: {err}",
                        peer.socket_addr()
                    );
                    unchecked_offer_ids.insert(offer_id);
                }
            }
        }

        for coin_state in chain_coin_states.values() {
            if coin_state.spent_height.is_none() {
                continue;
            }

            if let Some(offer_ids) = input_coin_ids.get(&coin_state.coin.coin_id()) {
                for &offer_id in offer_ids {
                    new_offer_statuses
                        .entry(offer_id)
                        .or_insert(OfferStatus::Cancelled);
                }
            }
        }

        // It may have been taken right before the vault's keys were changed.
        for offer_id in over_offer_ids {
            new_offer_statuses
                .entry(offer_id)
                .or_insert(OfferStatus::Cancelled);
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
                    .and_then(|offer| decode_partial_offer_hint(offer).ok())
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
        chia::puzzle_types::offer::{NotarizedPayment, Payment},
        driver::{OLD_SETTLEMENT_PAYMENT_HASH, encode_offer},
        puzzles::SETTLEMENT_PAYMENT_HASH,
    };
    use sage_database::OfferRow;
    use test_log::test;

    use crate::{Offered, PreSplitOffer, Requested, TestWallet};

    use super::*;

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
    async fn test_cancel_saved_offer_with_unrecognized_maker_output() -> anyhow::Result<()> {
        check_saved_maker_spends(false).await
    }

    #[test(tokio::test)]
    async fn test_confirm_saved_offer_with_unrecognized_maker_output() -> anyhow::Result<()> {
        check_saved_maker_spends(true).await
    }

    async fn legacy_funding() -> anyhow::Result<(TestWallet, Coin, StandardLayer)> {
        let alice = TestWallet::new(1000).await?;
        let coin = alice.wallet.db.selectable_xch_coins().await?[0];
        let pk = alice
            .wallet
            .db
            .public_key(coin.puzzle_hash)
            .await?
            .expect("funding key");
        Ok((alice, coin, StandardLayer::new(pk)))
    }

    async fn cancel_legacy(
        alice: &mut TestWallet,
        legacy: SpendBundle,
        coin: Coin,
    ) -> anyhow::Result<()> {
        let spends = alice.wallet.cancel_offer(legacy, 0).await?;
        assert_eq!(spends.len(), 1);
        assert_eq!(spends[0].coin, coin);
        alice.transact(spends).await?;
        Ok(())
    }

    async fn check_saved_maker_spends(confirm: bool) -> anyhow::Result<()> {
        let (mut alice, coin, owner) = legacy_funding().await?;
        let mut ctx = SpendContext::new();
        let metadata = ctx.alloc_hashed(&())?;
        let (launch, eve) = Launcher::new(coin.coin_id(), 1).create_eve_metadata_singleton(
            &mut ctx,
            metadata,
            Bytes32::default(),
            alice.puzzle_hash,
        )?;
        owner.spend(
            &mut ctx,
            coin,
            launch.create_coin(SETTLEMENT_PAYMENT_HASH.into(), 999, Memos::None),
        )?;
        // The old SDK didn't inspect the inner puzzle of this singleton.
        let _ = eve.transfer(
            &mut ctx,
            &owner,
            OLD_SETTLEMENT_PAYMENT_HASH.into(),
            Conditions::new(),
        )?;
        let legacy = SpendBundle::new(ctx.take(), Signature::default());
        assert!(matches!(
            Offer::from_spend_bundle(&mut ctx, &legacy),
            Err(DriverError::OldSettlementPayment)
        ));

        // The SDK stopped before the last spend. Tracking must still validate its reveal.
        let mut corrupt = legacy.clone();
        let mut extra = legacy.coin_spends[0].clone();
        extra.coin.puzzle_hash = Bytes32::default();
        corrupt.coin_spends.push(extra);
        assert!(matches!(
            Offer::from_spend_bundle(&mut ctx, &corrupt),
            Err(DriverError::OldSettlementPayment)
        ));
        assert!(matches!(
            parse_maker_spends(&mut ctx, corrupt),
            Err(DriverError::WrongPuzzleHash)
        ));

        let id = insert_pending_offer(&alice, &legacy, false).await?;
        assert_eq!(next_offer_status(&mut alice, id).await, OfferStatus::Active);
        let expected = if confirm {
            alice.transact(legacy.coin_spends).await?;
            OfferStatus::Completed
        } else {
            cancel_legacy(&mut alice, legacy, coin).await?;
            OfferStatus::Cancelled
        };
        assert_eq!(next_offer_status(&mut alice, id).await, expected);
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_cancel_saved_offer_after_execution_rules_change() -> anyhow::Result<()> {
        use chia_wallet_sdk::clvm_traits::{clvm_list, clvm_quote};
        let (mut alice, coin, owner) = legacy_funding().await?;
        let mut ctx = SpendContext::new();
        // This delegated puzzle used to produce a normal settlement payment.
        // The current rules disable opcode 60, even for a previously saved offer.
        let conditions =
            Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000, Memos::None);
        let puzzle = ctx.alloc(&clvm_list!(
            3,
            clvm_list!(60, clvm_quote!(2), clvm_quote!(3), clvm_quote!(5)),
            clvm_quote!(conditions),
            ()
        ))?;
        let spend = owner.delegated_inner_spend(&mut ctx, Spend::new(puzzle, NodePtr::NIL))?;
        ctx.spend(coin, spend)?;
        let legacy = SpendBundle::new(ctx.take(), Signature::default());
        let parsed = parse_maker_spends(&mut ctx, legacy.clone())?;
        assert!(parsed.cancellable_coin_spends().is_err());

        // A separate, unreadable record must not stop this offer's updates.
        let mut corrupt = legacy.clone();
        corrupt.coin_spends[0].coin.puzzle_hash = Bytes32::default();
        let bad = insert_pending_offer(&alice, &corrupt, false).await?;
        let id = insert_pending_offer(&alice, &legacy, false).await?;
        assert_eq!(next_offer_status(&mut alice, id).await, OfferStatus::Active);
        cancel_legacy(&mut alice, legacy, coin).await?;
        assert_eq!(
            next_offer_status(&mut alice, id).await,
            OfferStatus::Cancelled
        );
        assert_eq!(
            alice.wallet.db.offer(bad).await?.unwrap().status,
            OfferStatus::Pending
        );
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_cancel_saved_offer_with_opaque_inner_destination() -> anyhow::Result<()> {
        use chia_wallet_sdk::{
            chia::puzzle_types::{nft::NftStateLayerSolution, singleton::SingletonSolution},
            clvm_traits::clvm_quote,
        };
        let (mut alice, coin, owner) = legacy_funding().await?;
        let mut ctx = SpendContext::new();
        // The state layer hashes an empty destination into a full outer puzzle hash.
        // The new SDK cannot interpret it as an inner address.
        let puzzle = ctx.alloc(&clvm_quote!(vec![(51, ((), (1, ())))]))?;
        let destination = ctx.tree_hash(puzzle).into();
        let metadata = ctx.alloc_hashed(&())?;
        let (launch, eve) = Launcher::new(coin.coin_id(), 1).create_eve_metadata_singleton(
            &mut ctx,
            metadata,
            Bytes32::default(),
            destination,
        )?;
        owner.spend(
            &mut ctx,
            coin,
            launch.create_coin(SETTLEMENT_PAYMENT_HASH.into(), 999, Memos::None),
        )?;
        let spend = eve.info.into_layers(puzzle).construct_spend(
            &mut ctx,
            SingletonSolution {
                lineage_proof: eve.proof,
                amount: 1,
                inner_solution: NftStateLayerSolution {
                    inner_solution: NodePtr::NIL,
                },
            },
        )?;
        ctx.spend(eve.coin, spend)?;
        let legacy = SpendBundle::new(ctx.take(), Signature::default());
        assert!(matches!(
            Offer::from_spend_bundle(&mut ctx, &legacy),
            Err(DriverError::MissingChild)
        ));
        let id = insert_pending_offer(&alice, &legacy, false).await?;
        assert_eq!(next_offer_status(&mut alice, id).await, OfferStatus::Active);
        cancel_legacy(&mut alice, legacy, coin).await?;
        assert_eq!(
            next_offer_status(&mut alice, id).await,
            OfferStatus::Cancelled
        );
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_cancel_stored_offer_with_legacy_singleton_payment() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 300,
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        let mut ctx = SpendContext::new();
        let mut payments = RequestedPayments::new();
        let id = Bytes32::new([1; 32]);
        // The old check counted payments across groups, ignoring empty groups.
        payments.options.insert(
            id,
            vec![
                NotarizedPayment::new(id, vec![Payment::new(id, 1, Memos::None)]),
                NotarizedPayment::new(Bytes32::new([2; 32]), vec![]),
            ],
        );
        let mut info = AssetInfo::new();
        info.insert_option(id, OptionAssetInfo::new(id, id))?;
        let legacy = Offer::new(offer.clone(), OfferCoins::new(), payments, info)
            .to_spend_bundle(&mut ctx)?;
        assert!(matches!(
            Offer::from_spend_bundle(&mut ctx, &legacy),
            Err(DriverError::UnsupportedSingletonPayment)
        ));

        let id = insert_pending_offer(&alice, &legacy, false).await?;
        assert_eq!(next_offer_status(&mut alice, id).await, OfferStatus::Active);
        assert!(selectable_amounts(&alice).await?.is_empty());

        let other = insert_pending_offer(&alice, &offer, false).await?;
        assert_eq!(
            next_offer_status(&mut alice, other).await,
            OfferStatus::Active
        );

        let spends = alice.wallet.cancel_offer(legacy, 0).await?;
        alice.transact(spends).await?;
        alice.wait_for_coins().await;
        tokio::time::timeout(Duration::from_secs(30), async {
            for offer_id in [id, other] {
                while alice.wallet.db.offer(offer_id).await?.unwrap().status
                    != OfferStatus::Cancelled
                {
                    sleep(Duration::from_millis(50)).await;
                }
            }
            anyhow::Ok(())
        })
        .await??;
        Ok(())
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
