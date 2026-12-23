//! A vault that tests spend by hand, separately from what a wallet knows about it.

use std::{slice, time::Duration};

use chia_wallet_sdk::{
    chia::{
        protocol::{Message, NewPeakWallet, ProtocolMessageTypes},
        puzzle_types::Memos,
        traits::Streamable,
    },
    clvm_utils::TreeHash,
    clvmr::NodePtr,
    driver::Vault,
    prelude::*,
    test::{BlsPair, Simulator, sign_transaction},
};
use sage_database::{VaultConfig, VaultLayout, VaultRecoveryConfig};
use tokio::time::timeout;

use crate::{
    SyncCommand, SyncEvent, TestWallet, build_vault, spend_everyday_side, spend_finish_side,
    spend_recovery_side, vault_layout_hashes,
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

pub fn config(everyday: u64, recovery: u64) -> VaultConfig {
    VaultConfig::new(key(everyday).pk, key(recovery).pk, WAIT)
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

/// Spends the vault with its everyday key, which turns it into the next layout.
pub async fn change(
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
pub async fn touch(
    test: &TestWallet,
    vault: &TestVault,
    everyday: u64,
) -> anyhow::Result<TestVault> {
    change(test, vault, everyday, vault.config().clone(), true).await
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
        None,
        &[recovery_key.pk],
    )?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[recovery_key.sk]).await?;

    Ok(vault.child(VaultLayout::Recovering(Box::new(recovery))))
}

pub async fn finish(test: &TestWallet, vault: &TestVault) -> anyhow::Result<TestVault> {
    let mut ctx = SpendContext::new();
    let spend = spend_finish_side(&mut ctx, vault.recovery())?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), &[]).await?;

    Ok(vault.child(VaultLayout::Active(vault.recovery().target.clone())))
}

pub async fn melt(test: &TestWallet, vault: &TestVault, everyday: u64) -> anyhow::Result<()> {
    let mut ctx = SpendContext::new();
    let delegated = ctx.delegated_spend(Conditions::new().melt_singleton())?;
    let everyday = key(everyday);
    let spend = spend_everyday_side(&mut ctx, &vault.layout, delegated, &[everyday.pk])?;
    vault.vault.spend(&mut ctx, &spend)?;
    push(test, ctx.take(), slice::from_ref(&everyday.sk)).await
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
