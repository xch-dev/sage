//! What the transaction queue does with a vault's transactions.

use std::{
    net::IpAddr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::chia::{
    protocol::{CoinStateUpdate, Message, ProtocolMessageTypes},
    traits::Streamable,
};
use test_log::test;
use tokio::{
    sync::mpsc::{self, Receiver},
    time::{sleep, timeout},
};

use crate::{
    SyncCommand, SyncEvent, TransactionQueue, VAULT_MESSAGE_MODE, WAIT, add_peer_elsewhere,
    announce, config, finish, open_vault, push, reorg, snapshot, spend_everyday_side, start,
    vault_transaction_coin_ids, wait_for_balance,
};

use super::*;

const TARGET: Bytes32 = Bytes32::new([9; 32]);

async fn pay_with(wallet: &TestWallet, coin: Coin) -> anyhow::Result<SpendBundle> {
    let coin_spends = wallet
        .wallet
        .send_xch_with_coins(
            vec![(TARGET, coin.amount)],
            0,
            Vec::new(),
            None,
            vec![coin.coin_id()],
        )
        .await?;

    sign_for_vault(wallet, coin_spends, &[key(1).sk]).await
}

/// Runs the queue of a wallet that isn't being synced, with the peers of another one.
async fn run_queue(wallet: &TestWallet, peers: &TestWallet) -> anyhow::Result<Receiver<SyncEvent>> {
    let (event_sender, events) = mpsc::channel(10);
    let (command_sender, _commands) = mpsc::channel(10);

    let queue = TransactionQueue::new(
        wallet.wallet.db.clone(),
        peers.state.clone(),
        event_sender,
        command_sender,
        wallet.wallet.genesis_challenge,
        wallet.wallet.kind.launcher_id(),
    );

    timeout(
        Duration::from_secs(3),
        queue.start(Duration::from_millis(100)),
    )
    .await
    .expect_err("it doesn't stop by itself");

    Ok(events)
}

async fn mine(test: &TestWallet, blocks: u32) -> anyhow::Result<()> {
    for _ in 0..blocks {
        test.sim.lock().await.create_block();
    }

    let height = test.sim.lock().await.height();
    announce(test, height).await?;

    timeout(Duration::from_secs(10), async {
        while test.state.lock().await.peak().map(|(height, _)| height) != Some(height) {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;

    Ok(())
}

/// When Sage is opened again, the queue can run before the coins are synced. So the coins are what
/// tells whether a transaction expired, or was confirmed in the meantime.
#[test(tokio::test)]
async fn test_confirmed_transaction_isnt_reported_as_expired() -> anyhow::Result<()> {
    for is_confirmed in [true, false] {
        let alice = TestWallet::new(0).await?;
        let (_, wallet) = open_vault(&alice, &[1000, 1000]).await?;
        wallet.wallet.set_transaction_expiration(3);

        let db = &wallet.wallet.db;
        let coin = db.selectable_xch_coins().await?[0];
        let bundle = pay_with(&wallet, coin).await?;

        // It's saved, and then Sage is closed.
        wallet.state.lock().await.reset();
        let peer = alice.state.lock().await.acquire_peer().expect("a peer");
        wallet
            .wallet
            .insert_submitted_transaction(&peer, bundle.clone(), true)
            .await?;

        if is_confirmed {
            alice.sim.lock().await.new_transaction(bundle)?;
        }

        sleep(Duration::from_secs(4)).await;
        mine(&alice, VAULT_FINAL_BLOCKS + 1).await?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        alice.state.lock().await.set_block_timestamp(now);

        let mut events = run_queue(&wallet, &alice).await?;

        if is_confirmed {
            assert!(events.try_recv().is_err(), "it was paid");
            assert_eq!(db.selectable_xch_balance().await?, 1000);
            assert_eq!(db.vault_transactions().await?.len(), 1);
        } else {
            assert!(matches!(
                events.try_recv()?,
                SyncEvent::TransactionFailed { .. }
            ));
            assert_eq!(db.selectable_xch_balance().await?, 2000);
            assert!(db.vault_transactions().await?.is_empty());
        }
    }

    Ok(())
}

/// A coin that comes with a transaction can be spent on its own, and another one can take its place.
/// So that doesn't tell anything about what the vault signed.
#[test(tokio::test)]
async fn test_other_coins_dont_free_what_the_vault_signed() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let coin = wallet.wallet.db.selectable_xch_coins().await?[0];
    let launcher_id = wallet.wallet.launcher_id()?;

    // Anyone can spend this one, and pays the vault with it.
    let mut ctx = SpendContext::new();
    let puzzle = ctx.alloc(&1)?;
    let other = alice
        .sim
        .lock()
        .await
        .new_coin(ctx.tree_hash(puzzle).into(), 1);
    let conditions = Conditions::new().create_coin(wallet.puzzle_hash, 1, Memos::None);
    let solution = ctx.alloc(&conditions)?;
    ctx.spend(other, Spend::new(puzzle, solution))?;
    let payment = ctx.take();

    let mut bundle = pay_with(&wallet, coin).await?;
    bundle.coin_spends.extend(payment.clone());
    assert_eq!(
        vault_transaction_coin_ids(launcher_id, &bundle.coin_spends)?,
        vec![coin.coin_id()]
    );

    // It doesn't matter either if one of them is what makes the vault's coin.
    let parent = Coin::new(Bytes32::new([3; 32]), ctx.tree_hash(puzzle).into(), 1000);
    let conditions = Conditions::new().create_coin(wallet.puzzle_hash, 1000, Memos::None);
    let solution = ctx.alloc(&conditions)?;
    ctx.spend(parent, Spend::new(puzzle, solution))?;
    let mut coin_spends = ctx.take();
    let child = Coin::new(parent.coin_id(), wallet.puzzle_hash, 1000);
    let coin_id = ctx.alloc(&child.coin_id())?;
    let delegated = ctx.delegated_spend(
        Conditions::new()
            .create_coin(vault.inner_puzzle_hash(), 1, Memos::None)
            .send_message(VAULT_MESSAGE_MODE, Bytes::default(), vec![coin_id]),
    )?;
    let spend = spend_everyday_side(&mut ctx, &vault.layout, delegated, &[key(1).pk])?;
    vault.vault.spend(&mut ctx, &spend)?;
    coin_spends.extend(ctx.take());
    assert_eq!(
        vault_transaction_coin_ids(launcher_id, &coin_spends)?,
        vec![child.coin_id()]
    );

    wallet.wallet.hold_signed_transaction(&bundle).await?;
    push(&alice, payment, &[]).await?;
    wait_for_balance(&mut wallet, 1).await?;

    mine(&alice, VAULT_FINAL_BLOCKS + 1).await?;
    let mut events = run_queue(&wallet, &alice).await?;
    assert!(events.try_recv().is_err());
    assert_eq!(wallet.wallet.db.vault_transactions().await?.len(), 1);
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 1);

    Ok(())
}

/// What's signed for somebody else is theirs to submit. Its coins are kept for as long as they can.
#[test(tokio::test)]
async fn test_signed_transaction_is_held_until_it_expires() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_, wallet) = open_vault(&alice, &[1000, 1000]).await?;
    wallet.wallet.set_transaction_expiration(8);

    let db = &wallet.wallet.db;
    let coin = db.selectable_xch_coins().await?[0];
    let bundle = pay_with(&wallet, coin).await?;
    let hash = bundle.name();
    wallet.wallet.hold_signed_transaction(&bundle).await?;

    let mut events = run_queue(&wallet, &alice).await?;
    assert!(events.try_recv().is_err());
    assert!(db.mempool_items().await?.is_empty());
    assert!(!db.is_vault_transaction(hash).await?);
    assert_eq!(db.selectable_xch_balance().await?, 1000);
    assert!(
        alice
            .sim
            .lock()
            .await
            .unspent_coins(TARGET, false)
            .is_empty()
    );

    sleep(Duration::from_secs(9)).await;
    mine(&alice, VAULT_FINAL_BLOCKS + 1).await?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    alice.state.lock().await.set_block_timestamp(now);
    run_queue(&wallet, &alice).await?;
    assert!(db.vault_transactions().await?.is_empty());
    assert_eq!(db.selectable_xch_balance().await?, 2000);

    Ok(())
}

/// One wrong peer could otherwise free coins that are still promised to somebody.
#[test(tokio::test)]
async fn test_one_peer_cant_say_that_a_transaction_is_final() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_, wallet) = open_vault(&alice, &[1000]).await?;
    let db = &wallet.wallet.db;
    let coin = db.selectable_xch_coins().await?[0];
    let bundle = pay_with(&wallet, coin).await?;
    wallet.wallet.hold_signed_transaction(&bundle).await?;

    alice.sim.lock().await.new_transaction(bundle)?;
    mine(&alice, VAULT_FINAL_BLOCKS + 1).await?;

    // This one is on another chain, where the coin was never spent.
    let other = add_peer_elsewhere(&alice).await?;

    run_queue(&wallet, &alice).await?;
    assert_eq!(db.vault_transactions().await?.len(), 1);

    alice.state.lock().await.remove_peer(other);
    run_queue(&wallet, &alice).await?;
    assert!(db.vault_transactions().await?.is_empty());

    Ok(())
}

/// Signing something again after it was submitted doesn't mean that it's not submitted anymore.
#[test(tokio::test)]
async fn test_submitted_transaction_stays_submitted() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_, wallet) = open_vault(&alice, &[1000]).await?;
    let db = &wallet.wallet.db;
    let coin = db.selectable_xch_coins().await?[0];
    let bundle = pay_with(&wallet, coin).await?;
    let hash = bundle.name();

    wallet.wallet.hold_signed_transaction(&bundle).await?;
    assert!(!db.is_vault_transaction(hash).await?);
    wallet.push_bundle(bundle.clone()).await?;
    assert!(db.is_vault_transaction(hash).await?);
    wallet.wallet.hold_signed_transaction(&bundle).await?;
    assert!(db.is_vault_transaction(hash).await?);
    assert_eq!(db.vault_transactions().await?.len(), 1);

    Ok(())
}

/// A reorg can take a transaction out of its block. It's still valid then, so its coins can't be
/// used for the same payment again, and it's submitted again.
#[test(tokio::test)]
async fn test_transaction_is_kept_across_a_reorg() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let vault = touch(&alice, &vault, 1).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    let coin = wallet.wallet.db.selectable_xch_coins().await?[0];
    let bundle = pay_with(&wallet, coin).await?;

    let chain = snapshot(&alice).await?;
    wallet.push_bundle(bundle).await?;
    wait_for_balance(&mut wallet, 1000).await?;
    timeout(Duration::from_secs(20), async {
        while !wallet.wallet.db.mempool_items().await?.is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert_eq!(wallet.wallet.db.vault_transactions().await?.len(), 1);

    let fork = reorg(&alice, &chain).await?;
    announce(&wallet, fork).await?;

    // Nodes also say which coins a reorg changed, which the simulator doesn't.
    let update = {
        let sim = alice.sim.lock().await;
        let state = sim.coin_state(coin.coin_id()).expect("still there");
        assert!(state.spent_height.is_none());
        CoinStateUpdate::new(sim.height(), fork, sim.header_hash(), vec![state])
    };
    wallet
        .sender
        .send(SyncCommand::HandleMessage {
            ip: wallet.peer.socket_addr().ip(),
            message: Message {
                msg_type: ProtocolMessageTypes::CoinStateUpdate,
                id: None,
                data: update.to_bytes()?.into(),
            },
        })
        .await?;

    // It's paid again, once, without the other coin ever being all that's left to choose from.
    timeout(Duration::from_secs(30), async {
        while alice
            .sim
            .lock()
            .await
            .unspent_coins(TARGET, false)
            .is_empty()
        {
            assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 1000);
            sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    // It's only forgotten once that's final.
    assert_eq!(wallet.wallet.db.vault_transactions().await?.len(), 1);
    mine(&alice, VAULT_FINAL_BLOCKS).await?;
    let height = alice.sim.lock().await.height();
    announce(&wallet, height).await?;
    timeout(Duration::from_secs(20), async {
        while !wallet.wallet.db.vault_transactions().await?.is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 1000);
    assert_eq!(alice.sim.lock().await.unspent_coins(TARGET, false).len(), 1);

    Ok(())
}

/// A node that the user added can stay connected while it's still syncing. It says that nothing is
/// final, which shouldn't keep everybody else from saying so.
#[test(tokio::test)]
async fn test_peer_that_lags_behind_is_not_asked() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_, wallet) = open_vault(&alice, &[1000]).await?;
    wallet.wallet.set_transaction_expiration(2);
    let db = &wallet.wallet.db;
    let coin = db.selectable_xch_coins().await?[0];
    let bundle = pay_with(&wallet, coin).await?;
    wallet.wallet.hold_signed_transaction(&bundle).await?;
    sleep(Duration::from_secs(3)).await;
    mine(&alice, VAULT_FINAL_BLOCKS + 5).await?;

    let height = alice.sim.lock().await.height();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let lagging = IpAddr::from([10, 0, 0, 9]);
    {
        let mut state = alice.state.lock().await;
        let peer = state.acquire_peer().expect("a peer");
        state.set_block_timestamp(now);
        for (ip, peak, timestamp) in [
            (IpAddr::from([10, 0, 0, 5]), height, now),
            (lagging, height, now - 86400),
        ] {
            state.add_peer_at(ip, peer.with_block_timestamp(timestamp));
            state.update_peak(ip, peak, Bytes32::default());
        }
    }

    // It counts for as long as it's up to date.
    run_queue(&wallet, &alice).await?;
    assert_eq!(db.vault_transactions().await?.len(), 1);

    let mut state = alice.state.lock().await;
    state.update_peak(lagging, height - 4, Bytes32::default());
    drop(state);
    run_queue(&wallet, &alice).await?;
    assert!(db.vault_transactions().await?.is_empty());
    Ok(())
}

/// The keys are replaced once a recovery is finished, even if it started long ago. Until that's
/// final, a reorg could undo it, and the recovery could still be stopped.
#[test(tokio::test)]
async fn test_transaction_is_kept_until_a_finished_recovery_is_final() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    wallet.wallet.set_transaction_expiration(100_000);
    let db = wallet.wallet.db.clone();
    let coin = db.selectable_xch_coins().await?[0];
    let bundle = pay_with(&wallet, coin).await?;
    wallet.wallet.hold_signed_transaction(&bundle).await?;

    let started = start(&alice, &vault, 2, config(3, 2)).await?;
    wait_for_vault(&mut wallet, &started).await?;
    alice.sim.lock().await.pass_time(WAIT);
    mine(&alice, VAULT_FINAL_BLOCKS).await?;
    let finished = finish(&alice, &started).await?;
    wait_for_vault(&mut wallet, &finished).await?;

    run_queue(&wallet, &alice).await?;
    assert_eq!(db.vault_transactions().await?.len(), 1);

    mine(&alice, VAULT_FINAL_BLOCKS).await?;
    run_queue(&wallet, &alice).await?;
    assert!(db.vault_transactions().await?.is_empty());
    Ok(())
}
