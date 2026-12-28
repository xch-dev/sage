use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use chia_wallet_sdk::{chia::protocol::CoinStateFilters, prelude::*};
use sage_database::{CoinHeights, DatabaseTx};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tracing::{info, warn};

use crate::{SyncCommand, Wallet, WalletError, WalletKind, WalletPeer, rewind_partial_offer};

use super::{PeerState, SyncEvent};

/// How many peaks a sync tries before falling back to genesis, when the peer rejects them as
/// reorged out. A reorg rarely goes deeper than the last peak, so this only bounds the round
/// trips spent on peaks that aren't on the chain, such as ones a peer on a fork claimed.
pub(super) const MAX_PEAK_FALLBACKS: usize = 3;

/// Recreated coins have no maker hint, and spent IDs are unsubscribed. Check the
/// first affected spend of each offer from genesis, since a delta can omit a coin
/// restored to unspent. Only the live coins need to remain subscribed.
pub(super) async fn replay_partial_offers(
    wallet: &Wallet,
    peer: &WalletPeer,
    fork: Option<u32>,
    checkpoint: Option<Bytes32>,
    events: &mpsc::Sender<SyncEvent>,
) -> Result<(), WalletError> {
    let ids = wallet.db.partial_offer_replay_coins(fork).await?;
    let Some(&first) = ids.first() else {
        return Ok(());
    };

    // On reconnect validate the starting peak before changing anything. Do
    // this before syncing maker puzzles, which can erase the payout history
    // even if the sync is interrupted before the remaining pages arrive.
    if let Some(hash) = checkpoint {
        peer.subscribe_coins(vec![first], fork, hash).await?;
    }

    let payouts = wallet.db.partial_offer_payouts(fork).await?;
    for batch in payouts.chunks(1000) {
        let mut missing: HashSet<_> = batch.iter().copied().collect();
        for state in peer
            .fetch_coins(batch.to_vec(), wallet.genesis_challenge)
            .await?
        {
            missing.remove(&state.coin.coin_id());
        }
        // A truncated batch isn't evidence that the omitted coins disappeared.
        for id in missing.clone() {
            if peer
                .fetch_optional_coin(id, wallet.genesis_challenge)
                .await?
                .is_some()
            {
                missing.remove(&id);
            }
        }
        if !missing.is_empty() {
            let mut tx = wallet.db.tx().await?;
            for id in missing {
                tx.delete_coin(id).await?;
            }
            tx.commit().await?;
        }
    }

    for batch in ids.chunks(1000) {
        let states = peer
            .subscribe_coins(batch.to_vec(), None, wallet.genesis_challenge)
            .await?;
        let mut remove: HashSet<_> = batch.iter().copied().collect();
        let mut updates = Vec::new();
        let mut tx = wallet.db.tx().await?;
        // The first spend above a known fork must have an input on the
        // common chain. Don't checkpoint an incomplete reply for that input.
        if let Some(fork) = fork {
            let received: HashSet<_> = states.iter().map(|s| s.coin.coin_id()).collect();
            for id in remove.difference(&received) {
                if tx
                    .coin_heights(*id)
                    .await?
                    .and_then(|h| h.created_height)
                    .is_some_and(|height| height <= fork)
                {
                    return Err(WalletError::MissingCoin(*id));
                }
            }
        }
        wallet
            .offer_replay_generation
            .fetch_add(1, Ordering::Relaxed);
        for state in states {
            let id = state.coin.coin_id();
            if !remove.contains(&id) || tx.partial_offer_for_coin(id).await?.is_none() {
                continue;
            }
            if let Some(height) = state.created_height {
                tx.insert_height(height).await?;
            }
            if let Some(height) = state.spent_height {
                tx.insert_height(height).await?;
            } else {
                remove.remove(&id);
            }
            tx.insert_coin(state).await?;
            // Forget the old branch even for identical spend heights. The puzzle queue
            // follows the winning spend and subscribes to each recreated child.
            if let Some(update) = rewind_partial_offer(
                &mut tx,
                CoinState::new(state.coin, None, state.created_height),
            )
            .await?
            {
                if state.spent_height.is_none() {
                    updates.push(update);
                }
            } else {
                tx.set_children_unsynced(id).await?;
            }
        }
        tx.commit().await?;
        if !remove.is_empty() {
            peer.unsubscribe_coins(remove.into_iter().collect()).await?;
        }
        events.send(SyncEvent::CoinsUpdated).await.ok();
        for (offer_id, status) in updates {
            events
                .send(SyncEvent::OfferUpdated { offer_id, status })
                .await
                .ok();
        }
    }
    Ok(())
}

pub async fn sync_wallet(
    wallet: Arc<Wallet>,
    peer: WalletPeer,
    state: Arc<Mutex<PeerState>>,
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
    delta_sync: bool,
) -> Result<(), WalletError> {
    info!("Starting sync against peer {}", peer.socket_addr());

    // Puzzle hashes that haven't been fully synced yet, such as ones added while the wallet was
    // closed or whose sync was interrupted, are synced from the start rather than the last peak.
    //
    // Puzzle hashes can be added while this runs, so the custody list is read first. One added
    // in between isn't in it, so it's left unsynced for the subscription that adds it, rather
    // than being synced from the last peak and marked synced.
    let custody_p2_puzzle_hashes = wallet.db.custody_p2_puzzle_hashes().await?;

    let unsynced: HashSet<Bytes32> = wallet
        .db
        .unsynced_custody_p2_puzzle_hashes()
        .await?
        .into_iter()
        .collect();

    let (unsynced, p2_puzzle_hashes): (Vec<Bytes32>, Vec<Bytes32>) = custody_p2_puzzle_hashes
        .into_iter()
        .partition(|p2_puzzle_hash| unsynced.contains(p2_puzzle_hash));

    let coin_ids = wallet.db.subscription_coin_ids().await?;

    // The last peak is the peer's claim when a previous sync finished, so it may have been
    // reorged out since. Peers reject syncing from a block that isn't on their chain, so fall
    // back to an earlier peak, a few times at most, and then to genesis. Genesis can't be
    // reorged out, so a rejection there is treated as the peer's fault and it's banned, as is a
    // rejection of a later page. An honest peer only sends one of those if its chain reorgs
    // while the pages are being fetched, which is rare. Invalidate rejected checkpoints
    // before writing any earlier history, since a replay can be interrupted between pages.
    let mut start = if delta_sync {
        wallet.db.latest_peak().await?
    } else {
        None
    };
    let mut rejections = 0;

    loop {
        if start.is_none() {
            // A bounded fallback can skip older checkpoints the peer never tested.
            wallet.db.remove_peaks_from(0).await?;
        }
        let result = sync_from_peak(
            &wallet,
            &peer,
            start,
            &coin_ids,
            &p2_puzzle_hashes,
            &sync_sender,
            &command_sender,
        )
        .await;

        match (result, start) {
            (Err(WalletError::Reorg), Some((height, header_hash))) => {
                warn!(
                    "Peak {height} with header hash {header_hash} isn't on peer {}'s chain, \
                     syncing from an earlier one",
                    peer.socket_addr()
                );
                // A delta omits a coin created before the common peak whose later spend
                // was undone. Only resume if the older peak still covers our coin history.
                // Otherwise clear *all* checkpoints together before replay, so an interrupted
                // retry cannot resume from a checkpoint that would omit the restored coin.
                rejections += 1;
                start = if rejections < MAX_PEAK_FALLBACKS
                    && let Some(earlier) = wallet.db.latest_peak_below(height).await?
                    && earlier.0 >= wallet.db.latest_coin_height().await?
                {
                    wallet.db.remove_peaks_from(height).await?;
                    Some(earlier)
                } else {
                    None
                };
            }
            (result, _) => {
                result?;
                break;
            }
        }
    }

    for batch in unsynced.chunks(1000) {
        sync_puzzle_hashes(
            &wallet,
            &peer,
            None,
            wallet.genesis_challenge,
            batch,
            sync_sender.clone(),
            command_sender.clone(),
        )
        .await?;
    }

    loop {
        let mut tx = wallet.db.tx().await?;
        let derivations = auto_insert_unhardened_derivations(&wallet, &mut tx).await?;
        let next_index = tx.derivation_index(false).await?;
        tx.commit().await?;

        if derivations.is_empty() {
            break;
        }

        info!("Inserted {} derivations", derivations.len());

        sync_sender
            .send(SyncEvent::DerivationIndex { next_index })
            .await
            .ok();

        for batch in derivations.chunks(1000) {
            sync_puzzle_hashes(
                &wallet,
                &peer,
                None,
                wallet.genesis_challenge,
                batch,
                sync_sender.clone(),
                command_sender.clone(),
            )
            .await?;
        }
    }

    // A restored clawback or asset was spent when we chose the initial ID
    // subscriptions. Its puzzle hash alone may not deliver its next spend.
    let subscribed: HashSet<_> = coin_ids.into_iter().collect();
    let mut restored = wallet.db.subscription_coin_ids().await?;
    restored.retain(|id| !subscribed.contains(id));
    for batch in restored.chunks(1000) {
        resubscribe_restored(
            &wallet,
            batch,
            peer.subscribe_coins(batch.to_vec(), None, wallet.genesis_challenge),
            &sync_sender,
            &command_sender,
        )
        .await?;
    }

    if delta_sync {
        if let Some((height, header_hash)) = state.lock().await.peak_of(peer.socket_addr().ip()) {
            info!(
                "Updating peak from peer to {} with header hash {}",
                height, header_hash
            );

            wallet
                .db
                .insert_block(height, header_hash, None, true)
                .await?;
        } else {
            warn!("No peak found");
        }
    }

    Ok(())
}

/// Syncs the coins and puzzle hashes the wallet has already synced, from a peak or, without
/// one, from genesis.
async fn sync_from_peak(
    wallet: &Wallet,
    peer: &WalletPeer,
    start: Option<(u32, Bytes32)>,
    coin_ids: &[Bytes32],
    p2_puzzle_hashes: &[Bytes32],
    sync_sender: &mpsc::Sender<SyncEvent>,
    command_sender: &mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    let (start_height, start_header_hash) = start.map_or_else(
        || (None, wallet.genesis_challenge),
        |(height, header_hash)| (Some(height), header_hash),
    );

    let spends = match start_height {
        Some(height) => wallet.db.spends_after(height).await?,
        // Genesis puzzle queries cover ordinary coins, but can miss an
        // unhinted clawback or asset that was spent on the old branch.
        None => wallet.db.spent_subscription_coin_ids().await?,
    };

    replay_partial_offers(
        wallet,
        peer,
        start_height,
        start.map(|(_, hash)| hash),
        sync_sender,
    )
    .await?;

    sync_coin_ids(
        wallet,
        peer,
        start_height,
        start_header_hash,
        coin_ids,
        sync_sender.clone(),
        command_sender.clone(),
        false,
    )
    .await?;

    for batch in p2_puzzle_hashes.chunks(1000) {
        sync_puzzle_hashes(
            wallet,
            peer,
            start_height,
            start_header_hash,
            batch,
            sync_sender.clone(),
            command_sender.clone(),
        )
        .await?;
    }

    // A live update or interrupted delta can leave a spend above even an accepted
    // checkpoint. The winning chain omits an unchanged input. Recheck just these IDs
    // from genesis instead of replaying the whole wallet on every active reconnect.
    for batch in spends.chunks(1000) {
        let expected = wallet.db.coin_heights_by_ids(batch).await?;
        let states = peer
            .fetch_coins(batch.to_vec(), wallet.genesis_challenge)
            .await?;
        apply_replayed_spends(
            wallet,
            expected,
            states,
            start_height,
            sync_sender,
            command_sender,
        )
        .await?;
    }

    // A restored input can leave its old change in the wallet. A missing puzzle
    // response alone isn't evidence of removal. Check each contradictory child by ID.
    for batch in wallet
        .db
        .conflicting_change(start_height)
        .await?
        .chunks(1000)
    {
        let mut missing = Vec::new();
        for &id in batch {
            if peer
                .fetch_optional_coin(id, wallet.genesis_challenge)
                .await?
                .is_none()
            {
                missing.push(id);
            }
        }
        if !missing.is_empty() {
            let mut tx = wallet.db.tx().await?;
            for id in missing {
                tx.remove_orphaned_change(id).await?;
            }
            tx.commit().await?;
            sync_sender.send(SyncEvent::CoinsUpdated).await.ok();
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn sync_coin_ids(
    wallet: &Wallet,
    peer: &WalletPeer,
    start_height: Option<u32>,
    start_header_hash: Bytes32,
    coin_ids: &[Bytes32],
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
    only_send_event_if_spent: bool,
) -> Result<(), WalletError> {
    for (i, coin_ids) in coin_ids.chunks(10000).enumerate() {
        if i != 0 {
            sleep(Duration::from_millis(500)).await;
        }

        info!(
            "Subscribing to {} coins from peer {}",
            coin_ids.len(),
            peer.socket_addr()
        );

        let coin_states = peer
            .subscribe_coins(coin_ids.to_vec(), start_height, start_header_hash)
            .await?;

        info!("Received {} coin states", coin_states.len());

        if coin_states
            .iter()
            .any(|cs| cs.spent_height.is_some() || !only_send_event_if_spent)
        {
            incremental_sync(wallet, coin_states, true, &sync_sender, &command_sender).await?;
        }
    }

    Ok(())
}

async fn sync_puzzle_hashes(
    wallet: &Wallet,
    peer: &WalletPeer,
    start_height: Option<u32>,
    start_header_hash: Bytes32,
    puzzle_hashes: &[Bytes32],
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    if puzzle_hashes.is_empty() {
        return Ok(());
    }

    let mut prev_height = start_height;
    let mut prev_header_hash = start_header_hash;

    loop {
        info!(
            "Subscribing to {} puzzle hashes at height {:?} and header hash {} from peer {}",
            puzzle_hashes.len(),
            prev_height,
            prev_header_hash,
            peer.socket_addr()
        );

        let data = peer
            .subscribe_puzzles(
                puzzle_hashes.to_vec(),
                prev_height,
                prev_header_hash,
                CoinStateFilters::new(true, true, true, 0),
            )
            .await?;

        info!("Received {} coin states", data.coin_states.len());

        if !data.coin_states.is_empty() {
            incremental_sync(
                wallet,
                data.coin_states,
                true,
                &sync_sender,
                &command_sender,
            )
            .await?;
        }

        prev_height = Some(data.height);
        prev_header_hash = data.header_hash;

        if data.is_finished {
            break;
        }
    }

    // Only once every page has been synced. Puzzle hashes synced from the last peak were already
    // synced before, so marking them again changes nothing.
    wallet.db.mark_p2_puzzles_synced(puzzle_hashes).await?;

    Ok(())
}

pub(super) async fn resubscribe_restored(
    wallet: &Wallet,
    restored: &[Bytes32],
    subscribe: impl Future<Output = Result<Vec<CoinState>, WalletError>>,
    sync_sender: &mpsc::Sender<SyncEvent>,
    command_sender: &mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    let expected = wallet.db.coin_heights_by_ids(restored).await?;
    let states = subscribe.await?;
    apply_replayed_spends(wallet, expected, states, None, sync_sender, command_sender).await
}

pub(super) async fn apply_replayed_spends(
    wallet: &Wallet,
    mut expected: HashMap<Bytes32, CoinHeights>,
    states: Vec<CoinState>,
    checkpoint: Option<u32>,
    sync_sender: &mpsc::Sender<SyncEvent>,
    command_sender: &mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    let mut changed = Vec::new();
    for state in states {
        if let Some(old) = expected.remove(&state.coin.coin_id())
            && (old.spent_height != state.spent_height
                || old.created_height != state.created_height)
        {
            changed.push((old, state));
        }
    }
    // A creation after the common checkpoint may itself have been orphaned.
    if let Some(height) = checkpoint
        && expected
            .values()
            .any(|old| old.created_height.is_some_and(|h| h <= height))
    {
        return Err(WalletError::PeerMisbehaved);
    }
    if changed.is_empty() {
        return Ok(());
    }

    // A live update may have arrived while the request was in flight. Check
    // only changed rows, under the same write lock used to apply the replay.
    let mut tx = wallet.db.tx().await?;
    let mut updates = Vec::new();
    for (old, state) in changed {
        if tx.coin_heights(state.coin.coin_id()).await? == Some(old) {
            updates.push(state);
        }
    }
    if updates.is_empty() {
        return Ok(());
    }
    incremental_sync_in_tx(wallet, tx, updates, true, sync_sender, command_sender).await
}

pub async fn incremental_sync(
    wallet: &Wallet,
    coin_states: Vec<CoinState>,
    derive_automatically: bool,
    sync_sender: &mpsc::Sender<SyncEvent>,
    command_sender: &mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    incremental_sync_in_tx(
        wallet,
        wallet.db.tx().await?,
        coin_states,
        derive_automatically,
        sync_sender,
        command_sender,
    )
    .await
}

async fn incremental_sync_in_tx(
    wallet: &Wallet,
    mut tx: DatabaseTx<'_>,
    coin_states: Vec<CoinState>,
    derive_automatically: bool,
    sync_sender: &mpsc::Sender<SyncEvent>,
    command_sender: &mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    let mut confirmed_transactions = HashSet::new();
    let mut offer_updates = Vec::new();

    for &coin_state in &coin_states {
        if coin_state.created_height.is_none() {
            let id = coin_state.coin.coin_id();
            // A late or repeated removal must never recreate an orphan as an
            // owned output. Locally pending transactions already have a row.
            if tx.coin_heights(id).await?.is_none() {
                continue;
            }
            if tx.remove_orphaned_offer_payout(id).await? {
                continue;
            }
        }
        if let Some(height) = coin_state.created_height {
            tx.insert_height(height).await?;
        }

        if let Some(height) = coin_state.spent_height {
            tx.insert_height(height).await?;
        }

        tx.insert_coin(coin_state).await?;

        if let Some(update) = rewind_partial_offer(&mut tx, coin_state).await? {
            offer_updates.push(update);
        }

        if tx
            .is_custody_p2_puzzle_hash(coin_state.coin.puzzle_hash)
            .await?
        {
            tx.update_coin(
                coin_state.coin.coin_id(),
                Bytes32::default(),
                coin_state.coin.puzzle_hash,
            )
            .await?;
        }

        if let Some(height) = coin_state.created_height {
            // A coin can only be created by spending its parent, so mark the parent spent now
            // rather than letting it look unspent until its own coin state arrives. Other inputs
            // of our mempool items can't be assumed spent, since a different spend bundle may
            // have created this coin.
            tx.mark_coin_spent(coin_state.coin.parent_coin_info, height)
                .await?;

            confirmed_transactions.extend(
                tx.mempool_items_for_output(coin_state.coin.coin_id())
                    .await?,
            );
        }

        if coin_state.spent_height.is_some() {
            confirmed_transactions.extend(
                tx.mempool_items_for_input(coin_state.coin.coin_id())
                    .await?,
            );
        }
    }

    for mempool_item_id in confirmed_transactions {
        tx.remove_mempool_item(mempool_item_id).await?;
    }

    let mut new_derivations = Vec::new();

    if derive_automatically {
        new_derivations = auto_insert_unhardened_derivations(wallet, &mut tx).await?;
    }

    let next_index = tx.derivation_index(false).await?;

    tx.commit().await?;

    if !coin_states.is_empty() {
        sync_sender.send(SyncEvent::CoinsUpdated).await.ok();
    }

    for (offer_id, status) in offer_updates {
        sync_sender
            .send(SyncEvent::OfferUpdated { offer_id, status })
            .await
            .ok();
    }

    if !new_derivations.is_empty() {
        sync_sender
            .send(SyncEvent::DerivationIndex { next_index })
            .await
            .ok();

        // The sync manager calls this inline while handling a CoinStateUpdate, and it is the
        // only reader of `command_sender`. Awaiting a send on a full channel here would wait for
        // a reader that is blocked on this very send, freezing sync (and every RPC that sends a
        // command while holding the Sage lock) until restart. Hand a full channel off instead.
        let command = SyncCommand::SubscribePuzzles {
            puzzle_hashes: new_derivations,
        };
        if let Err(mpsc::error::TrySendError::Full(command)) = command_sender.try_send(command) {
            warn!(
                "Sync command queue is full; deferring a puzzle subscription so the sync manager \
                 is not left waiting on its own queue"
            );
            let command_sender = command_sender.clone();
            tokio::spawn(async move {
                command_sender.send(command).await.ok();
            });
        }
    }

    Ok(())
}

async fn auto_insert_unhardened_derivations(
    wallet: &Wallet,
    tx: &mut DatabaseTx<'_>,
) -> Result<Vec<Bytes32>, WalletError> {
    // Only BLS wallets derive addresses. Watch wallets sync just their external p2 puzzles.
    if !matches!(wallet.kind, WalletKind::Bls { .. }) {
        return Ok(Vec::new());
    }

    let mut derivations = Vec::new();
    let mut next_index = tx.derivation_index(false).await?;

    let max_index = tx.unused_derivation_index(false).await?;

    while max_index + 500 >= next_index {
        derivations.extend(
            wallet
                .insert_unhardened_derivations(tx, next_index..next_index + 500)
                .await?,
        );

        next_index += 500;
    }

    Ok(derivations)
}

pub async fn add_new_subscriptions(
    wallet: &Wallet,
    peer: &WalletPeer,
    coin_ids: Vec<Bytes32>,
    puzzle_hashes: Vec<Bytes32>,
    sync_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
) -> Result<(), WalletError> {
    for batch in coin_ids.chunks(1000) {
        sync_coin_ids(
            wallet,
            peer,
            None,
            wallet.genesis_challenge,
            batch,
            sync_sender.clone(),
            command_sender.clone(),
            true,
        )
        .await?;
    }

    for batch in puzzle_hashes.chunks(1000) {
        sync_puzzle_hashes(
            wallet,
            peer,
            None,
            wallet.genesis_challenge,
            batch,
            sync_sender.clone(),
            command_sender.clone(),
        )
        .await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::chia::bls::master_to_wallet_unhardened_intermediate;
    use sage_database::{Database, SharedDatabase};
    use sqlx::{SqlitePool, migrate};
    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn incremental_sync_does_not_wait_on_a_full_command_queue() -> anyhow::Result<()> {
        let pool = SqlitePool::connect("file:incremental_sync_full_queue?mode=memory&cache=shared")
            .await?;
        migrate!("../../migrations").run(&pool).await?;
        let db = Database::new(pool);
        db.run_rust_migrations("TXCH".to_string()).await?;

        let shared_pool = SqlitePool::connect("sqlite::memory:").await?;
        migrate!("../../migrations").run(&shared_pool).await?;

        let pk = BlsPair::default().sk.public_key();
        let wallet = Wallet::new(
            db,
            SharedDatabase::new(shared_pool),
            pk.get_fingerprint(),
            WalletKind::Bls {
                intermediate_pk: master_to_wallet_unhardened_intermediate(&pk),
            },
            TESTNET11_CONSTANTS.genesis_challenge,
            AggSigConstants::new(TESTNET11_CONSTANTS.agg_sig_me_additional_data),
            None,
        );

        // The sync manager is the queue's only reader, so while it runs incremental_sync
        // nothing drains the queue. A full queue must not stop it.
        let (command_sender, mut command_receiver) = mpsc::channel(1);
        command_sender
            .send(SyncCommand::SetDiscoverPeers(true))
            .await?;
        let (event_sender, _event_receiver) = mpsc::channel(10);

        // A wallet with no derivations always derives new ones, so this reaches the send.
        timeout(
            Duration::from_secs(10),
            incremental_sync(&wallet, Vec::new(), true, &event_sender, &command_sender),
        )
        .await
        .expect("incremental_sync waited on the full command queue")?;

        assert!(matches!(
            command_receiver.recv().await,
            Some(SyncCommand::SetDiscoverPeers(true))
        ));
        assert!(matches!(
            timeout(Duration::from_secs(10), command_receiver.recv()).await?,
            Some(SyncCommand::SubscribePuzzles { puzzle_hashes }) if !puzzle_hashes.is_empty()
        ));

        Ok(())
    }

    #[tokio::test]
    async fn watch_wallets_never_derive_or_spend() -> anyhow::Result<()> {
        let pool = SqlitePool::connect("file:watch_never_derives?mode=memory&cache=shared").await?;
        migrate!("../../migrations").run(&pool).await?;
        let db = Database::new(pool);
        db.run_rust_migrations("TXCH".to_string()).await?;

        let shared_pool = SqlitePool::connect("sqlite::memory:").await?;
        migrate!("../../migrations").run(&shared_pool).await?;

        let watched = Bytes32::new([2; 32]);
        let mut tx = db.tx().await?;
        tx.insert_external_p2_puzzle(watched).await?;
        tx.commit().await?;

        let wallet = Wallet::new(
            db,
            SharedDatabase::new(shared_pool),
            1,
            WalletKind::Watch,
            TESTNET11_CONSTANTS.genesis_challenge,
            AggSigConstants::new(TESTNET11_CONSTANTS.agg_sig_me_additional_data),
            None,
        );

        // Watched puzzle hashes count as the wallet's own, so they're synced.
        assert_eq!(wallet.db.custody_p2_puzzle_hashes().await?, [watched]);
        assert!(wallet.db.is_custody_p2_puzzle_hash(watched).await?);

        // Until it's been synced from the start to the end, it's synced from the start.
        assert_eq!(
            wallet.db.unsynced_custody_p2_puzzle_hashes().await?,
            [watched]
        );
        wallet.db.mark_p2_puzzles_synced(&[watched]).await?;
        assert!(
            wallet
                .db
                .unsynced_custody_p2_puzzle_hashes()
                .await?
                .is_empty()
        );

        let (command_sender, mut command_receiver) = mpsc::channel(10);
        let (event_sender, mut event_receiver) = mpsc::channel(10);

        incremental_sync(&wallet, Vec::new(), true, &event_sender, &command_sender).await?;

        assert!(command_receiver.try_recv().is_err(), "it subscribed");
        assert!(event_receiver.try_recv().is_err(), "it sent an event");
        assert_eq!(wallet.db.max_derivation_index(false).await?, None);

        let mut tx = wallet.db.tx().await?;
        assert!(matches!(
            wallet.insert_unhardened_derivations(&mut tx, 0..10).await,
            Err(WalletError::DerivationsNotSupported)
        ));
        tx.commit().await?;

        assert!(matches!(
            wallet.p2_puzzle_hashes(1, false, true).await,
            Err(WalletError::DerivationsNotSupported)
        ));
        assert!(matches!(
            wallet.change_p2_puzzle_hash().await,
            Err(WalletError::WatchOnly)
        ));

        let mut ctx = SpendContext::new();
        assert!(matches!(
            wallet.spend(&mut ctx, Vec::new(), &[]).await,
            Err(WalletError::WatchOnly)
        ));
        assert!(matches!(
            wallet.finalize_clawback(Vec::new(), 0).await,
            Err(WalletError::WatchOnly)
        ));

        Ok(())
    }
}
