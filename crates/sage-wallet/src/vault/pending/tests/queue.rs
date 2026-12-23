//! What the transaction queue does with a vault's transactions.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    SyncCommand, SyncEvent, TransactionQueue, announce, open_vault, reorg, snapshot,
    wait_for_balance,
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
            .insert_submitted_transaction(&peer, bundle.clone())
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
