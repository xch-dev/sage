use std::{slice, time::Duration};

use sage_database::{VaultLayout, VaultOperationKind, VaultOperationRow};
use test_log::test;
use tokio::time::sleep;

use crate::{
    Expected, PendingVaultSpend, TestVault, TestWallet, VAULT_FINAL_BLOCKS, VaultAction,
    VaultPayment, add_peer_elsewhere, announce, change, config, expires_in,
    insert_vault_transaction, key, mine, open_vault, operation, record, reorg, save_operation,
    sign_for_vault, sign_operation, snapshot, touch, transact_for_vault, wait_for_balance,
    wait_for_operation, wait_for_vault,
};

use super::*;

/// Changes the everyday key from 1 to 3, paid for by the vault.
async fn make(
    wallet: &TestWallet,
    target: &VaultConfig,
    fee: u64,
    expires_at: u64,
) -> anyhow::Result<SpendBundle> {
    let mut ctx = SpendContext::new();
    wallet
        .wallet
        .replace_vault_keys(
            &mut ctx,
            &wallet.wallet.vault_status().await?,
            VaultReplacement {
                target,
                keys: &[key(1).pk, key(3).pk],
                markers: &[],
                expires_at,
            },
            fee,
            &[],
        )
        .await?;
    sign_change(wallet, target, ctx.take()).await
}

async fn sign_change(
    wallet: &TestWallet,
    target: &VaultConfig,
    coin_spends: Vec<CoinSpend>,
) -> anyhow::Result<SpendBundle> {
    let action = VaultAction::ChangeKeys { target };
    sign_operation(wallet, coin_spends, action, &[key(1).sk, key(3).sk]).await
}

/// Saves it the way that Sage does, for the queue to submit.
async fn save(
    wallet: &TestWallet,
    target: &VaultConfig,
    spend_bundle: SpendBundle,
) -> anyhow::Result<i64> {
    save_operation(
        wallet,
        VaultOperationKind::ChangeKeys,
        &VaultLayout::Active(target.clone()),
        spend_bundle,
    )
    .await
}

fn is_confirmed(row: Option<&VaultOperationRow>) -> bool {
    row.is_some_and(|row| row.confirmed_height.is_some())
}

/// The vault once its keys have changed and the new ones have spent it.
fn changed(vault: &TestVault, target: &VaultConfig) -> TestVault {
    let layout = VaultLayout::Active(target.clone());
    vault.child(layout.clone()).child(layout)
}

#[test(tokio::test)]
async fn test_change_keys_until_final() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000, 500]).await?;
    let launcher_id = vault.launcher_id();
    let target = config(3, 2);

    let bundle = make(&wallet, &target, 100, expires_in(600)).await?;
    record(
        &alice,
        launcher_id,
        "change-keys",
        &bundle,
        Expected::Accept,
    )
    .await?;
    let old = sign_for_vault(
        &wallet,
        wallet
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
            .await?,
        &[key(1).sk],
    )
    .await?;

    save(&wallet, &target, bundle.clone()).await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    wait_for_vault(&mut wallet, &changed(&vault, &target)).await?;
    wait_for_balance(&mut wallet, 1400).await?;
    record(
        &alice,
        launcher_id,
        "changed-keys",
        &bundle,
        Expected::Reject,
    )
    .await?;

    // What the old key signed isn't valid anymore, and it can't sign anything else. A reorg could
    // still undo that for a while.
    record(&alice, launcher_id, "old-key", &old, Expected::Reject).await?;
    let status = wallet.wallet.vault_status().await?;
    let spent_height = status.history.coins[1].spent_height.expect("spent");
    let old = PendingVaultSpend::find(launcher_id, &old.coin_spends).expect("a vault spend");
    let final_height = spent_height + VAULT_FINAL_BLOCKS;
    assert_eq!(old.replaced_coin_id(&status, final_height - 1), None);
    assert_eq!(
        old.replaced_coin_id(&status, final_height),
        Some(vault.coin_id())
    );
    let error = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
        .await
        .unwrap_err();
    assert!(matches!(error, WalletError::ViewOnlyVault));

    // The first spend is already done, so what the new key signs can move to a newer coin.
    let mut reopened = alice.vault(launcher_id, vec![key(3).pk]).await?;
    wait_for_vault(&mut reopened, &changed(&vault, &target)).await?;
    wait_for_balance(&mut reopened, 1400).await?;
    let coin_spends = reopened
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
        .await?;
    assert!(
        PendingVaultSpend::find(launcher_id, &coin_spends).is_some_and(|spend| spend.is_movable)
    );
    transact_for_vault(&reopened, coin_spends, &[key(3).sk]).await?;
    wait_for_balance(&mut reopened, 1200).await?;

    mine(&wallet, VAULT_FINAL_BLOCKS).await?;
    wait_for_operation(&wallet, |row| row.is_none()).await
}

/// The user can delete the old keys once a change is final, so one peer can't decide that.
#[test(tokio::test)]
async fn test_peers_agree_that_a_change_is_final() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[]).await?;
    let target = config(3, 2);
    let bundle = make(&wallet, &target, 0, expires_in(600)).await?;
    save(&wallet, &target, bundle).await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    wait_for_vault(&mut wallet, &changed(&vault, &target)).await?;

    let other = add_peer_elsewhere(&wallet).await?;
    mine(&wallet, VAULT_FINAL_BLOCKS).await?;
    // One that's behind wouldn't be asked.
    let height = wallet.sim.lock().await.height();
    let mut state = wallet.state.lock().await;
    state.update_peak(other, height, Bytes32::default());
    drop(state);
    sleep(Duration::from_secs(1)).await;
    assert!(operation(&wallet).await?.is_some());
    let status = wallet.wallet.vault_status().await?;
    assert!(!status.history.current().expect("synced").is_settled);

    wallet.state.lock().await.remove_peer(other);
    wait_for_operation(&wallet, |row| row.is_none()).await
}

/// The same goes for saying that it didn't work out, which would let the user delete the new keys.
#[test(tokio::test)]
async fn test_peers_agree_that_a_change_failed() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[]).await?;
    let target = config(3, 2);
    let bundle = make(&wallet, &target, 0, expires_in(600)).await?;

    let elsewhere = change(&alice, &vault, 1, config(4, 2), true).await?;
    wait_for_vault(&mut wallet, &elsewhere).await?;
    save(&wallet, &target, bundle).await?;

    let other = add_peer_elsewhere(&wallet).await?;
    mine(&wallet, VAULT_FINAL_BLOCKS).await?;
    // One that's behind wouldn't be asked.
    let height = wallet.sim.lock().await.height();
    let mut state = wallet.state.lock().await;
    state.update_peak(other, height, Bytes32::default());
    drop(state);
    sleep(Duration::from_secs(1)).await;
    assert!(!operation(&wallet).await?.expect("saved").is_failed);

    wallet.state.lock().await.remove_peer(other);
    wait_for_operation(&wallet, |row| row.is_some_and(|row| row.is_failed)).await
}

#[test(tokio::test)]
async fn test_reorg_undoes_a_change() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[]).await?;
    let target = config(3, 2);
    let bundle = make(&wallet, &target, 0, expires_in(600)).await?;
    let chain = snapshot(&alice).await?;

    save(&wallet, &target, bundle).await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    let first = operation(&wallet)
        .await?
        .and_then(|row| row.confirmed_height);

    let fork = reorg(&alice, &chain).await?;
    announce(&wallet, fork).await?;
    wait_for_operation(&wallet, |row| {
        row.is_some_and(|row| row.confirmed_height.is_some() && row.confirmed_height != first)
    })
    .await?;

    let changed = changed(&vault, &target);
    assert!(
        alice
            .sim
            .lock()
            .await
            .coin_state(changed.coin_id())
            .is_some()
    );
    Ok(())
}

/// Nothing else is signed in the meantime, since it would be for the old keys.
#[test(tokio::test)]
async fn test_other_spends_wait_for_a_change() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let target = config(3, 2);
    let bundle = make(&wallet, &target, 0, expires_in(600)).await?;

    // It can't be confirmed anymore, so it has to be signed again.
    let moved = touch(&alice, &vault, 1).await?;
    wait_for_vault(&mut wallet, &moved).await?;
    record(
        &alice,
        vault.launcher_id(),
        "stale-change",
        &bundle,
        Expected::Reject,
    )
    .await?;
    let id = save(&wallet, &target, bundle).await?;

    let send = || {
        wallet
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
    };
    assert!(matches!(send().await, Err(WalletError::VaultIsChanging)));

    let mut tx = wallet.wallet.db.tx().await?;
    tx.cancel_vault_operation(id, None).await?;
    tx.commit().await?;
    send().await?;

    // It's kept until nothing can undo that the vault was used for something else.
    sleep(Duration::from_secs(1)).await;
    assert!(operation(&wallet).await?.is_some());
    mine(&wallet, VAULT_FINAL_BLOCKS).await?;
    wait_for_operation(&wallet, |row| row.is_none()).await
}

/// Both of them spend the same vault coin, but only the change can be signed again.
#[test(tokio::test)]
async fn test_change_waits_for_other_spends() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let target = config(3, 2);

    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
        .await?;
    let signed = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;

    // Nodes turn it down, so it stays pending.
    let unsigned = SpendBundle::new(signed.coin_spends, Signature::default());
    wallet.wallet.hold_signed_transaction(&unsigned).await?;
    let mut transaction = wallet.wallet.db.vault_transactions().await?.remove(0);
    transaction.is_submitted = true;
    let peer = wallet.state.lock().await.acquire_peer().expect("a peer");
    insert_vault_transaction(
        &wallet.wallet.db,
        &peer,
        TESTNET11_CONSTANTS.genesis_challenge,
        transaction.clone(),
    )
    .await?;

    let bundle = make(&wallet, &target, 0, expires_in(600)).await?;
    save(&wallet, &target, bundle).await?;
    sleep(Duration::from_secs(2)).await;
    assert!(!is_confirmed(operation(&wallet).await?.as_ref()));

    let mut tx = wallet.wallet.db.tx().await?;
    tx.remove_mempool_item(transaction.hash).await?;
    tx.commit().await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    wait_for_vault(&mut wallet, &changed(&vault, &target)).await?;

    // It was for keys that the vault never has again, so it doesn't keep the coins for longer.
    mine(&wallet, VAULT_FINAL_BLOCKS).await?;
    wait_for_balance(&mut wallet, 1000).await?;
    assert!(wallet.wallet.db.vault_transactions().await?.is_empty());
    Ok(())
}

#[test(tokio::test)]
async fn test_another_wallet_pays_for_a_change() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let (vault, wallet) = open_vault(&alice, &[]).await?;
    let launcher_id = vault.launcher_id();
    let target = config(3, 2);
    let expires_at = expires_in(600);
    let status = wallet.wallet.vault_status().await?;

    let mut ctx = SpendContext::new();
    let coin_ids = alice
        .wallet
        .pay_for_vault(
            &mut ctx,
            VaultPayment {
                vault_coin_id: vault.coin_id(),
                fee: 100,
                expires_at: Some(expires_at),
                coin_ids: &[],
                excluded_coin_ids: &[],
                markers: &[],
            },
        )
        .await?;
    assert_eq!(coin_ids.len(), 1);
    let payment = ctx.take();

    wallet
        .wallet
        .replace_vault_keys(
            &mut ctx,
            &status,
            VaultReplacement {
                target: &target,
                keys: &[key(1).pk, key(3).pk],
                markers: &[],
                expires_at,
            },
            0,
            &[],
        )
        .await?;
    let coin_spends = ctx.take().into_iter().chain(payment.clone()).collect();
    let bundle = sign_change(&wallet, &target, coin_spends).await?;
    let bundle = alice
        .wallet
        .sign_transaction(bundle, &alice.agg_sig, alice.master_sk.clone(), true)
        .await?;
    record(
        &alice,
        launcher_id,
        "paid-change",
        &bundle,
        Expected::Accept,
    )
    .await?;

    // The fee is only for this. Nobody can take it by itself.
    let only_payment = alice
        .wallet
        .sign_transaction(
            SpendBundle::new(payment, Signature::default()),
            &alice.agg_sig,
            alice.master_sk.clone(),
            false,
        )
        .await?;
    record(
        &alice,
        launcher_id,
        "payment-alone",
        &only_payment,
        Expected::Reject,
    )
    .await?;

    save(&wallet, &target, bundle).await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    let state = alice.sim.lock().await.coin_state(coin_ids[0]);
    assert!(state.is_some_and(|state| state.spent_height.is_some()));

    // A vault can't do this for another one.
    let error = wallet
        .wallet
        .pay_for_vault(
            &mut ctx,
            VaultPayment {
                vault_coin_id: vault.coin_id(),
                fee: 100,
                expires_at: None,
                coin_ids: slice::from_ref(&coin_ids[0]),
                excluded_coin_ids: &[],
                markers: &[],
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(error, WalletError::CannotPayForVault));
    Ok(())
}
