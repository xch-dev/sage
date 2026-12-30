//! A vault that tests spend by hand, separately from what a wallet knows about it.

use std::{
    net::IpAddr,
    slice,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, ensure};
use chia_wallet_sdk::{
    chia::{
        consensus::fast_forward::fast_forward_singleton,
        protocol::{Message, NewPeakWallet, ProtocolMessageTypes},
        puzzle_types::{
            Memos,
            offer::{NotarizedPayment, SettlementPaymentsSolution},
        },
        traits::Streamable,
    },
    clvm_utils::TreeHash,
    clvmr::NodePtr,
    driver::{P2Singleton, Vault},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    test::{BlsPair, PeerSimulator, Simulator, sign_transaction},
    types::{payment_assertion, tree_hash_notarized_payment},
};
use sage_database::{
    VaultConfig, VaultConfigSource, VaultLayout, VaultOperation, VaultOperationKind,
    VaultOperationRow, VaultRecoveryConfig,
};
use tokio::time::{sleep, timeout};

use crate::{
    KeychainVaultSigner, PendingVaultSpend, SyncCommand, SyncEvent, TestWallet, VAULT_MESSAGE_MODE,
    VaultAction, VaultCheck, VaultMarker, WalletPeer, build_vault, insert_vault_layout,
    record_reuse, record_signed, sign_vault_spends, spend_custody_side, spend_finish_side,
    spend_recovery_side, vault_layout_hashes, vault_transaction_hash,
};

pub const WAIT: u64 = 60;

pub fn key(seed: u64) -> BlsPair {
    BlsPair::new(seed)
}

/// The vault as the tests spend it, which is separate from what the wallet knows about it.
#[derive(Debug, Clone)]
pub struct TestVault {
    pub vault: Vault,
    pub layout: VaultLayout,
}

impl TestVault {
    pub fn launcher_id(&self) -> Bytes32 {
        self.vault.info.launcher_id
    }

    pub fn coin_id(&self) -> Bytes32 {
        self.vault.coin.coin_id()
    }

    pub fn inner_puzzle_hash(&self) -> Bytes32 {
        self.vault.info.custody_hash.into()
    }

    pub fn config(&self) -> &VaultConfig {
        match &self.layout {
            VaultLayout::Active(config) => config,
            VaultLayout::Recovering(_) => panic!("the vault is being recovered"),
        }
    }

    pub fn recovery(&self) -> &VaultRecoveryConfig {
        match &self.layout {
            VaultLayout::Recovering(recovery) => recovery,
            VaultLayout::Active(_) => panic!("the vault isn't being recovered"),
        }
    }

    #[must_use]
    pub fn child(&self, layout: VaultLayout) -> Self {
        let hash: TreeHash = vault_layout_hashes(&layout)
            .expect("valid layout")
            .inner_puzzle_hash;

        Self {
            vault: self.vault.child(hash, self.vault.coin.amount),
            layout,
        }
    }
}

pub async fn push(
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

pub fn config(custody: u64, recovery: u64) -> VaultConfig {
    VaultConfig::new(key(custody).pk, key(recovery).pk, WAIT)
}

/// Creates a vault with a coin that isn't the wallet's. The launcher only says what the vault's
/// layout is if `has_memo` is set.
pub async fn create(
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

/// Spends the vault with its custody key, which turns it into the next layout.
pub async fn change(
    test: &TestWallet,
    vault: &TestVault,
    custody: u64,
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
    let custody = key(custody);
    let spend = spend_custody_side(&mut ctx, &vault.layout, delegated, &[custody.pk])?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), slice::from_ref(&custody.sk)).await?;

    Ok(vault.child(VaultLayout::Active(next)))
}

/// Spends the vault without changing it.
pub async fn touch(
    test: &TestWallet,
    vault: &TestVault,
    custody: u64,
) -> anyhow::Result<TestVault> {
    change(test, vault, custody, vault.config().clone(), true).await
}

pub async fn start(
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
        Conditions::new(),
        &[recovery_key.pk],
    )?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[recovery_key.sk]).await?;

    Ok(vault.child(VaultLayout::Recovering(Box::new(recovery))))
}

/// Starts a recovery without saying what it leads to, which is up to whoever does it.
pub async fn start_without_memo(
    test: &TestWallet,
    vault: &TestVault,
    recovery: u64,
    target: VaultConfig,
) -> anyhow::Result<TestVault> {
    let mut ctx = SpendContext::new();
    let recovery_key = key(recovery);
    let (mut spend, recovery) = spend_recovery_side(
        &mut ctx,
        vault.config(),
        target,
        1,
        Conditions::new(),
        &[recovery_key.pk],
    )?;
    let started = vault.child(VaultLayout::Recovering(Box::new(recovery)));

    // The wrapper around the delegated puzzle forces the new state, whether or not there's a memo.
    spend.delegated = ctx.delegated_spend(
        Conditions::new()
            .create_coin(started.inner_puzzle_hash(), 1, Memos::None)
            .assert_my_amount(1),
    )?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[recovery_key.sk]).await?;

    Ok(started)
}

pub async fn finish(test: &TestWallet, vault: &TestVault) -> anyhow::Result<TestVault> {
    let mut ctx = SpendContext::new();
    let spend = spend_finish_side(&mut ctx, vault.recovery())?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[]).await?;

    Ok(vault.child(VaultLayout::Active(vault.recovery().target.clone())))
}

pub async fn melt(test: &TestWallet, vault: &TestVault, custody: u64) -> anyhow::Result<()> {
    let mut ctx = SpendContext::new();
    let delegated = ctx.delegated_spend(Conditions::new().melt_singleton(None))?;
    let custody = key(custody);
    let spend = spend_custody_side(&mut ctx, &vault.layout, delegated, &[custody.pk])?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), slice::from_ref(&custody.sk)).await
}

/// Waits until the wallet has followed the vault to a coin.
pub async fn wait_for_vault(wallet: &mut TestWallet, vault: &TestVault) -> anyhow::Result<()> {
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

pub async fn snapshot(test: &TestWallet) -> anyhow::Result<Vec<u8>> {
    Ok(test.sim.lock().await.serialize()?)
}

/// Goes back to a snapshot of the chain, and mines past where it was before.
pub async fn reorg(test: &TestWallet, chain: &[u8]) -> anyhow::Result<u32> {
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
pub async fn announce(test: &TestWallet, fork: u32) -> anyhow::Result<()> {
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

/// Puts coins at the vault's address, and waits until the wallet has them.
pub async fn fund(wallet: &mut TestWallet, amounts: &[u64]) -> anyhow::Result<()> {
    let puzzle_hash = wallet.puzzle_hash;
    let mut expected = wallet.wallet.db.xch_balance().await?;

    // The simulator only announces coins that come from a transaction.
    for &amount in amounts {
        expected += u128::from(amount);
        let payer = key(1000);
        let layer = StandardLayer::new(payer.pk);
        let coin = wallet
            .sim
            .lock()
            .await
            .new_coin(layer.tree_hash().into(), amount);

        let mut ctx = SpendContext::new();
        layer.spend(
            &mut ctx,
            coin,
            Conditions::new().create_coin(puzzle_hash, amount, Memos::None),
        )?;
        push(wallet, ctx.take(), &[payer.sk]).await?;
    }

    wait_for_balance(wallet, expected).await
}

/// Waits until the wallet has exactly this much, with nothing pending.
pub async fn wait_for_balance(wallet: &mut TestWallet, balance: u128) -> anyhow::Result<()> {
    timeout(Duration::from_secs(30), async {
        while !is_synced(wallet).await?
            || wallet.wallet.db.selectable_xch_balance().await? != balance
        {
            wallet.consume_until(|_| true).await;
        }

        anyhow::Ok(())
    })
    .await??;

    if wallet.wallet.kind.launcher_id().is_some() {
        record_reuse(wallet).await?;
    }

    Ok(())
}

/// Waits until everything that the wallet did is confirmed, and known.
pub async fn wait_for_sync(wallet: &mut TestWallet) -> anyhow::Result<()> {
    timeout(Duration::from_secs(30), async {
        while !is_synced(wallet).await? {
            wallet.consume_until(|_| true).await;
        }

        anyhow::Ok(())
    })
    .await??;

    if wallet.wallet.kind.launcher_id().is_some() {
        record_reuse(wallet).await?;
    }

    Ok(())
}

/// Whether nothing is pending. A vault also has to have caught up with its own coin, which is
/// followed separately from the coins that it has.
async fn is_synced(wallet: &TestWallet) -> anyhow::Result<bool> {
    let db = &wallet.wallet.db;

    if let Some(launcher_id) = wallet.wallet.kind.launcher_id() {
        let history = db.vault_history(launcher_id).await?;
        let sim = wallet.sim.lock().await;

        let is_current = history.current().is_some_and(|current| {
            sim.coin_state(current.coin.coin_id())
                .is_some_and(|state| state.spent_height.is_none())
        });

        if !is_current {
            return Ok(false);
        }
    } else {
        // What a vault sent to it may not have been announced yet.
        let sim = wallet.sim.lock().await;
        let received = sim.unspent_coins(wallet.puzzle_hash, true);
        drop(sim);

        let mut tx = db.read_tx().await?;

        for coin in received {
            if !tx.is_known_coin(coin.coin_id()).await? {
                return Ok(false);
            }
        }
    }

    Ok(db.mempool_items().await?.is_empty() && db.unsynced_coins(1).await?.is_empty())
}

/// Signs what the vault's wallet made, the way that Sage does.
pub async fn sign_for_vault(
    wallet: &TestWallet,
    coin_spends: Vec<CoinSpend>,
    keys: &[SecretKey],
) -> anyhow::Result<SpendBundle> {
    let action = VaultAction::Spend {
        can_last_forever: false,
    };
    sign(wallet, coin_spends, action, keys, false).await
}

/// Signs and submits what the vault's wallet made.
pub async fn transact_for_vault(
    wallet: &TestWallet,
    coin_spends: Vec<CoinSpend>,
    keys: &[SecretKey],
) -> anyhow::Result<()> {
    let spend_bundle = sign_for_vault(wallet, coin_spends, keys).await?;
    record_signed(wallet, wallet.wallet.launcher_id()?, &spend_bundle).await?;
    wallet.push_bundle(spend_bundle).await
}

/// A vault with custody key 1 and recovery key 2, opened as a wallet with its custody key.
pub async fn open_vault(
    test: &TestWallet,
    amounts: &[u64],
) -> anyhow::Result<(TestVault, TestWallet)> {
    let vault = create(test, config(1, 2), true).await?;
    let mut wallet = test.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_vault(&mut wallet, &vault).await?;
    fund(&mut wallet, amounts).await?;
    Ok((vault, wallet))
}

/// Moves a transaction's vault spend to the vault's newest coin with the function that nodes use,
/// because the simulator that wallets connect to doesn't do it. Fails if nodes wouldn't move it.
pub async fn fast_forward(
    wallet: &TestWallet,
    mut spend_bundle: SpendBundle,
) -> anyhow::Result<SpendBundle> {
    let launcher_id = wallet.wallet.launcher_id()?;
    let history = wallet.wallet.db.vault_history(launcher_id).await?;
    let current = history.current().context("no vault coin")?.coin;
    let pending = PendingVaultSpend::find(launcher_id, &spend_bundle.coin_spends)
        .context("no vault spend")?;

    if pending.coin == current {
        return Ok(spend_bundle);
    }

    ensure!(pending.is_movable, "it only works for one coin");

    let parent = history
        .coins
        .iter()
        .find(|row| row.coin.coin_id() == current.parent_coin_info)
        .context("no parent")?
        .coin;

    let spend = &mut spend_bundle.coin_spends[pending.index];
    let mut ctx = SpendContext::new();
    let puzzle = ctx.alloc(&spend.puzzle_reveal)?;
    let solution = ctx.alloc(&spend.solution)?;
    let solution =
        fast_forward_singleton(&mut ctx, puzzle, solution, &spend.coin, &current, &parent)?;

    spend.solution = ctx.serialize(&solution)?;
    spend.coin = current;

    Ok(spend_bundle)
}

/// Spends one of the vault's coins with these conditions, which the vault approves.
pub fn spend_vault_coin(
    ctx: &mut SpendContext,
    vault: &TestVault,
    coin: Coin,
    conditions: Conditions,
    expires_at: u64,
) -> anyhow::Result<()> {
    let inner_spend = ctx.delegated_spend(conditions)?;
    let approved: Bytes32 = ctx.tree_hash(inner_spend.puzzle).into();
    let spend = P2Singleton::new(vault.launcher_id(), 0).spend(
        ctx,
        vault.inner_puzzle_hash(),
        vault.vault.coin.amount,
        inner_spend,
    )?;
    ctx.spend(coin, spend)?;

    let coin_id = ctx.alloc(&coin.coin_id())?;
    let delegated = ctx.delegated_spend(
        Conditions::new()
            .create_coin(vault.inner_puzzle_hash(), 1, Memos::None)
            .send_message(VAULT_MESSAGE_MODE, approved.to_vec().into(), vec![coin_id])
            .assert_before_seconds_absolute(expires_at),
    )?;
    let spend = spend_custody_side(ctx, &vault.layout, delegated, &[key(1).pk])?;
    vault.vault.spend(ctx, &spend)?;
    Ok(())
}

/// Pays somebody through a coin that anyone can spend. The vault insists on the payment, so that it's
/// the only thing which can happen to the coin.
pub fn pay_through_settlement(
    vault: &TestVault,
    coin: Coin,
    payment: &NotarizedPayment,
    expires_at: u64,
) -> anyhow::Result<Vec<CoinSpend>> {
    let mut ctx = SpendContext::new();
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let assertion = payment_assertion(settlement, tree_hash_notarized_payment(&ctx, payment));
    let conditions = Conditions::new()
        .create_coin(settlement, coin.amount, Memos::None)
        .with(assertion);
    spend_vault_coin(&mut ctx, vault, coin, conditions, expires_at)?;

    let mut coin_spends = ctx.take();
    coin_spends.push(SettlementLayer.construct_coin_spend(
        &mut ctx,
        Coin::new(coin.coin_id(), settlement, coin.amount),
        SettlementPaymentsSolution::new(vec![payment.clone()]),
    )?);
    Ok(coin_spends)
}

/// Saves something that's done to the vault itself, the way that Sage does, for the queue to submit.
pub async fn save_operation(
    wallet: &TestWallet,
    kind: VaultOperationKind,
    layout: &VaultLayout,
    spend_bundle: SpendBundle,
) -> anyhow::Result<i64> {
    let mut tx = wallet.wallet.db.tx().await?;
    let inner_puzzle_hash = insert_vault_layout(&mut tx, layout, VaultConfigSource::Sage).await?;
    let id = tx
        .insert_vault_operation(&VaultOperation {
            kind,
            inner_puzzle_hash,
            spend_bundle,
            payer: None,
            fee: 0,
            expiration_timestamp: None,
        })
        .await?;
    tx.commit().await?;
    Ok(id)
}

pub fn expires_in(seconds: u64) -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a valid time")
        .as_secs()
        + seconds
}

/// Keeps the signature for the marker of recovery key 2, as if Sage had the key at some point.
pub async fn keep_marker(wallet: &TestWallet, launcher_id: Bytes32) -> anyhow::Result<()> {
    let genesis_challenge = TESTNET11_CONSTANTS.genesis_challenge;
    let marker = VaultMarker::sign(&key(2).sk, genesis_challenge, launcher_id);
    let mut tx = wallet.wallet.db.tx().await?;
    tx.insert_vault_marker(marker.recovery_key, &marker.signature)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Waits until the wallet has found a marker of recovery key 2 on chain, and returns its coin.
pub async fn wait_for_marker(wallet: &TestWallet) -> anyhow::Result<Bytes32> {
    timeout(Duration::from_secs(30), async {
        loop {
            let row = wallet.wallet.db.vault_marker(key(2).pk).await?;
            if let Some(coin_id) = row.and_then(|row| row.coin_id) {
                return Ok(coin_id);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

/// The last thing that was done to the vault, unless that's final.
pub async fn operation(vault: &TestWallet) -> anyhow::Result<Option<VaultOperationRow>> {
    Ok(vault.wallet.db.vault_operations().await?.pop())
}

pub async fn wait_for_operation(
    vault: &TestWallet,
    f: impl Fn(Option<&VaultOperationRow>) -> bool,
) -> anyhow::Result<()> {
    timeout(Duration::from_secs(30), async {
        while !f(operation(vault).await?.as_ref()) {
            sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
    .await?
}

/// Adds blocks, and tells the wallet about them.
pub async fn mine(test: &TestWallet, blocks: u32) -> anyhow::Result<()> {
    let mut sim = test.sim.lock().await;
    for _ in 0..blocks {
        sim.create_block();
    }
    let peak = sim.height();
    drop(sim);
    announce(test, peak - 1).await
}

/// Connects a wallet to a peer on another chain, which doesn't know any of its coins.
pub async fn add_peer_elsewhere(wallet: &TestWallet) -> anyhow::Result<IpAddr> {
    let peer = PeerSimulator::new().await?.connect().await?;
    let ip = IpAddr::from([10, 0, 0, 2]);
    let mut state = wallet.state.lock().await;
    let (height, _) = state.peak().expect("a peak");
    state.add_peer_at(ip, WalletPeer::new(peer));
    state.update_peak(ip, height - 1, Bytes32::default());
    Ok(ip)
}

/// Signs something that changes the vault itself, the way that Sage does. The rest of it still has
/// to be signed by whoever pays.
pub async fn sign_operation(
    wallet: &TestWallet,
    coin_spends: Vec<CoinSpend>,
    action: VaultAction<'_>,
    keys: &[SecretKey],
) -> anyhow::Result<SpendBundle> {
    sign(wallet, coin_spends, action, keys, true).await
}

async fn sign(
    wallet: &TestWallet,
    coin_spends: Vec<CoinSpend>,
    action: VaultAction<'_>,
    keys: &[SecretKey],
    partial: bool,
) -> anyhow::Result<SpendBundle> {
    let status = wallet.wallet.vault_status().await?;
    let hash = vault_transaction_hash(&coin_spends);
    let public_keys: Vec<_> = keys.iter().map(SecretKey::public_key).collect();

    let checked = VaultCheck {
        launcher_id: wallet.wallet.launcher_id()?,
        status: &status,
        keys: &public_keys,
        agg_sig_constants: &wallet.agg_sig,
        genesis_challenge: wallet.wallet.genesis_challenge,
        action,
    }
    .check(coin_spends)?;

    Ok(sign_vault_spends(
        &KeychainVaultSigner::new(keys.to_vec()),
        checked,
        hash,
        partial,
    )
    .await?)
}
