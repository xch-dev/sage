//! Mempool updates from CHIP-26. A full node with the `MEMPOOL_UPDATES` capability announces
//! the ids of mempool transactions that touch the wallet's subscriptions, both when they enter
//! the mempool and, for transactions already in it, when a subscription is added. The latter
//! means pending transactions are found again after a resync or on a fresh install.
//!
//! The node only sends ids, so the spend bundles are looked up with a [`MempoolSource`], which
//! is the Coinset API when mempool discovery is turned on. Removals need only the ids, so
//! they're applied either way.

use std::{
    collections::HashSet,
    net::IpAddr,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use chia_wallet_sdk::{
    chia::protocol::{MempoolRemoveReason, RemovedMempoolItem},
    prelude::*,
};
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, info, warn};

use crate::{
    SyncCommand, Transaction, Wallet, WalletError, insert_discovered_transaction,
    is_same_vault_transaction, is_wallet_transaction, remove_failed_transaction,
};

use super::{MempoolSource, PeerState, SyncEvent};

/// The `MEMPOOL_UPDATES` capability, sent in the handshake to opt into mempool updates.
pub(super) const MEMPOOL_UPDATES_CAPABILITY: u16 = 5;

/// The most announced transactions waiting to be fetched, including ones waiting to be looked
/// up again. A peer can announce any number of them, so the rest are dropped rather than kept
/// in memory. The node announces them again when the wallet subscribes next.
pub(super) const MAX_PENDING_MEMPOOL_ITEMS: usize = 1000;

/// How long to wait before looking up a transaction again, after each lookup that didn't find
/// it. The source can take a while to see a transaction that a node just announced, so this
/// keeps trying for about two minutes before giving up.
pub(super) const MEMPOOL_RETRY_DELAYS: [Duration; 6] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_mins(1),
];

/// A transaction id announced by the peer at `ip`, which is asked about the coins it creates
/// when it's inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AnnouncedMempoolItem {
    pub ip: IpAddr,
    pub transaction_id: Bytes32,
}

/// Transactions that left the mempool for good while a discovery batch was running. A removal
/// can arrive after the batch fetched a transaction but before it was inserted, when there's
/// nothing in the database to remove yet, so the batch checks this after each insert.
///
/// The removal handler records the id before it looks in the database, and the batch looks
/// here after it commits, so whichever comes second sees the other.
pub(super) type FinalRemovals = Arc<StdMutex<HashSet<Bytes32>>>;

/// An announced transaction to look up, and how many lookups so far didn't find it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MempoolLookup {
    pub item: AnnouncedMempoolItem,
    pub misses: usize,
}

/// The lookups of a discovery batch that should be tried again.
#[derive(Debug, Default)]
pub(super) struct UnfinishedLookups {
    /// Lookups that didn't find their transaction, or failed, which count as a miss.
    pub missed: Vec<MempoolLookup>,
    /// Lookups that weren't tried, which don't.
    pub deferred: Vec<MempoolLookup>,
}

/// Fetches the announced transactions that the wallet doesn't know about yet, and inserts the
/// ones that involve its coins as pending transactions.
///
/// Returns the lookups to try again later. The source can lag behind the node that announced a
/// transaction, so one that was just announced often isn't there yet, and inserting it can fail
/// if a peer disconnects. Once the source fails, the rest of the batch is deferred without being
/// tried, since each lookup would most likely fail the same way.
pub(super) async fn discover_mempool_items(
    wallet: Arc<Wallet>,
    state: Arc<Mutex<PeerState>>,
    mempool_source: Arc<dyn MempoolSource>,
    lookups: Vec<MempoolLookup>,
    final_removals: FinalRemovals,
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
) -> UnfinishedLookups {
    let known: HashSet<Bytes32> = match wallet.db.mempool_items().await {
        Ok(items) => items.into_iter().map(|item| item.hash).collect(),
        Err(error) => {
            warn!("Failed to read the wallet's mempool items, so they're looked up later: {error}");
            return UnfinishedLookups {
                missed: Vec::new(),
                deferred: lookups,
            };
        }
    };

    let mut unfinished = UnfinishedLookups::default();
    let mut source_failed = false;

    for lookup in lookups {
        let MempoolLookup {
            item: AnnouncedMempoolItem { ip, transaction_id },
            ..
        } = lookup;

        if known.contains(&transaction_id) {
            continue;
        }

        if source_failed {
            unfinished.deferred.push(lookup);
            continue;
        }

        let spend_bundle = match mempool_source.spend_bundle(transaction_id).await {
            Ok(Some(spend_bundle)) => spend_bundle,
            Ok(None) => {
                unfinished.missed.push(lookup);
                continue;
            }
            Err(error) => {
                warn!(
                    "Failed to look up mempool item {transaction_id}, so the rest of the batch \
                     is looked up later: {error}"
                );
                source_failed = true;
                unfinished.missed.push(lookup);
                continue;
            }
        };

        // Each one is shown as soon as it's inserted, since the rest can take a while to fetch.
        match discover_mempool_item(
            &wallet,
            &state,
            lookup.item,
            spend_bundle,
            &final_removals,
            &command_sender,
        )
        .await
        {
            Ok(true) => {
                sync_sender.send(SyncEvent::CoinsUpdated).await.ok();
            }
            Ok(false) => {}
            Err(error) => {
                // Usually a peer that disconnected or timed out while describing the coins it
                // creates, so it's tried again.
                warn!(
                    "Failed to discover mempool item {transaction_id} announced by peer {ip}: \
                     {error}"
                );
                unfinished.missed.push(lookup);
            }
        }
    }

    unfinished
}

/// Returns whether the transaction was inserted.
async fn discover_mempool_item(
    wallet: &Wallet,
    state: &Mutex<PeerState>,
    AnnouncedMempoolItem { ip, transaction_id }: AnnouncedMempoolItem,
    spend_bundle: SpendBundle,
    final_removals: &FinalRemovals,
    command_sender: &mpsc::Sender<SyncCommand>,
) -> Result<bool, WalletError> {
    if spend_bundle.name() != transaction_id {
        warn!("Got a different spend bundle for mempool item {transaction_id}");
        return Ok(false);
    }

    if is_known_vault_transaction(wallet, &spend_bundle.coin_spends).await? {
        debug!("Mempool item {transaction_id} is a pending transaction with a newer vault coin");
        return Ok(false);
    }

    let vault_transaction = wallet.discovered_vault_transaction(&spend_bundle).await?;
    let transaction = Transaction::from_coin_spends(spend_bundle.coin_spends)?;

    // Checked first, since inserting fetches puzzle information for the outputs from the peer.
    if !is_wallet_transaction(&wallet.db, &transaction).await? {
        debug!("Mempool item {transaction_id} doesn't involve the wallet's coins");
        return Ok(false);
    }

    // Any peer can describe the coins it creates, so another one is used if the peer that
    // announced it has disconnected since.
    let peer = {
        let state = state.lock().await;
        state
            .peer(ip)
            .map(|info| info.peer.clone())
            .or_else(|| state.acquire_peer())
    };

    let Some(peer) = peer else {
        return Err(WalletError::NoPeers);
    };

    let Some(subscriptions) = insert_discovered_transaction(
        &wallet.db,
        &peer,
        wallet.genesis_challenge,
        transaction_id,
        transaction,
        spend_bundle.aggregated_signature,
        vault_transaction.as_ref(),
    )
    .await?
    else {
        debug!("Mempool item {transaction_id} was confirmed while it was being fetched");
        return Ok(false);
    };

    let removed = final_removals
        .lock()
        .expect("final removals lock")
        .contains(&transaction_id);

    // If the vault signed it, it can still be confirmed, so the transaction queue submits it again.
    if removed && vault_transaction.is_none() {
        debug!("Mempool item {transaction_id} left the mempool while it was being fetched");

        remove_failed_transaction(&wallet.db, transaction_id).await?;
        return Ok(true);
    }

    info!("Discovered mempool item {transaction_id} announced by peer {ip}");

    if !subscriptions.is_empty() {
        command_sender
            .send(SyncCommand::SubscribeCoins {
                coin_ids: subscriptions,
            })
            .await
            .ok();
    }

    Ok(true)
}

/// Whether a transaction is one of the vault's pending ones, which got a new ID when it was moved to
/// a newer coin of the vault.
async fn is_known_vault_transaction(
    wallet: &Wallet,
    coin_spends: &[CoinSpend],
) -> Result<bool, WalletError> {
    let Some(launcher_id) = wallet.kind.launcher_id() else {
        return Ok(false);
    };

    for item in wallet.db.mempool_items().await? {
        let known = wallet.db.mempool_coin_spends(item.hash).await?;

        if is_same_vault_transaction(launcher_id, &known, coin_spends) {
            return Ok(true);
        }
    }

    // The transaction queue takes care of the ones that aren't pending at the moment.
    Ok(wallet
        .db
        .vault_transactions()
        .await?
        .iter()
        .filter(|transaction| transaction.is_submitted)
        .any(|transaction| {
            is_same_vault_transaction(
                launcher_id,
                &transaction.spend_bundle.coin_spends,
                coin_spends,
            )
        }))
}

/// Removes pending transactions that left the mempool for good. Ones that were included in a
/// block are confirmed by their coin states instead, and ones dropped because the mempool was
/// full can still be included, so they're left for the transaction queue to submit again. So are
/// the transactions that a vault submitted, whose coins can't be used for anything else until they're final.
pub(super) async fn remove_mempool_items(
    wallet: &Wallet,
    removed_items: Vec<RemovedMempoolItem>,
    final_removals: &FinalRemovals,
    sync_sender: &mpsc::Sender<SyncEvent>,
) -> Result<(), WalletError> {
    let removed: Vec<(Bytes32, SyncEvent)> = removed_items
        .into_iter()
        .filter_map(
            |RemovedMempoolItem {
                 transaction_id,
                 reason,
             }| {
                let event = match reason {
                    MempoolRemoveReason::BlockInclusion | MempoolRemoveReason::PoolFull => {
                        return None;
                    }
                    // Another spend of the same coins won, which the frontend treats as a double
                    // spend and doesn't report as a failure, so only the coins are refreshed.
                    MempoolRemoveReason::Conflict => SyncEvent::CoinsUpdated,
                    MempoolRemoveReason::Expired => SyncEvent::TransactionFailed {
                        transaction_id,
                        error: Some(
                            "The transaction expired before it was included in a block".to_string(),
                        ),
                    },
                };
                Some((transaction_id, event))
            },
        )
        .collect();

    if removed.is_empty() {
        return Ok(());
    }

    // Recorded before the database is read, so a discovery batch that inserts one of these
    // after the read removes it again itself.
    final_removals
        .lock()
        .expect("final removals lock")
        .extend(removed.iter().map(|(transaction_id, _)| *transaction_id));

    let known: HashSet<Bytes32> = wallet
        .db
        .mempool_items()
        .await?
        .into_iter()
        .map(|item| item.hash)
        .collect();

    for (transaction_id, event) in removed {
        if !known.contains(&transaction_id) {
            continue;
        }

        if wallet.db.is_vault_transaction(transaction_id).await? {
            info!("The vault's transaction {transaction_id} left the mempool, but it's kept");
            continue;
        }

        info!("Mempool item {transaction_id} left the mempool for good");

        remove_failed_transaction(&wallet.db, transaction_id).await?;

        sync_sender.send(event).await.ok();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use chia_traits::Streamable;
    use chia_wallet_sdk::{
        chia::{
            protocol::{MempoolItemsAdded, Message, ProtocolMessageTypes},
            puzzle_types::offer::{NotarizedPayment, Payment},
        },
        driver::encode_offer,
        test::sign_transaction,
    };
    use sage_database::{OfferRow, OfferStatus, VaultCoin, VaultLayout};
    use test_log::test;
    use tokio::time::timeout;

    use crate::{
        FakeMempool, Offered, PendingVaultAction, PendingVaultSpend, Requested, RequestedCat,
        SyncEvent, TestWallet, VAULT_MESSAGE_MODE, WalletPeer, change, config, create, fund, key,
        open_vault, pay_through_settlement, sign_for_vault, spend_everyday_side, start,
        wait_for_sync, wait_for_vault,
    };

    use super::*;

    const MEMPOOL_PEER_IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1));

    /// Signs coin spends of `test`'s wallet without submitting them.
    async fn sign(test: &TestWallet, coin_spends: Vec<CoinSpend>) -> anyhow::Result<SpendBundle> {
        Ok(test
            .wallet
            .sign_transaction(
                SpendBundle::new(coin_spends, Signature::default()),
                &test.agg_sig,
                test.master_sk.clone(),
                false,
            )
            .await?)
    }

    /// Saves an offer without locking its coins.
    async fn save_offer(test: &TestWallet, offer: &SpendBundle) -> anyhow::Result<()> {
        let mut tx = test.wallet.db.tx().await?;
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
        tx.commit().await?;
        Ok(())
    }

    /// A signed spend bundle sending `from`'s XCH to `to`, which isn't submitted.
    async fn unsubmitted_send(
        from: &TestWallet,
        to: Bytes32,
        amount: u64,
    ) -> anyhow::Result<SpendBundle> {
        let coin_spends = from
            .wallet
            .send_xch(vec![(to, amount)], 0, vec![], None)
            .await?;
        sign(from, coin_spends).await
    }

    /// Announces the transactions from the wallet's peer, the way its message handler forwards
    /// them.
    async fn announce(test: &TestWallet, transaction_ids: Vec<Bytes32>) -> anyhow::Result<()> {
        test.sender
            .send(SyncCommand::HandleMessage {
                ip: test.peer.socket_addr().ip(),
                message: Message {
                    msg_type: ProtocolMessageTypes::MempoolItemsAdded,
                    id: None,
                    data: MempoolItemsAdded::new(transaction_ids).to_bytes()?.into(),
                },
            })
            .await?;
        Ok(())
    }

    /// Runs discovery batches that look transactions up in `mempool`.
    struct Discovery {
        state: Arc<Mutex<PeerState>>,
        mempool: Arc<FakeMempool>,
        final_removals: FinalRemovals,
        events: mpsc::Receiver<SyncEvent>,
        event_sender: mpsc::Sender<SyncEvent>,
        commands: mpsc::Receiver<SyncCommand>,
        command_sender: mpsc::Sender<SyncCommand>,
    }

    impl Discovery {
        async fn new(test: &TestWallet) -> Self {
            let state = Arc::new(Mutex::new(PeerState::default()));
            state
                .lock()
                .await
                .add_peer_at(MEMPOOL_PEER_IP, WalletPeer::new(test.peer.clone()));

            let (event_sender, events) = mpsc::channel(10);
            let (command_sender, commands) = mpsc::channel(10);

            Self {
                state,
                mempool: Arc::new(FakeMempool::default()),
                final_removals: FinalRemovals::default(),
                events,
                event_sender,
                commands,
                command_sender,
            }
        }

        async fn serving(test: &TestWallet, spend_bundles: Vec<SpendBundle>) -> Self {
            let discovery = Self::new(test).await;
            for spend_bundle in spend_bundles {
                discovery.mempool.add(spend_bundle);
            }
            discovery
        }

        /// Returns the ids of the lookups that missed, and of the ones deferred without being
        /// tried.
        async fn run(
            &self,
            test: &TestWallet,
            transaction_ids: &[Bytes32],
        ) -> anyhow::Result<(Vec<Bytes32>, Vec<Bytes32>)> {
            let lookups = transaction_ids
                .iter()
                .map(|&transaction_id| MempoolLookup {
                    item: AnnouncedMempoolItem {
                        ip: MEMPOOL_PEER_IP,
                        transaction_id,
                    },
                    misses: 0,
                })
                .collect();

            let unfinished = timeout(
                Duration::from_mins(1),
                discover_mempool_items(
                    test.wallet.clone(),
                    self.state.clone(),
                    self.mempool.clone(),
                    lookups,
                    self.final_removals.clone(),
                    self.event_sender.clone(),
                    self.command_sender.clone(),
                ),
            )
            .await?;

            let ids = |lookups: Vec<MempoolLookup>| {
                lookups
                    .into_iter()
                    .map(|lookup| lookup.item.transaction_id)
                    .collect()
            };

            Ok((ids(unfinished.missed), ids(unfinished.deferred)))
        }

        async fn remove(
            &self,
            test: &TestWallet,
            transaction_id: Bytes32,
            reason: MempoolRemoveReason,
        ) -> anyhow::Result<()> {
            remove_mempool_items(
                &test.wallet,
                vec![RemovedMempoolItem::new(transaction_id, reason)],
                &self.final_removals,
                &self.event_sender,
            )
            .await?;
            Ok(())
        }
    }

    #[test(tokio::test)]
    async fn announced_transactions_are_discovered_after_a_resync() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;
        let first = unsubmitted_send(&test, test.puzzle_hash, 1000).await?;
        let first_id = first.name();

        // A resync starts from an empty database, which knows nothing about the transaction.
        test.resync().await?;
        assert!(test.wallet.db.mempool_items().await?.is_empty());

        let other = test.next(500).await?;
        let second = unsubmitted_send(&other, test.puzzle_hash, 500).await?;
        let second_id = second.name();

        test.mempool.add(first);
        test.mempool.add(second);

        // The node may announce a transaction more than once.
        announce(&test, vec![first_id, first_id]).await?;
        test.wait_for_coins().await;

        let items = test.wallet.db.mempool_items_with_coins().await?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].hash, first_id);
        assert_eq!(items[0].spent.len(), 1);
        assert_eq!(items[0].created.len(), 1);

        // The coin it spends is pending, so it can't be spent again.
        assert!(test.wallet.db.selectable_xch_coins().await?.is_empty());

        // It's already in the node's mempool, so it isn't submitted again right away.
        assert!(
            test.wallet
                .db
                .mempool_items()
                .await?
                .iter()
                .all(|item| item.submitted_timestamp.is_some())
        );

        // A later announcement is fetched too, once the first batch has finished, and one
        // that's already known isn't inserted again.
        announce(&test, vec![first_id, second_id]).await?;
        test.wait_for_coins().await;

        let mut hashes: Vec<Bytes32> = test
            .wallet
            .db
            .mempool_items()
            .await?
            .into_iter()
            .map(|item| item.hash)
            .collect();
        hashes.sort();
        let mut expected = vec![first_id, second_id];
        expected.sort();
        assert_eq!(hashes, expected);

        Ok(())
    }

    #[test(tokio::test)]
    async fn transactions_the_source_does_not_have_yet_are_looked_up_again() -> anyhow::Result<()> {
        let mut test = TestWallet::new(0).await?;
        let other = test.next(1000).await?;

        let payment = unsubmitted_send(&other, test.puzzle_hash, 1000).await?;
        let payment_id = payment.name();

        announce(&test, vec![payment_id]).await?;

        // The source lags behind the node that announced it, so the first lookup misses.
        timeout(Duration::from_secs(10), async {
            while !test.mempool.lookups().contains(&payment_id) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        assert!(test.wallet.db.mempool_items().await?.is_empty());

        test.mempool.add(payment);
        timeout(Duration::from_secs(30), test.wait_for_coins()).await?;

        let items = test.wallet.db.mempool_items().await?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].hash, payment_id);
        assert_eq!(test.mempool.lookups(), vec![payment_id, payment_id]);

        Ok(())
    }

    #[test(tokio::test)]
    async fn incoming_payments_are_discovered_and_cleared_once_confirmed() -> anyhow::Result<()> {
        let mut test = TestWallet::new(0).await?;
        let other = test.next(1000).await?;

        let payment = unsubmitted_send(&other, test.puzzle_hash, 1000).await?;
        let payment_id = payment.name();

        let mut discovery = Discovery::serving(&test, vec![payment.clone()]).await;
        discovery.run(&test, &[payment_id]).await?;
        assert_eq!(discovery.events.try_recv()?, SyncEvent::CoinsUpdated);

        // Nothing of this wallet is spent, but the coin it's paid is shown as pending.
        let items = test.wallet.db.mempool_items_with_coins().await?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].hash, payment_id);
        assert!(items[0].spent.is_empty());
        assert_eq!(items[0].created.len(), 1);
        assert_eq!(items[0].created[0].coin.amount, 1000);

        // The coin it creates is the only link to it, so its coin state confirms it.
        other.push_bundle(payment).await?;
        test.wait_for_coins().await;

        assert!(test.wallet.db.mempool_items().await?.is_empty());
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        Ok(())
    }

    #[test(tokio::test)]
    async fn incoming_cats_are_discovered_and_subscribed_to() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let mut other = test.next(1000).await?;

        let (coin_spends, asset_id) = other.wallet.issue_cat(1000, 0, None).await?;
        other.transact(coin_spends).await?;
        other.wait_for_coins().await;

        // The CAT coin's puzzle hash isn't the wallet's, only its inner p2 puzzle hash is.
        let coin_spends = other
            .wallet
            .send_cat(
                asset_id,
                vec![(test.puzzle_hash, 1000)],
                0,
                true,
                vec![],
                None,
            )
            .await?;
        let payment = sign(&other, coin_spends).await?;
        let payment_id = payment.name();

        let mut discovery = Discovery::serving(&test, vec![payment]).await;
        discovery.run(&test, &[payment_id]).await?;

        let items = test.wallet.db.mempool_items_with_coins().await?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].created.len(), 1);
        let created = items[0].created[0].coin;
        assert_eq!(created.amount, 1000);

        // The CAT coin is subscribed to, so the wallet hears when it's created.
        let Some(SyncCommand::SubscribeCoins { coin_ids }) = discovery.commands.try_recv().ok()
        else {
            panic!("the CAT coin wasn't subscribed to");
        };
        assert_eq!(coin_ids, vec![created.coin_id()]);

        Ok(())
    }

    #[test(tokio::test)]
    async fn unrelated_mismatched_and_unanswered_transactions_are_ignored() -> anyhow::Result<()> {
        let test = TestWallet::new(1000).await?;
        let other = test.next(1000).await?;

        // Spends another wallet's coin and pays it back, so it doesn't involve this wallet.
        let unrelated = unsubmitted_send(&other, other.puzzle_hash, 1000).await?;
        let unrelated_id = unrelated.name();

        // The mempool answers with a spend bundle of this wallet, but not the one announced.
        let mismatched_id = Bytes32::new([7; 32]);

        // The mempool doesn't have it, such as when it was confirmed in the meantime.
        let unanswered_id = Bytes32::new([8; 32]);

        let mut discovery = Discovery::serving(&test, vec![unrelated]).await;
        discovery.mempool.add_as(
            mismatched_id,
            unsubmitted_send(&test, test.puzzle_hash, 1000).await?,
        );
        // Only the one that wasn't found is looked up again.
        let (missed, deferred) = discovery
            .run(&test, &[unrelated_id, mismatched_id, unanswered_id])
            .await?;
        assert_eq!(missed, vec![unanswered_id]);
        assert!(deferred.is_empty());

        assert!(test.wallet.db.mempool_items().await?.is_empty());
        assert!(discovery.events.try_recv().is_err());

        Ok(())
    }

    #[test(tokio::test)]
    async fn a_failing_source_defers_the_rest_of_the_batch() -> anyhow::Result<()> {
        let test = TestWallet::new(1000).await?;
        let spend_bundle = unsubmitted_send(&test, test.puzzle_hash, 1000).await?;
        let first = Bytes32::new([1; 32]);
        let second = spend_bundle.name();

        let discovery = Discovery::serving(&test, vec![spend_bundle]).await;
        discovery.mempool.fail();

        // Both are looked up again later, but only the first is tried now, so only it counts
        // as a miss.
        let (missed, deferred) = discovery.run(&test, &[first, second]).await?;
        assert_eq!(missed, vec![first]);
        assert_eq!(deferred, vec![second]);
        assert_eq!(discovery.mempool.lookups(), vec![first]);
        assert!(test.wallet.db.mempool_items().await?.is_empty());

        Ok(())
    }

    #[test(tokio::test)]
    async fn a_transaction_that_cannot_be_inserted_yet_is_looked_up_again() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let other = test.next(1000).await?;
        let payment = unsubmitted_send(&other, test.puzzle_hash, 1000).await?;
        let payment_id = payment.name();

        let discovery = Discovery::serving(&test, vec![payment]).await;

        // There's no peer to describe the coins it creates.
        discovery.state.lock().await.remove_peer(MEMPOOL_PEER_IP);

        let (missed, _) = discovery.run(&test, &[payment_id]).await?;
        assert_eq!(missed, vec![payment_id]);
        assert!(test.wallet.db.mempool_items().await?.is_empty());

        Ok(())
    }

    #[test(tokio::test)]
    async fn another_peer_is_used_when_the_announcing_peer_disconnected() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let other = test.next(1000).await?;
        let payment = unsubmitted_send(&other, test.puzzle_hash, 1000).await?;
        let payment_id = payment.name();

        let mut discovery = Discovery::serving(&test, vec![payment]).await;

        // The peer that announced it is gone, but the wallet is still connected to another.
        discovery.state.lock().await.remove_peer(MEMPOOL_PEER_IP);
        discovery.state.lock().await.add_peer_at(
            IpAddr::from([10, 0, 0, 2]),
            WalletPeer::new(test.peer.clone()),
        );

        discovery.run(&test, &[payment_id]).await?;
        assert_eq!(discovery.events.try_recv()?, SyncEvent::CoinsUpdated);
        assert_eq!(test.wallet.db.mempool_items().await?.len(), 1);

        Ok(())
    }

    #[test(tokio::test)]
    async fn a_transaction_confirmed_while_being_fetched_is_not_inserted() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;
        let spend_bundle = unsubmitted_send(&test, test.puzzle_hash, 1000).await?;
        let transaction_id = spend_bundle.name();

        // It's confirmed, and its coin states are synced, before the fetched copy is inserted.
        test.push_bundle(spend_bundle.clone()).await?;
        test.wait_for_coins().await;
        assert!(test.wallet.db.mempool_items().await?.is_empty());

        let mut discovery = Discovery::serving(&test, vec![spend_bundle]).await;
        discovery.run(&test, &[transaction_id]).await?;

        // Inserting it would have made the confirmed coin look pending again.
        assert!(test.wallet.db.mempool_items().await?.is_empty());
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert!(discovery.events.try_recv().is_err());

        Ok(())
    }

    #[test(tokio::test)]
    async fn a_payment_confirmed_while_being_fetched_is_not_inserted() -> anyhow::Result<()> {
        let mut test = TestWallet::new(0).await?;
        let other = test.next(1000).await?;

        // None of the coins it spends are this wallet's, so only the coin it creates shows
        // that it's confirmed.
        let payment = unsubmitted_send(&other, test.puzzle_hash, 1000).await?;
        let payment_id = payment.name();
        other.push_bundle(payment.clone()).await?;
        test.wait_for_coins().await;
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);

        let mut discovery = Discovery::serving(&test, vec![payment]).await;
        discovery.run(&test, &[payment_id]).await?;

        assert!(test.wallet.db.mempool_items().await?.is_empty());
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);
        assert!(discovery.events.try_recv().is_err());

        Ok(())
    }

    #[test(tokio::test)]
    async fn a_transaction_removed_while_being_fetched_is_removed_again() -> anyhow::Result<()> {
        let test = TestWallet::new(1000).await?;
        let spend_bundle = unsubmitted_send(&test, test.puzzle_hash, 1000).await?;
        let transaction_id = spend_bundle.name();

        let discovery = Discovery::serving(&test, vec![spend_bundle]).await;

        // The removal arrives before it's in the database, so there's nothing to remove yet.
        discovery
            .remove(&test, transaction_id, MempoolRemoveReason::Expired)
            .await?;
        discovery.run(&test, &[transaction_id]).await?;

        assert!(test.wallet.db.mempool_items().await?.is_empty());
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        Ok(())
    }

    #[test(tokio::test)]
    async fn only_final_removals_remove_transactions() -> anyhow::Result<()> {
        let test = TestWallet::new(1000).await?;
        let spend_bundle = unsubmitted_send(&test, test.puzzle_hash, 1000).await?;
        let transaction_id = spend_bundle.name();

        let mut discovery = Discovery::serving(&test, vec![spend_bundle]).await;

        for reason in [MempoolRemoveReason::Conflict, MempoolRemoveReason::Expired] {
            discovery.final_removals.lock().expect("lock").clear();
            discovery.run(&test, &[transaction_id]).await?;
            assert_eq!(discovery.events.try_recv()?, SyncEvent::CoinsUpdated);
            assert!(test.wallet.db.selectable_xch_coins().await?.is_empty());

            // It can still be confirmed, or included once there's room in the mempool.
            for reason in [
                MempoolRemoveReason::BlockInclusion,
                MempoolRemoveReason::PoolFull,
            ] {
                discovery.remove(&test, transaction_id, reason).await?;
            }
            assert_eq!(test.wallet.db.mempool_items().await?.len(), 1);
            assert!(discovery.events.try_recv().is_err());

            // A transaction the wallet doesn't have isn't reported.
            discovery
                .remove(&test, Bytes32::new([9; 32]), reason)
                .await?;
            assert!(discovery.events.try_recv().is_err());

            discovery.remove(&test, transaction_id, reason).await?;
            assert!(test.wallet.db.mempool_items().await?.is_empty());
            assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

            // Losing to a conflicting spend is a double spend, which isn't reported as a failure.
            let event = discovery.events.try_recv()?;
            if reason == MempoolRemoveReason::Expired {
                assert!(matches!(
                    event,
                    SyncEvent::TransactionFailed { transaction_id: id, error: Some(_) }
                        if id == transaction_id
                ));
            } else {
                assert_eq!(event, SyncEvent::CoinsUpdated);
            }
        }

        Ok(())
    }

    /// What a vault signs could still be confirmed after it leaves the mempool, so its coins aren't
    /// freed. And when it moves to a newer vault coin, it's still the same transaction.
    #[test(tokio::test)]
    async fn a_vault_transaction_is_kept_when_it_leaves_the_mempool() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let vault = create(&alice, config(1, 2), true).await?;
        let mut test = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
        wait_for_vault(&mut test, &vault).await?;
        fund(&mut test, &[1000]).await?;

        let coin_spends = test
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 1000)], 0, vec![], None)
            .await?;
        let spend_bundle = sign_for_vault(&test, coin_spends, &[key(1).sk]).await?;
        let transaction_id = spend_bundle.name();

        // The queue would submit it, so it's only inserted once it can't be anymore.
        let started = start(&alice, &vault, 2, config(3, 2)).await?;
        wait_for_vault(&mut test, &started).await?;
        test.push_bundle(spend_bundle.clone()).await?;

        let discovery = Discovery::new(&test).await;
        for reason in [MempoolRemoveReason::Conflict, MempoolRemoveReason::Expired] {
            discovery.remove(&test, transaction_id, reason).await?;
        }
        assert_eq!(test.wallet.db.mempool_items().await?.len(), 1);
        assert!(test.wallet.db.selectable_xch_coins().await?.is_empty());

        let stopped = change(&alice, &started, 1, config(1, 2), true).await?;
        let mut status = test.wallet.vault_status().await?;
        let history = &mut status.history;
        history.coins.last_mut().expect("a coin").spent_height = Some(1);
        history.coins.push(VaultCoin {
            coin: stopped.vault.coin,
            inner_puzzle_hash: Some(stopped.inner_puzzle_hash()),
            created_height: Some(1),
            spent_height: None,
            is_melted: false,
            is_settled: false,
            created_timestamp: None,
        });

        let pending = PendingVaultSpend::find(vault.launcher_id(), &spend_bundle.coin_spends)
            .expect("a vault spend");
        let PendingVaultAction::Submit(moved) =
            pending.action(&status, spend_bundle.coin_spends, 0)?
        else {
            panic!("the vault has its keys back");
        };
        let moved = SpendBundle::new(moved, spend_bundle.aggregated_signature);
        assert_ne!(moved.name(), transaction_id);
        assert!(is_known_vault_transaction(&test.wallet, &moved.coin_spends).await?);

        Ok(())
    }

    /// A connected app can submit what the vault signed for it by itself. It can still be confirmed
    /// after it leaves the mempool, no matter who submitted it.
    #[test(tokio::test)]
    async fn a_vault_transaction_is_kept_when_somebody_else_submitted_it() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let (_, test) = open_vault(&alice, &[1000, 1000]).await?;
        let db = &test.wallet.db;
        let coin = db.selectable_xch_coins().await?[0];
        let coin_spends = test
            .wallet
            .send_xch_with_coins(
                vec![(Bytes32::new([9; 32]), 1000)],
                0,
                vec![],
                None,
                vec![coin.coin_id()],
            )
            .await?;
        let signed = sign_for_vault(&test, coin_spends, &[key(1).sk]).await?;
        let transaction_id = signed.name();

        // It's kept either way, whether or not it was signed on this device.
        let discovery = Discovery::serving(&test, vec![signed.clone()]).await;
        discovery.run(&test, &[transaction_id]).await?;
        assert!(db.is_vault_transaction(transaction_id).await?);

        discovery
            .remove(&test, transaction_id, MempoolRemoveReason::Conflict)
            .await?;
        assert_eq!(db.mempool_items().await?.len(), 1);
        assert_eq!(db.selectable_xch_balance().await?, 1000);

        Ok(())
    }

    /// Only what the vault could have signed just now is kept. Anyone can sign for a puzzle that
    /// they made up, and whoever has a key that was replaced can still sign for its puzzle.
    #[test(tokio::test)]
    async fn a_vault_transaction_that_cannot_be_confirmed_isnt_kept() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let (vault, mut test) = open_vault(&alice, &[1000]).await?;
        let coin = test.wallet.db.selectable_xch_coins().await?[0];
        let made_up = vault.child(VaultLayout::Active(config(5, 6)));
        let soon = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 3600;

        for (vault, secret_key, expires_at, is_kept) in [
            (&vault, 1, soon, true),
            (&vault, 1, u64::MAX, false),
            (&made_up, 5, soon, false),
            (&vault, 1, soon, false),
        ] {
            // The last one is signed with a key that has been replaced.
            if !is_kept && expires_at == soon && secret_key == 1 {
                let changed = change(&alice, vault, 1, config(3, 2), true).await?;
                wait_for_vault(&mut test, &changed).await?;
            }

            let mut ctx = SpendContext::new();
            let coin_id = ctx.alloc(&coin.coin_id())?;
            let delegated = ctx.delegated_spend(
                Conditions::new()
                    .create_coin(vault.inner_puzzle_hash(), 1, Memos::None)
                    .send_message(VAULT_MESSAGE_MODE, Bytes::default(), vec![coin_id])
                    .assert_before_seconds_absolute(expires_at),
            )?;
            let secret_key = key(secret_key).sk;
            let spend = spend_everyday_side(
                &mut ctx,
                &vault.layout,
                delegated,
                &[secret_key.public_key()],
            )?;
            vault.vault.spend(&mut ctx, &spend)?;
            let coin_spends = ctx.take();
            let signature = sign_transaction(&coin_spends, &[secret_key])?;
            let transaction = test
                .wallet
                .discovered_vault_transaction(&SpendBundle::new(coin_spends, signature))
                .await?;
            assert_eq!(transaction.is_some(), is_kept);
        }

        Ok(())
    }

    /// Paying somebody through an offer isn't a trade if the vault insists on the payment. Without
    /// keeping the coin, it could be paid twice.
    #[test(tokio::test)]
    async fn a_payment_that_a_vault_insists_on_is_kept() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let (vault, test) = open_vault(&alice, &[1000]).await?;
        let coin = test.wallet.db.selectable_xch_coins().await?[0];
        let soon = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 3600;

        // Paying the vault itself like that is what a trade looks like.
        for (puzzle_hash, is_kept) in [(test.puzzle_hash, false), (Bytes32::new([9; 32]), true)] {
            let payment = NotarizedPayment::new(
                Bytes32::new([1; 32]),
                vec![Payment::new(puzzle_hash, 1000, Memos::None)],
            );
            let coin_spends = pay_through_settlement(&vault, coin, &payment, soon)?;
            let signed = sign_for_vault(&test, coin_spends, &[key(1).sk]).await?;
            let transaction = test.wallet.discovered_vault_transaction(&signed).await?;
            assert_eq!(transaction.is_some(), is_kept);
        }

        Ok(())
    }

    /// The vault's newest coin isn't known for a moment after the last one was spent.
    #[test(tokio::test)]
    async fn a_vault_transaction_is_kept_while_the_vault_moves_on() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let (_, test) = open_vault(&alice, &[1000]).await?;
        let coin_spends = test
            .wallet
            .send_xch(vec![(Bytes32::new([9; 32]), 1000)], 0, vec![], None)
            .await?;
        let signed = sign_for_vault(&test, coin_spends, &[key(1).sk]).await?;
        let status = test.wallet.vault_status().await?;
        let current = status.history.current().expect("a coin");

        let mut tx = test.wallet.db.tx().await?;
        tx.upsert_vault_coin(
            CoinState::new(current.coin, Some(1), current.created_height),
            current.inner_puzzle_hash,
        )
        .await?;
        tx.commit().await?;

        assert!(
            test.wallet
                .vault_status()
                .await?
                .history
                .current()
                .is_none()
        );
        assert!(test.wallet.is_vault_transaction(&signed).await?);

        Ok(())
    }

    /// Somebody else can take a vault's offer and then use their coins for something else. That's
    /// not a transaction that the vault submitted, so its coins are free again right away. That's
    /// also the case if this wallet doesn't have the offer, such as if another device made it.
    #[test(tokio::test)]
    async fn a_failed_taking_of_a_vault_offer_isnt_kept() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
        alice.transact(coin_spends).await?;
        wait_for_sync(&mut alice).await?;
        let (_, test) = open_vault(&alice, &[500]).await?;

        let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 100_000;
        let requested = RequestedCat {
            amount: 100,
            hidden_puzzle_hash: None,
        };
        let offer = test
            .wallet
            .make_offer(
                Offered {
                    xch: 500,
                    ..Default::default()
                },
                Requested {
                    cats: [(asset_id, requested)].into_iter().collect(),
                    ..Default::default()
                },
                Some(expires_at),
            )
            .await?;
        let offer = sign_for_vault(&test, offer.coin_spends, &[key(1).sk]).await?;
        let encoded = offer.clone();
        let taken = alice.wallet.take_offer(offer, 0).await?;
        let signed = alice
            .wallet
            .sign_transaction(
                taken.spend_bundle,
                &alice.agg_sig,
                alice.master_sk.clone(),
                false,
            )
            .await?;
        let taken = taken.offer.take(signed);
        let transaction_id = taken.name();

        // The taker spends the same coin on something else.
        let coin_spends = alice
            .wallet
            .send_cat(
                asset_id,
                vec![(Bytes32::new([5; 32]), 1000)],
                0,
                true,
                vec![],
                None,
            )
            .await?;
        alice.transact(coin_spends).await?;
        wait_for_sync(&mut alice).await?;

        for reason in [MempoolRemoveReason::Conflict, MempoolRemoveReason::Expired] {
            if reason == MempoolRemoveReason::Expired {
                save_offer(&test, &encoded).await?;
            }

            let discovery = Discovery::serving(&test, vec![taken.clone()]).await;
            discovery.run(&test, &[transaction_id]).await?;
            assert_eq!(test.wallet.db.selectable_xch_balance().await?, 0);

            discovery.remove(&test, transaction_id, reason).await?;
            assert!(test.wallet.db.mempool_items().await?.is_empty());
            assert_eq!(test.wallet.db.selectable_xch_balance().await?, 500);
        }

        assert!(test.wallet.db.vault_transactions().await?.is_empty());

        Ok(())
    }
}
