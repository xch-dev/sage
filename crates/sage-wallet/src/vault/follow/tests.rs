use std::{slice, time::Duration};

use chia_wallet_sdk::{
    chia::{
        protocol::{Message, NewPeakWallet, ProtocolMessageTypes},
        puzzle_types::{Memos, singleton::SingletonArgs},
        traits::Streamable,
    },
    clvm_utils::TreeHash,
    clvmr::NodePtr,
    driver::{SingletonInfo, Vault, VaultInfo},
    prelude::*,
    test::{BlsPair, Simulator, sign_transaction},
};
use sage_database::{VaultConfig, VaultLayout, VaultRecoveryConfig, VaultRecoveryOrigin};
use test_log::test;
use tokio::time::timeout;

use crate::{
    SyncCommand, SyncEvent, TestWallet, WalletError, WalletPeer, build_vault,
    parse_vault_coin_spend, spend_everyday_side, spend_finish_side, spend_recovery_side,
    vault_hashes, vault_layout_hashes, vault_p2_puzzle_hash,
};

const WAIT: u64 = 60;

fn key(seed: u64) -> BlsPair {
    BlsPair::new(seed)
}

/// The vault as the tests spend it, which is separate from what the wallet knows about it.
#[derive(Debug, Clone)]
struct TestVault {
    vault: Vault,
    layout: VaultLayout,
}

impl TestVault {
    fn launcher_id(&self) -> Bytes32 {
        self.vault.info.launcher_id
    }

    fn coin_id(&self) -> Bytes32 {
        self.vault.coin.coin_id()
    }

    fn inner_puzzle_hash(&self) -> Bytes32 {
        self.vault.info.custody_hash.into()
    }

    fn config(&self) -> &VaultConfig {
        match &self.layout {
            VaultLayout::Active(config) => config,
            VaultLayout::Recovering(_) => panic!("the vault is being recovered"),
        }
    }

    fn recovery(&self) -> &VaultRecoveryConfig {
        match &self.layout {
            VaultLayout::Recovering(recovery) => recovery,
            VaultLayout::Active(_) => panic!("the vault isn't being recovered"),
        }
    }

    fn child(&self, layout: VaultLayout) -> Self {
        let hash: TreeHash = vault_layout_hashes(&layout)
            .expect("valid layout")
            .inner_puzzle_hash;

        Self {
            vault: self.vault.child(hash, self.vault.coin.amount),
            layout,
        }
    }
}

async fn push(
    test: &TestWallet,
    coin_spends: Vec<CoinSpend>,
    keys: &[SecretKey],
) -> anyhow::Result<()> {
    let signature = sign_transaction(&coin_spends, keys)?;
    let ack = test
        .peer
        .send_transaction(SpendBundle::new(coin_spends, signature))
        .await?;
    anyhow::ensure!(ack.status == 1, "transaction failed: {:?}", ack.error);
    Ok(())
}

fn config(everyday: u64, recovery: u64) -> VaultConfig {
    VaultConfig::new(key(everyday).pk, key(recovery).pk, WAIT)
}

/// Creates a vault with a coin that isn't the wallet's. The launcher only says what the vault's
/// layout is if `has_memo` is set.
async fn create(
    test: &TestWallet,
    config: VaultConfig,
    has_memo: bool,
) -> anyhow::Result<TestVault> {
    let payer = key(1000);
    let coin = test
        .sim
        .lock()
        .await
        .new_coin(StandardLayer::new(payer.pk).tree_hash().into(), 1);

    let mut ctx = SpendContext::new();
    let built = build_vault(&mut ctx, &config)?;
    let memos = if has_memo { built.memos } else { NodePtr::NIL };
    let (conditions, vault) = Launcher::new(coin.coin_id(), 1).mint_vault(
        &mut ctx,
        built.hashes.inner_puzzle_hash,
        memos,
    )?;
    StandardLayer::new(payer.pk).spend(&mut ctx, coin, conditions)?;
    push(test, ctx.take(), &[payer.sk]).await?;

    Ok(TestVault {
        vault,
        layout: VaultLayout::Active(config),
    })
}

/// Spends the vault with its everyday key, which turns it into the next layout.
async fn change(
    test: &TestWallet,
    vault: &TestVault,
    everyday: u64,
    next: VaultConfig,
    has_memo: bool,
) -> anyhow::Result<TestVault> {
    let mut ctx = SpendContext::new();
    let built = build_vault(&mut ctx, &next)?;
    let memos = if has_memo {
        Memos::Some(built.memos)
    } else {
        Memos::None
    };
    let conditions = Conditions::new().create_coin(
        built.hashes.inner_puzzle_hash.into(),
        vault.vault.coin.amount,
        memos,
    );
    let delegated = ctx.delegated_spend(conditions)?;
    let everyday = key(everyday);
    let spend = spend_everyday_side(&mut ctx, &vault.layout, delegated, &[everyday.pk])?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), slice::from_ref(&everyday.sk)).await?;

    Ok(vault.child(VaultLayout::Active(next)))
}

/// Spends the vault without changing it.
async fn touch(test: &TestWallet, vault: &TestVault, everyday: u64) -> anyhow::Result<TestVault> {
    change(test, vault, everyday, vault.config().clone(), true).await
}

async fn start(
    test: &TestWallet,
    vault: &TestVault,
    recovery: u64,
    target: VaultConfig,
) -> anyhow::Result<TestVault> {
    let mut ctx = SpendContext::new();
    let recovery_key = key(recovery);
    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        vault.config(),
        target,
        vault.vault.coin.amount,
        None,
        &[recovery_key.pk],
    )?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[recovery_key.sk]).await?;

    Ok(vault.child(VaultLayout::Recovering(Box::new(recovery))))
}

async fn finish(test: &TestWallet, vault: &TestVault) -> anyhow::Result<TestVault> {
    let mut ctx = SpendContext::new();
    let spend = spend_finish_side(&mut ctx, vault.recovery())?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[]).await?;

    Ok(vault.child(VaultLayout::Active(vault.recovery().target.clone())))
}

async fn melt(test: &TestWallet, vault: &TestVault, everyday: u64) -> anyhow::Result<()> {
    let mut ctx = SpendContext::new();
    let delegated = ctx.delegated_spend(Conditions::new().melt_singleton())?;
    let everyday = key(everyday);
    let spend = spend_everyday_side(&mut ctx, &vault.layout, delegated, &[everyday.pk])?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), slice::from_ref(&everyday.sk)).await
}

/// Waits until the wallet has followed the vault to a coin.
async fn wait_for_vault(wallet: &mut TestWallet, vault: &TestVault) -> anyhow::Result<()> {
    timeout(Duration::from_secs(30), async {
        loop {
            let history = wallet.wallet.db.vault_history(vault.launcher_id()).await?;

            if history
                .current()
                .is_some_and(|current| current.coin == vault.vault.coin)
            {
                assert_eq!(
                    wallet
                        .wallet
                        .db
                        .vault_layout(vault.inner_puzzle_hash())
                        .await?,
                    Some(vault.layout.clone())
                );
                return Ok(());
            }

            wallet
                .consume_until(|event| matches!(event, SyncEvent::VaultUpdated))
                .await;
        }
    })
    .await?
}

async fn snapshot(test: &TestWallet) -> anyhow::Result<Vec<u8>> {
    Ok(test.sim.lock().await.serialize()?)
}

/// Goes back to a snapshot of the chain, and mines past where it was before.
async fn reorg(test: &TestWallet, chain: &[u8]) -> anyhow::Result<u32> {
    let mut sim = test.sim.lock().await;
    let height = sim.height();
    *sim = Simulator::deserialize(chain)?;
    let fork = sim.height().saturating_sub(1);

    while sim.height() <= height {
        sim.create_block();
    }

    Ok(fork)
}

/// Tells the wallet about a reorg. The simulator doesn't announce them by itself.
async fn announce(test: &TestWallet, fork: u32) -> anyhow::Result<()> {
    let sim = test.sim.lock().await;
    let peak = NewPeakWallet::new(sim.header_hash(), sim.height(), 0, fork);
    drop(sim);

    test.sender
        .send(SyncCommand::HandleMessage {
            ip: test.peer.socket_addr().ip(),
            message: Message {
                msg_type: ProtocolMessageTypes::NewPeakWallet,
                id: None,
                data: peak.to_bytes()?.into(),
            },
        })
        .await?;

    Ok(())
}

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
    let everyday = key(1);
    let spend = spend_everyday_side(&mut ctx, &created.layout, delegated, &[everyday.pk])?;
    created.vault.spend(&mut ctx, &spend)?;
    push(&test, ctx.take(), &[everyday.sk]).await?;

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

    // The wrapper around the delegated puzzle forces the new state, whether or not there's a memo.
    let mut ctx = SpendContext::new();
    let recovery_key = key(2);
    let (mut spend, recovery) = spend_recovery_side(
        &mut ctx,
        created.config(),
        config(3, 2),
        1,
        None,
        &[recovery_key.pk],
    )?;
    let started = created.child(VaultLayout::Recovering(Box::new(recovery)));
    let hashes = vault_layout_hashes(&started.layout)?;
    spend.delegated = ctx.delegated_spend(
        Conditions::new()
            .create_coin(hashes.inner_puzzle_hash.into(), 1, Memos::None)
            .assert_my_amount(1),
    )?;
    created.vault.spend(&mut ctx, &spend)?;
    push(&test, ctx.take(), &[recovery_key.sk]).await?;

    wallet.wallet.follow_vault(&peer, None).await?;
    let db = &wallet.wallet.db;
    assert_eq!(db.vault_layout(started.inner_puzzle_hash()).await?, None);

    let recovery = db
        .vault_recovery(started.inner_puzzle_hash())
        .await?
        .expect("the recovery should be known");
    assert_eq!(recovery.everyday_hash, hashes.everyday_hash.into());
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
    assert!(wallet.wallet.follow_vault(&peer, None).await?);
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
    wallet
        .consume_until(|event| matches!(event, SyncEvent::VaultUpdated))
        .await;
    let history = wallet
        .wallet
        .db
        .vault_history(created.launcher_id())
        .await?;
    assert_eq!(history.tip(), None);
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
