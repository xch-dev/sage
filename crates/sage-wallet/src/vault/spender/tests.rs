mod assets;

use chia_wallet_sdk::prelude::*;
use test_log::test;

use crate::{
    TestVault, TestWallet, VaultSafetyError, WalletError, assert_before_seconds, change, config,
    create, fund, key, sign_for_vault, start, transact_for_vault, wait_for_balance, wait_for_vault,
};

/// A vault with everyday key 1 and recovery key 2, opened as a wallet with its everyday key.
async fn open(test: &TestWallet, amounts: &[u64]) -> anyhow::Result<(TestVault, TestWallet)> {
    let vault = create(test, config(1, 2), true).await?;
    let mut wallet = test.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_vault(&mut wallet, &vault).await?;
    fund(&mut wallet, amounts).await?;
    Ok((vault, wallet))
}

#[test(tokio::test)]
async fn test_send_combine_and_split() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open(&alice, &[1000, 500]).await?;
    let keys = [key(1).sk];

    // It takes both coins, and the change comes back to the vault.
    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 1200)], 50, Vec::new(), None)
        .await?;
    assert_eq!(coin_spends.len(), 3);
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_balance(&mut wallet, 250).await?;
    wait_for_balance(&mut alice, 1200).await?;

    let split = wallet
        .wallet
        .db
        .selectable_xch_coins()
        .await?
        .iter()
        .map(Coin::coin_id)
        .collect();
    let coin_spends = wallet.wallet.split(split, 5, 0).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_balance(&mut wallet, 250).await?;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    assert_eq!(coins.len(), 5);

    let coin_ids = coins.iter().map(Coin::coin_id).collect();
    let coin_spends = wallet.wallet.combine(coin_ids, 10).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_balance(&mut wallet, 240).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_coins().await?.len(), 1);

    Ok(())
}

/// Both are signed for the same vault coin, so the second has to use the one that the first made.
#[test(tokio::test)]
async fn test_several_sends_at_once() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open(&alice, &[1000, 1000, 1000]).await?;
    let keys = [key(1).sk];

    for amount in [600, 700, 800] {
        let coin_spends = wallet
            .wallet
            .send_xch(vec![(alice.puzzle_hash, amount)], 0, Vec::new(), None)
            .await?;
        transact_for_vault(&wallet, coin_spends, &keys).await?;
    }
    assert_eq!(wallet.wallet.db.mempool_items().await?.len(), 3);

    wait_for_balance(&mut wallet, 900).await?;
    wait_for_balance(&mut alice, 2100).await?;
    Ok(())
}

#[test(tokio::test)]
async fn test_everything_expires() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, wallet) = open(&alice, &[1000]).await?;

    // There's no limit in general, but there always is for a vault.
    for (setting, expected) in [(0, 3600), (600, 600)] {
        wallet.wallet.set_transaction_expiration(setting);
        let coin_spends = wallet
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 1000)], 0, Vec::new(), None)
            .await?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let expirations = assert_before_seconds(&coin_spends)?;
        assert_eq!(expirations.len(), 1, "only the vault should say it");
        assert!(expirations[0] <= now + expected && expirations[0] > now + expected - 60);
    }

    Ok(())
}

#[test(tokio::test)]
async fn test_vault_that_cannot_be_used() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open(&alice, &[1000]).await?;
    let send = |wallet: &TestWallet| {
        let wallet = wallet.wallet.clone();
        let puzzle_hash = alice.puzzle_hash;
        async move {
            wallet
                .send_xch(vec![(puzzle_hash, 1000)], 0, Vec::new(), None)
                .await
        }
    };

    // Its keys changed to ones that Sage doesn't have.
    let changed = change(&alice, &vault, 1, config(3, 2), true).await?;
    wait_for_vault(&mut wallet, &changed).await?;
    assert!(matches!(
        send(&wallet).await,
        Err(WalletError::ViewOnlyVault)
    ));

    let other = alice.vault(vault.launcher_id(), Vec::new()).await?;
    assert!(matches!(
        send(&other).await,
        Err(WalletError::ViewOnlyVault)
    ));

    let started = start(&alice, &changed, 2, config(1, 2)).await?;
    wait_for_vault(&mut wallet, &started).await?;
    assert!(matches!(
        send(&wallet).await,
        Err(WalletError::VaultSafety(VaultSafetyError::Recovering))
    ));

    Ok(())
}

/// A send that was signed before a recovery started stays valid if it's stopped, so its coins have
/// to be kept until then.
#[test(tokio::test)]
async fn test_send_waits_out_a_recovery() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open(&alice, &[1000]).await?;

    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 1000)], 0, Vec::new(), None)
        .await?;
    let spend_bundle = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;

    let started = start(&alice, &vault, 2, config(3, 2)).await?;
    wait_for_vault(&mut wallet, &started).await?;
    wallet.push_bundle(spend_bundle).await?;

    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert_eq!(wallet.wallet.db.mempool_items().await?.len(), 1);
    assert!(wallet.wallet.db.selectable_xch_coins().await?.is_empty());

    change(&alice, &started, 1, config(1, 2), true).await?;
    wait_for_balance(&mut wallet, 0).await?;
    wait_for_balance(&mut alice, 1000).await?;
    Ok(())
}
