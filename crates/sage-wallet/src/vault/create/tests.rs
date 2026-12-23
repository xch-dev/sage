use std::time::Duration;

use chia_wallet_sdk::{prelude::*, signer::AggSigConstants};
use sage_database::{
    VaultConfig, VaultConfigSource, VaultLayout, VaultOperation, VaultOperationKind,
    VaultOperationRow,
};
use test_log::test;
use tokio::time::{sleep, timeout};

use crate::{
    Expected, KeychainVaultSigner, NewVault, PendingVaultSpend, TestWallet, VAULT_FINAL_BLOCKS,
    VaultAction, VaultCheck, VaultCreation, VaultMarker, VaultStatus, WalletError, announce,
    config, find_vault_markers, fund, insert_vault_layout, key, open_vault, record, reorg,
    sign_vault_spends, snapshot, transact_for_vault, vault_payment_coin_id, vault_transaction_hash,
    wait_for_balance,
};

fn genesis_challenge() -> Bytes32 {
    TESTNET11_CONSTANTS.genesis_challenge
}

/// Signs what creates a vault with everyday key 1 the way that Sage does: the vault's part once it
/// has been checked, and the rest with the paying wallet's keys.
async fn sign_creation(
    payer: &TestWallet,
    config: &VaultConfig,
    creation: &VaultCreation,
) -> anyhow::Result<SpendBundle> {
    let status = VaultStatus::missing();
    let hash = vault_transaction_hash(&creation.coin_spends);
    let checked = VaultCheck {
        launcher_id: creation.launcher_id,
        status: &status,
        keys: &[key(1).pk],
        agg_sig_constants: &AggSigConstants::new(genesis_challenge()),
        action: VaultAction::Create { target: config },
    }
    .check(creation.coin_spends.clone())?;
    let bundle = sign_vault_spends(
        &KeychainVaultSigner::new(vec![key(1).sk]),
        checked,
        hash,
        true,
    )
    .await?;

    Ok(payer
        .wallet
        .sign_transaction(bundle, &payer.agg_sig, payer.master_sk.clone(), true)
        .await?)
}

async fn make(
    payer: &TestWallet,
    config: &VaultConfig,
    fee: u64,
    coin_ids: &[Bytes32],
) -> anyhow::Result<(VaultCreation, SpendBundle)> {
    let creation = payer
        .wallet
        .create_vault(
            NewVault {
                config,
                keys: &[key(1).pk],
                fee,
                coin_ids,
                excluded_coin_ids: &[],
            },
            |launcher_id| {
                vec![VaultMarker::sign(
                    &key(2).sk,
                    genesis_challenge(),
                    launcher_id,
                )]
            },
        )
        .await?;
    let bundle = sign_creation(payer, config, &creation).await?;
    Ok((creation, bundle))
}

/// Saves a creation the way that Sage does, and opens the vault, which submits it.
async fn open(
    payer: &TestWallet,
    config: &VaultConfig,
    creation: &VaultCreation,
    bundle: &SpendBundle,
) -> anyhow::Result<TestWallet> {
    let mut tx = payer.wallet.db.tx().await?;
    tx.hold_coins(creation.launcher_id, &creation.coin_ids)
        .await?;
    tx.commit().await?;

    let vault = payer.vault(creation.launcher_id, vec![key(1).pk]).await?;
    let mut tx = vault.wallet.db.tx().await?;
    let inner_puzzle_hash = insert_vault_layout(
        &mut tx,
        &VaultLayout::Active(config.clone()),
        VaultConfigSource::Sage,
    )
    .await?;
    tx.insert_vault_operation(&VaultOperation {
        kind: VaultOperationKind::Create,
        inner_puzzle_hash,
        spend_bundle: bundle.clone(),
        payer: Some(payer.wallet.fingerprint),
        fee: 0,
        expiration_timestamp: None,
    })
    .await?;
    tx.commit().await?;
    Ok(vault)
}

async fn operation(vault: &TestWallet) -> anyhow::Result<Option<VaultOperationRow>> {
    Ok(vault.wallet.db.vault_operations().await?.pop())
}

async fn wait_for(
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

async fn mine(test: &TestWallet, blocks: u32) -> anyhow::Result<()> {
    let mut sim = test.sim.lock().await;
    for _ in 0..blocks {
        sim.create_block();
    }
    let peak = sim.height();
    drop(sim);
    announce(test, peak - 1).await
}

#[test(tokio::test)]
async fn test_create_until_final() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let config = config(1, 2);
    let (creation, bundle) = make(&alice, &config, 100, &[]).await?;
    let launcher_id = creation.launcher_id;

    assert_eq!(
        vault_payment_coin_id(launcher_id, &bundle.coin_spends),
        Some(creation.coin_ids[0])
    );
    record(&alice, launcher_id, "create", &bundle, Expected::Accept).await?;

    let mut vault = open(&alice, &config, &creation, &bundle).await?;
    wait_for(&vault, |row| {
        row.is_some_and(|row| row.confirmed_height.is_some())
    })
    .await?;
    record(&alice, launcher_id, "created", &bundle, Expected::Reject).await?;

    // The recovery key is enough to find it.
    let markers = find_vault_markers(
        &vault.state.lock().await.peers(),
        key(2).pk,
        genesis_challenge(),
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(markers.launcher_ids, [launcher_id]);

    // It was spent once already, so what it signs can move to a newer coin.
    fund(&mut vault, &[500]).await?;
    let coin_spends = vault
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
        .await?;
    assert!(
        PendingVaultSpend::find(launcher_id, &coin_spends).is_some_and(|spend| spend.is_movable)
    );
    transact_for_vault(&vault, coin_spends, &[key(1).sk]).await?;
    wait_for_balance(&mut vault, 300).await?;

    assert!(operation(&vault).await?.is_some());
    mine(&vault, VAULT_FINAL_BLOCKS).await?;
    wait_for(&vault, |row| row.is_none()).await
}

#[test(tokio::test)]
async fn test_reorg_undoes_creation() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let config = config(1, 2);
    let (creation, bundle) = make(&alice, &config, 0, &[]).await?;
    let chain = snapshot(&alice).await?;

    let vault = open(&alice, &config, &creation, &bundle).await?;
    let is_confirmed =
        |row: Option<&VaultOperationRow>| row.is_some_and(|row| row.confirmed_height.is_some());
    wait_for(&vault, is_confirmed).await?;
    let first = operation(&vault)
        .await?
        .and_then(|row| row.confirmed_height);

    let fork = reorg(&alice, &chain).await?;
    announce(&vault, fork).await?;

    // It's submitted again without anyone asking for it.
    wait_for(&vault, |row| {
        row.is_some_and(|row| row.confirmed_height.is_some() && row.confirmed_height != first)
    })
    .await?;
    assert!(
        alice
            .sim
            .lock()
            .await
            .coin_state(creation.launcher_id)
            .is_some()
    );
    Ok(())
}

#[test(tokio::test)]
async fn test_coin_is_used_for_something_else() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let config = config(1, 2);
    let (creation, bundle) = make(&alice, &config, 0, &[]).await?;

    // Such as by the same wallet on another device.
    let coin_spends = alice
        .wallet
        .send_xch(vec![(alice.hardened_puzzle_hash, 5)], 0, Vec::new(), None)
        .await?;
    let other = alice
        .wallet
        .sign_transaction(
            SpendBundle::new(coin_spends, Signature::default()),
            &alice.agg_sig,
            alice.master_sk.clone(),
            false,
        )
        .await?;
    alice.sim.lock().await.new_transaction(other)?;

    let vault = open(&alice, &config, &creation, &bundle).await?;
    sleep(Duration::from_secs(1)).await;
    let row = operation(&vault).await?.expect("still there");
    assert!(!row.is_failed);
    assert_eq!(row.confirmed_height, None);

    mine(&vault, VAULT_FINAL_BLOCKS).await?;
    wait_for(&vault, |row| row.is_some_and(|row| row.is_failed)).await
}

#[test(tokio::test)]
async fn test_give_up() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let config = config(1, 2);
    let (creation, bundle) = make(&alice, &config, 0, &[]).await?;

    let coin_spends = alice
        .wallet
        .cancel_vault_creation(&creation.coin_ids, 10)
        .await?;
    let cancel = alice
        .wallet
        .sign_transaction(
            SpendBundle::new(coin_spends, Signature::default()),
            &alice.agg_sig,
            alice.master_sk.clone(),
            false,
        )
        .await?;

    let vault = alice.vault(creation.launcher_id, vec![key(1).pk]).await?;
    let mut tx = vault.wallet.db.tx().await?;
    let id = tx
        .insert_vault_operation(&VaultOperation {
            kind: VaultOperationKind::Create,
            inner_puzzle_hash: Bytes32::default(),
            spend_bundle: bundle.clone(),
            payer: Some(alice.wallet.fingerprint),
            fee: 0,
            expiration_timestamp: None,
        })
        .await?;
    tx.cancel_vault_operation(id, &cancel).await?;
    tx.commit().await?;

    timeout(Duration::from_secs(30), async {
        while alice
            .sim
            .lock()
            .await
            .coin_state(creation.coin_ids[0])
            .is_none_or(|state| state.spent_height.is_none())
        {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    assert!(operation(&vault).await?.is_some_and(|row| !row.is_failed));

    mine(&vault, VAULT_FINAL_BLOCKS).await?;
    wait_for(&vault, |row| row.is_some_and(|row| row.is_failed)).await?;

    // The vault can't exist anymore.
    record(
        &alice,
        creation.launcher_id,
        "given-up",
        &bundle,
        Expected::Reject,
    )
    .await?;
    assert!(alice.sim.lock().await.new_transaction(bundle).is_err());
    Ok(())
}

#[test(tokio::test)]
async fn test_raise_fee_keeps_the_vault() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let coin_spends = alice
        .wallet
        .send_xch(
            vec![(alice.puzzle_hash, 300), (alice.puzzle_hash, 300)],
            0,
            Vec::new(),
            None,
        )
        .await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;

    let config = config(1, 2);
    let (creation, bundle) = make(&alice, &config, 0, &[]).await?;
    assert_eq!(creation.coin_ids.len(), 1);

    let mut tx = alice.wallet.db.tx().await?;
    tx.hold_coins(creation.launcher_id, &creation.coin_ids)
        .await?;
    tx.commit().await?;

    // Nothing else can use the coin.
    assert_eq!(alice.wallet.db.selectable_xch_coins().await?.len(), 2);
    let error = alice
        .wallet
        .combine(creation.coin_ids.clone(), 0)
        .await
        .unwrap_err();
    assert!(matches!(error, WalletError::HeldCoin(coin_id) if coin_id == creation.coin_ids[0]));

    let (raised, raised_bundle) = make(&alice, &config, 650, &creation.coin_ids).await?;
    assert_eq!(raised.launcher_id, creation.launcher_id);
    assert_eq!(raised.coin_ids[0], creation.coin_ids[0]);
    assert!(raised.coin_ids.len() > 1);
    record(
        &alice,
        creation.launcher_id,
        "raised",
        &raised_bundle,
        Expected::Accept,
    )
    .await?;

    // Nodes only replace a transaction with one that spends everything that it did.
    for spend in &bundle.coin_spends {
        assert!(
            raised_bundle
                .coin_spends
                .iter()
                .any(|other| other.coin == spend.coin)
        );
    }

    alice.sim.lock().await.new_transaction(raised_bundle)?;
    Ok(())
}

#[test(tokio::test)]
async fn test_vault_cannot_pay_for_a_vault() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_, vault) = open_vault(&alice, &[1000]).await?;
    let config = config(1, 2);
    let error = vault
        .wallet
        .create_vault(
            NewVault {
                config: &config,
                keys: &[key(1).pk],
                fee: 0,
                coin_ids: &[],
                excluded_coin_ids: &[],
            },
            |_| Vec::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, WalletError::CannotPayForVault));
    Ok(())
}
