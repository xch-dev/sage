use std::{slice, time::Duration};

use chia_wallet_sdk::{
    chia::puzzle_types::{Memos, singleton::SingletonArgs},
    driver::{SingletonInfo, VaultInfo},
    prelude::*,
};
use sage_database::{VaultLayout, VaultRecoveryOrigin};
use test_log::test;
use tokio::time::{sleep, timeout};

use crate::{
    SyncCommand, SyncEvent, TestVault, TestWallet, WAIT, WalletError, WalletPeer, announce,
    build_vault, change, config, create, finish, key, melt, parse_vault_coin_spend, push, reorg,
    snapshot, spend_custody_side, start, start_without_memo, touch, vault_hashes,
    vault_layout_hashes, vault_p2_puzzle_hash, wait_for_vault,
};

#[test(tokio::test)]
async fn test_history_is_followed_from_the_launcher() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;

    // The keys change, a recovery starts and is stopped, and then another one finishes.
    let created = create(&test, config(1, 2), true).await?;
    let changed = change(&test, &created, 1, config(3, 2), true).await?;
    let started = start(&test, &changed, 2, config(4, 2)).await?;
    let stopped = change(&test, &started, 3, config(3, 2), true).await?;
    let restarted = start(&test, &stopped, 2, config(5, 2)).await?;
    test.sim.lock().await.pass_time(WAIT);
    let finished = finish(&test, &restarted).await?;

    let vaults = [
        &created, &changed, &started, &stopped, &restarted, &finished,
    ];
    let wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let db = &wallet.wallet.db;

    let history = db.vault_history(created.launcher_id()).await?;
    assert!(history.is_complete());
    assert_eq!(history.coins.len(), 1 + vaults.len());
    assert_eq!(history.coins[0].coin.coin_id(), created.launcher_id());

    for (coin, vault) in history.coins[1..].iter().zip(vaults) {
        assert_eq!(coin.coin, vault.vault.coin);
        assert_eq!(coin.inner_puzzle_hash, Some(vault.inner_puzzle_hash()));
        assert_eq!(
            db.vault_layout(vault.inner_puzzle_hash()).await?.as_ref(),
            Some(&vault.layout)
        );

        // Neither recovery was started by this wallet.
        let recovery = db.vault_recovery(vault.inner_puzzle_hash()).await?;
        assert_eq!(
            recovery.map(|recovery| recovery.origin),
            matches!(vault.layout, VaultLayout::Recovering(_))
                .then_some(VaultRecoveryOrigin::Unknown)
        );
    }

    // What the wallet knows is enough to spend the vault.
    assert_eq!(
        history.current_proof(),
        Some(finished.vault.proof),
        "the proof should be for the newest coin"
    );

    // The vault's own coin is never part of a balance.
    assert_eq!(db.xch_balance().await?, 0);
    assert!(db.selectable_xch_coins().await?.is_empty());

    Ok(())
}

#[test(tokio::test)]
async fn test_vault_is_followed_as_it_changes() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let mut vault = create(&test, config(1, 2), true).await?;
    let mut wallet = test.vault(vault.launcher_id(), Vec::new()).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    for _ in 0..3 {
        vault = touch(&test, &vault, 1).await?;
        wait_for_vault(&mut wallet, &vault).await?;
    }

    vault = start(&test, &vault, 2, config(3, 2)).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    test.sim.lock().await.pass_time(WAIT);
    vault = finish(&test, &vault).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    // Ending the vault is told from the spend itself.
    melt(&test, &vault, 3).await?;
    wallet
        .consume_until(|event| matches!(event, SyncEvent::VaultUpdated))
        .await;
    let history = wallet.wallet.db.vault_history(vault.launcher_id()).await?;
    assert!(history.is_melted());
    assert!(history.current().is_none());

    Ok(())
}

#[test(tokio::test)]
async fn test_coins_sent_to_the_vault() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let vault = create(&alice, config(1, 2), true).await?;
    let launcher_id = vault.launcher_id();
    let mut wallet = alice.vault(launcher_id, Vec::new()).await?;

    // An address that's far ahead is only watched once one near it has been used.
    for (nonce, balance) in [(0, 100), (100, 200), (110, 300)] {
        let puzzle_hash = vault_p2_puzzle_hash(launcher_id, nonce);
        let spends = alice
            .wallet
            .send_xch(vec![(puzzle_hash, 100)], 0, vec![], None)
            .await?;
        alice.transact(spends).await?;
        alice.wait_for_coins().await;

        timeout(Duration::from_secs(30), async {
            while wallet.wallet.db.xch_balance().await? != balance {
                wallet.wait_for_coins().await;
            }
            anyhow::Ok(())
        })
        .await??;
    }

    assert_eq!(wallet.wallet.db.selectable_xch_coins().await?.len(), 3);

    Ok(())
}

#[test(tokio::test)]
async fn test_vault_without_memos() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;

    // Nothing says what's behind the first puzzle until it's spent, and the layout stays unknown.
    let created = create(&test, config(1, 2), false).await?;
    let wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let db = &wallet.wallet.db;
    let peer = WalletPeer::new(test.peer.clone());

    let history = db.vault_history(created.launcher_id()).await?;
    let current = history.current().expect("the vault should be known");
    assert_eq!(current.inner_puzzle_hash, None);
    assert!(!history.is_complete());

    let changed = change(&test, &created, 1, config(3, 2), true).await?;
    wallet.wallet.follow_vault(&peer, None).await?;
    let history = db.vault_history(created.launcher_id()).await?;
    assert!(history.is_complete());
    assert_eq!(db.vault_layout(created.inner_puzzle_hash()).await?, None);
    assert_eq!(
        db.vault_layout(changed.inner_puzzle_hash()).await?,
        Some(changed.layout.clone())
    );

    // Going back to a layout that's already known doesn't need another memo.
    let changed = change(&test, &changed, 3, config(4, 2), false).await?;
    let restored = change(&test, &changed, 4, config(3, 2), false).await?;
    wallet.wallet.follow_vault(&peer, None).await?;
    let history = db.vault_history(created.launcher_id()).await?;
    assert_eq!(
        history.current().map(|current| current.coin),
        Some(restored.vault.coin)
    );
    assert!(
        db.vault_layout(restored.inner_puzzle_hash())
            .await?
            .is_some()
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_false_memo_is_ignored() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;

    // The memo describes other keys than the ones that the vault really has.
    let mut ctx = SpendContext::new();
    let real = vault_hashes(&config(3, 2))?.inner_puzzle_hash;
    let memos = build_vault(&mut ctx, &config(4, 2))?.memos;
    let delegated =
        ctx.delegated_spend(Conditions::new().create_coin(real.into(), 1, Memos::Some(memos)))?;
    let custody = key(1);
    let spend = spend_custody_side(&mut ctx, &created.layout, delegated, &[custody.pk])?;
    created.vault.spend(&mut ctx, &spend)?;
    push(&test, ctx.take(), &[custody.sk]).await?;

    let wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let history = wallet
        .wallet
        .db
        .vault_history(created.launcher_id())
        .await?;
    assert_eq!(
        history.current().and_then(|coin| coin.inner_puzzle_hash),
        Some(real.into())
    );
    assert_eq!(wallet.wallet.db.vault_layout(real.into()).await?, None);
    assert_eq!(
        wallet
            .wallet
            .db
            .vault_layout(vault_hashes(&config(4, 2))?.inner_puzzle_hash.into())
            .await?,
        None
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_recovery_without_a_memo_is_noticed() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let peer = WalletPeer::new(test.peer.clone());

    let started = start_without_memo(&test, &created, 2, config(3, 2)).await?;
    let hashes = vault_layout_hashes(&started.layout)?;

    wallet.wallet.follow_vault(&peer, None).await?;
    let db = &wallet.wallet.db;
    assert_eq!(db.vault_layout(started.inner_puzzle_hash()).await?, None);

    let recovery = db
        .vault_recovery(started.inner_puzzle_hash())
        .await?
        .expect("the recovery should be known");
    assert_eq!(recovery.custody_side_hash, hashes.custody_side_hash.into());
    assert_eq!(recovery.finish_hash, hashes.recovery_hash.into());

    Ok(())
}

#[test(tokio::test)]
async fn test_missing_coins_are_not_a_closed_vault() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let db = &wallet.wallet.db;
    let peer = WalletPeer::new(test.peer.clone());

    let changed = change(&test, &created, 1, config(3, 2), true).await?;

    // The peer says that the vault was spent, but not what became of it.
    let hiding = peer.hiding(vec![changed.coin_id()]);
    for recheck_from in [None, Some(0)] {
        assert!(matches!(
            wallet.wallet.follow_vault(&hiding, recheck_from).await,
            Err(WalletError::PeerMisbehaved)
        ));
        let history = db.vault_history(created.launcher_id()).await?;
        assert!(!history.is_melted());
        assert!(history.current().is_none(), "it isn't synced");
    }

    // Another peer has all of it.
    wallet.wallet.follow_vault(&peer, None).await?;
    let history = db.vault_history(created.launcher_id()).await?;
    assert_eq!(
        history.current().map(|current| current.coin),
        Some(changed.vault.coin)
    );

    // Hiding a coin that's already known doesn't pass as a reorg either.
    assert!(matches!(
        wallet.wallet.follow_vault(&hiding, None).await,
        Err(WalletError::PeerMisbehaved)
    ));
    wallet.wallet.follow_vault(&peer, None).await?;
    assert!(
        db.vault_history(created.launcher_id())
            .await?
            .current()
            .is_some()
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_reorg_replaces_a_key_change() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let chain = snapshot(&test).await?;
    let mut wallet = test.vault(created.launcher_id(), Vec::new()).await?;

    let changed = change(&test, &created, 1, config(3, 2), true).await?;
    let changed = touch(&test, &changed, 3).await?;
    wait_for_vault(&mut wallet, &changed).await?;

    // The change is undone, so the vault has its old keys again.
    let fork = reorg(&test, &chain).await?;
    announce(&wallet, fork).await?;
    wait_for_vault(&mut wallet, &created).await?;

    // The coins that no longer exist aren't part of the vault's history.
    let history = wallet
        .wallet
        .db
        .vault_history(created.launcher_id())
        .await?;
    assert_eq!(history.coins.len(), 2);
    assert!(!history.has_had(changed.inner_puzzle_hash()));

    // Something else happens on the new branch.
    let other = change(&test, &created, 1, config(4, 2), true).await?;
    wait_for_vault(&mut wallet, &other).await?;

    Ok(())
}

/// Even if nothing said how far back the chain changed, everything that isn't final is checked again.
#[test(tokio::test)]
async fn test_unannounced_reorg() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let chain = snapshot(&test).await?;
    let mut wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let peer = WalletPeer::new(test.peer.clone());

    // The wallet's own sync also follows the vault, and could find out before this does.
    wallet
        .sender
        .send(SyncCommand::SwitchWallet {
            wallet: None,
            delta_sync: false,
        })
        .await?;
    wallet
        .consume_until(|event| matches!(event, SyncEvent::WalletChanged { fingerprint: None }))
        .await;

    let changed = change(&test, &created, 1, config(3, 2), true).await?;
    touch(&test, &changed, 3).await?;
    assert!(wallet.wallet.follow_vault(&peer, None).await?);

    *test.sim.lock().await = Simulator::deserialize(&chain)?;
    assert!(wallet.wallet.follow_vault(&peer, None).await?);
    let history = wallet
        .wallet
        .db
        .vault_history(created.launcher_id())
        .await?;
    assert_eq!(history.coins.len(), 2);
    assert_eq!(
        history.current().map(|current| current.coin),
        Some(created.vault.coin)
    );

    // Nothing is left to report.
    assert!(!wallet.wallet.follow_vault(&peer, None).await?);

    Ok(())
}

#[test(tokio::test)]
async fn test_reorg_during_a_recovery() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let before = snapshot(&test).await?;
    let mut wallet = test.vault(created.launcher_id(), Vec::new()).await?;

    let started = start(&test, &created, 2, config(3, 2)).await?;
    wait_for_vault(&mut wallet, &started).await?;
    let during = snapshot(&test).await?;

    test.sim.lock().await.pass_time(WAIT);
    let finished = finish(&test, &started).await?;
    wait_for_vault(&mut wallet, &finished).await?;

    let fork = reorg(&test, &during).await?;
    announce(&wallet, fork).await?;
    wait_for_vault(&mut wallet, &started).await?;

    let fork = reorg(&test, &before).await?;
    announce(&wallet, fork).await?;
    wait_for_vault(&mut wallet, &created).await?;

    Ok(())
}

#[test(tokio::test)]
async fn test_replacement_at_the_same_height() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let chain = snapshot(&test).await?;
    let wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let db = &wallet.wallet.db;
    let peer = WalletPeer::new(test.peer.clone());

    let changed = change(&test, &created, 1, config(3, 2), true).await?;
    wallet.wallet.follow_vault(&peer, None).await?;
    let spent_height = db.vault_history(created.launcher_id()).await?.coins[1].spent_height;

    // The spent coin looks exactly the same as before, but another coin came out of it.
    *test.sim.lock().await = Simulator::deserialize(&chain)?;
    let other = change(&test, &created, 1, config(4, 2), true).await?;
    assert_ne!(changed.coin_id(), other.coin_id());
    wallet.wallet.follow_vault(&peer, None).await?;

    let history = db.vault_history(created.launcher_id()).await?;
    assert_eq!(history.coins[1].spent_height, spent_height);
    assert_eq!(
        history.current().map(|current| current.coin),
        Some(other.vault.coin)
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_reorg_undoes_the_creation() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;

    let payer = key(1000);
    let coin = test
        .sim
        .lock()
        .await
        .new_coin(StandardLayer::new(payer.pk).tree_hash().into(), 1);
    let chain = snapshot(&test).await?;

    let mut ctx = SpendContext::new();
    let built = build_vault(&mut ctx, &config(1, 2))?;
    let (conditions, vault) = Launcher::new(coin.coin_id(), 1).mint_vault(
        &mut ctx,
        built.hashes.inner_puzzle_hash,
        built.memos,
    )?;
    StandardLayer::new(payer.pk).spend(&mut ctx, coin, conditions)?;
    let creation = ctx.take();

    let created = TestVault {
        vault,
        layout: VaultLayout::Active(config(1, 2)),
    };

    // The wallet can be opened before the vault exists.
    let mut wallet = test.vault(created.launcher_id(), Vec::new()).await?;
    let history = wallet
        .wallet
        .db
        .vault_history(created.launcher_id())
        .await?;
    assert_eq!(history.tip(), None);

    push(&test, creation.clone(), slice::from_ref(&payer.sk)).await?;
    wait_for_vault(&mut wallet, &created).await?;

    let fork = reorg(&test, &chain).await?;
    announce(&wallet, fork).await?;
    let launcher_id = created.launcher_id();
    let history = timeout(Duration::from_secs(30), async {
        loop {
            let history = wallet.wallet.db.vault_history(launcher_id).await?;
            if history.tip().is_none() {
                return anyhow::Ok(history);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert!(!history.is_melted());

    // The same transaction creates the same vault again.
    push(&test, creation, &[payer.sk]).await?;
    wait_for_vault(&mut wallet, &created).await?;

    Ok(())
}

#[test(tokio::test)]
async fn test_other_singletons_are_rejected() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let coin = test.sim.lock().await.new_coin(Bytes32::default(), 1);
    let wallet = test.vault(coin.coin_id(), Vec::new()).await?;

    // A coin that isn't a launcher doesn't have a vault.
    let history = wallet.wallet.db.vault_history(coin.coin_id()).await?;
    assert!(history.current().is_none());

    // One vault's coin can't pass as another's.
    let other = Bytes32::new([9; 32]);
    let info = VaultInfo::new(other, created.vault.info.custody_hash);
    assert_ne!(info.puzzle_hash(), created.vault.info.puzzle_hash());
    assert_eq!(
        info.puzzle_hash(),
        SingletonArgs::curry_tree_hash(other, info.custody_hash)
    );

    let changed = touch(&test, &created, 1).await?;
    let spend = test
        .sim
        .lock()
        .await
        .coin_spend(created.coin_id())
        .expect("the vault was spent");
    let parsed = parse_vault_coin_spend(created.launcher_id(), &spend)?;
    assert_eq!(
        parsed.child.map(|child| child.coin),
        Some(changed.vault.coin)
    );
    assert!(matches!(
        parse_vault_coin_spend(other, &spend),
        Err(WalletError::InvalidVault(id)) if id == other
    ));

    Ok(())
}
