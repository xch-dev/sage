use std::time::Duration;

use chia_wallet_sdk::types::run_puzzle;
use sage_database::{VaultMember, VaultOperationKind, VaultOperationRow, VaultSigners};
use test_log::test;
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

use crate::{
    Expected, PendingVaultSpend, SyncEvent, TestVault, TestWallet, VaultAction,
    VaultOperationQueue, VaultPayment, VaultReplacement, VaultWatchQueue, WAIT, announce, change,
    config, create, expires_in, fund, keep_marker, key, mine, missing_vault_markers, open_vault,
    operation, record, reorg, save_operation, sign_operation, snapshot, start, start_without_memo,
    vault_marker_puzzle_hash, wait_for_balance, wait_for_marker, wait_for_operation,
    wait_for_vault,
};

use super::*;

fn is_confirmed(row: Option<&VaultOperationRow>) -> bool {
    row.is_some_and(|row| row.confirmed_height.is_some())
}

/// Sets when the vault's current coin was created and what time it is on chain, which wallets can't
/// find out from the simulator.
async fn set_times(wallet: &TestWallet, created: i64, now: i64) -> anyhow::Result<()> {
    let db = &wallet.wallet.db;
    let history = db.vault_history(wallet.wallet.launcher_id()?).await?;
    let current = history.current().expect("synced");
    let height = current.created_height.expect("on chain");
    let hash = Bytes32::default();
    db.insert_block(height, hash, Some(created), false).await?;
    db.insert_block(height + 1, hash, Some(now), false).await?;
    Ok(())
}

async fn is_wait_over(wallet: &TestWallet) -> anyhow::Result<Option<bool>> {
    let now = wallet.wallet.db.chain_timestamp().await?;
    Ok(wallet.wallet.vault_status().await?.is_wait_over(now))
}

/// Starts a recovery with recovery key 2, whose fee another wallet pays.
async fn start_paid(
    alice: &TestWallet,
    wallet: &TestWallet,
    vault: &TestVault,
    target: &VaultConfig,
) -> anyhow::Result<(TestVault, SpendBundle)> {
    let expires_at = expires_in(600);
    let status = wallet.wallet.vault_status().await?;
    let recovery_keys = status.config.as_ref().expect("known").recovery.clone();
    let markers = missing_vault_markers(
        &wallet.wallet.db,
        vault.launcher_id(),
        recovery_keys.bls_keys(),
    )
    .await?;

    let mut ctx = SpendContext::new();
    alice
        .wallet
        .pay_for_vault(
            &mut ctx,
            VaultPayment {
                vault_coin_id: vault.coin_id(),
                fee: 100,
                expires_at: Some(expires_at),
                coin_ids: &[],
                excluded_coin_ids: &[],
                markers: &markers,
            },
        )
        .await?;
    let recovery = wallet.wallet.start_vault_recovery(
        &mut ctx,
        &status,
        VaultRecoveryStart {
            target,
            keys: &[key(2).pk],
            expires_at,
        },
    )?;
    let action = VaultAction::StartRecovery {
        recovery: &recovery,
    };
    let bundle = sign_operation(wallet, ctx.take(), action, &[key(2).sk]).await?;
    let bundle = alice
        .wallet
        .sign_transaction(bundle, &alice.agg_sig, alice.master_sk.clone(), true)
        .await?;

    Ok((
        vault.child(VaultLayout::Recovering(Box::new(recovery))),
        bundle,
    ))
}

async fn finish_with(
    wallet: &TestWallet,
    first_spend: Option<VaultRecoveryFirstSpend<'_>>,
) -> anyhow::Result<SpendBundle> {
    let mut ctx = SpendContext::new();
    let status = wallet.wallet.vault_status().await?;
    wallet
        .wallet
        .finish_vault_recovery(&mut ctx, &status, first_spend)?;
    let Some(VaultLayout::Recovering(recovery)) = &status.layout else {
        anyhow::bail!("there's no known recovery");
    };
    let action = VaultAction::FinishRecovery {
        target: &recovery.target,
    };
    sign_operation(wallet, ctx.take(), action, &[key(3).sk]).await
}

#[test(tokio::test)]
async fn test_start_and_finish() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let (vault, mut wallet) = open_vault(&alice, &[500]).await?;
    let launcher_id = vault.launcher_id();
    let target = config(3, 2);
    keep_marker(&wallet, launcher_id).await?;

    let (started, bundle) = start_paid(&alice, &wallet, &vault, &target).await?;
    record(&alice, launcher_id, "start", &bundle, Expected::Accept).await?;
    let start = VaultOperationKind::StartRecovery;
    save_operation(&wallet, start, &started.layout, bundle.clone()).await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    wait_for_vault(&mut wallet, &started).await?;
    record(&alice, launcher_id, "started", &bundle, Expected::Reject).await?;

    // What pays the fee leaves the marker, and gets the rest back.
    let marker_id = wait_for_marker(&wallet).await?;
    let sim = alice.sim.lock().await;
    let coin = sim.coin_state(marker_id).expect("on chain").coin;
    drop(sim);
    assert_eq!(coin.puzzle_hash, vault_marker_puzzle_hash(key(2).pk));
    wait_for_balance(&mut alice, 900).await?;

    // The vault can receive during the wait, but not send.
    fund(&mut wallet, &[250]).await?;
    let error = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WalletError::VaultSafety(VaultSafetyError::Recovering)
    ));

    // Finishing waits for the time on chain, whatever this device's clock says.
    assert_eq!(is_wait_over(&wallet).await?, None);
    let wait = i64::try_from(WAIT)?;
    set_times(&wallet, 5000, 5000 + wait - 1).await?;
    assert_eq!(is_wait_over(&wallet).await?, Some(false));
    alice.sim.lock().await.pass_time(WAIT);

    let first_spend = VaultRecoveryFirstSpend {
        keys: &[key(3).pk],
        markers: &[],
        expires_at: expires_in(600),
    };
    let bundle = finish_with(&wallet, Some(first_spend)).await?;
    record(&alice, launcher_id, "finish", &bundle, Expected::Accept).await?;
    let layout = VaultLayout::Active(target);
    save_operation(
        &wallet,
        VaultOperationKind::FinishRecovery,
        &layout,
        bundle.clone(),
    )
    .await?;
    sleep(Duration::from_secs(1)).await;
    let row = operation(&wallet).await?.expect("it's pending");
    assert!(!is_confirmed(Some(&row)));

    // Sage only lets it go on after the wait, once it has checked it again.
    assert!(!row.is_ready);
    set_times(&wallet, 5000, 5000 + wait).await?;
    assert_eq!(is_wait_over(&wallet).await?, Some(true));
    let mut tx = wallet.wallet.db.tx().await?;
    tx.set_vault_operation_ready(row.id, true).await?;
    tx.commit().await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    let finished = started.child(layout.clone()).child(layout);
    wait_for_vault(&mut wallet, &finished).await?;
    record(&alice, launcher_id, "finished", &bundle, Expected::Reject).await?;

    // The first spend is already done, so what the new key signs can move to a newer coin.
    let mut wallet = alice.vault(launcher_id, vec![key(3).pk]).await?;
    wait_for_vault(&mut wallet, &finished).await?;
    wait_for_balance(&mut wallet, 750).await?;
    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 200)], 0, Vec::new(), None)
        .await?;
    assert!(
        PendingVaultSpend::find(launcher_id, &coin_spends).is_some_and(|spend| spend.is_movable)
    );
    Ok(())
}

/// Otherwise, whoever sees the payment could take the fee without what it's for.
#[test(tokio::test)]
async fn test_payment_only_works_with_the_vault() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let (vault, _wallet) = open_vault(&alice, &[]).await?;
    let expires_at = expires_in(600);

    let mut ctx = SpendContext::new();
    alice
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
    let coin_spends = ctx.take();
    assert_eq!(coin_spends.len(), 1);

    let puzzle = ctx.alloc(&coin_spends[0].puzzle_reveal)?;
    let solution = ctx.alloc(&coin_spends[0].solution)?;
    let output = run_puzzle(&mut ctx, puzzle, solution)?;
    let conditions: Vec<Condition> = ctx.extract(output)?;
    assert!(conditions.iter().any(|condition| matches!(
        condition,
        Condition::AssertConcurrentSpend(condition) if condition.coin_id == vault.coin_id()
    )));
    assert!(conditions.iter().any(|condition| matches!(
        condition,
        Condition::AssertBeforeSecondsAbsolute(condition) if condition.seconds == expires_at
    )));

    let bundle = SpendBundle::new(coin_spends, Signature::default());
    let bundle = alice
        .wallet
        .sign_transaction(bundle, &alice.agg_sig, alice.master_sk.clone(), false)
        .await?;
    record(
        &alice,
        vault.launcher_id(),
        "payment-alone",
        &bundle,
        Expected::Reject,
    )
    .await
}

/// Runs something in the background of a wallet for a while.
async fn run(queue: impl Future<Output = Result<(), WalletError>>) {
    timeout(Duration::from_secs(1), queue)
        .await
        .expect_err("it doesn't stop by itself");
}

/// Nobody has to open anything for Sage to notice that the wait is over, or that one peer got it
/// wrong when it started.
#[test(tokio::test)]
async fn test_time_on_chain_during_a_recovery() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[]).await?;
    let launcher_id = vault.launcher_id();
    let started = start(&alice, &vault, 2, config(3, 2)).await?;
    wait_for_vault(&mut wallet, &started).await?;

    let (db, state) = (&wallet.wallet.db, &wallet.state);
    let genesis_challenge = wallet.wallet.genesis_challenge;
    let (event_sender, mut events) = mpsc::channel(10);
    let watch = || {
        VaultWatchQueue::new(
            db.clone(),
            launcher_id,
            genesis_challenge,
            state.clone(),
            event_sender.clone(),
            true,
        )
        .start(Duration::from_millis(100))
    };
    let created = async || {
        let history = db.vault_history(launcher_id).await?;
        anyhow::Ok(history.current().and_then(|coin| coin.created_timestamp))
    };
    let wait = i64::try_from(WAIT)?;

    set_times(&wallet, 5000, 5000).await?;
    state.lock().await.set_block_timestamp(5000 + WAIT - 1);
    run(watch()).await;
    assert_eq!(is_wait_over(&wallet).await?, Some(false));

    mine(&wallet, 2).await?;
    state.lock().await.set_block_timestamp(5000 + WAIT);
    run(watch()).await;
    assert_eq!(is_wait_over(&wallet).await?, Some(true));
    assert!(matches!(events.try_recv()?, SyncEvent::VaultUpdated));

    // It started far in the future, according to whoever was asked first.
    set_times(&wallet, 5000 + 1000 * wait, 5000 + 1000 * wait).await?;
    assert_eq!(is_wait_over(&wallet).await?, Some(false));
    state.lock().await.set_block_timestamp(5000);
    let check = VaultOperationQueue::new(
        db.clone(),
        launcher_id,
        genesis_challenge,
        state.clone(),
        event_sender.clone(),
        true,
    );
    run(check.start(Duration::from_millis(100))).await;
    assert_eq!(created().await?, Some(5000));

    Ok(())
}

/// If the new everyday key is lost during the wait, the recovery key is still enough.
#[test(tokio::test)]
async fn test_recover_again_without_the_new_key() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let (vault, mut wallet) = open_vault(&alice, &[]).await?;
    let launcher_id = vault.launcher_id();

    let started = start(&alice, &vault, 2, config(3, 2)).await?;
    wait_for_vault(&mut wallet, &started).await?;
    keep_marker(&wallet, launcher_id).await?;

    // There can't be two at once.
    let error = start_paid(&alice, &wallet, &started, &config(4, 2))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("being recovered"), "{error}");

    alice.sim.lock().await.pass_time(WAIT);
    let bundle = finish_with(&wallet, None).await?;
    record(
        &alice,
        launcher_id,
        "finish-alone",
        &bundle,
        Expected::Accept,
    )
    .await?;
    let layout = VaultLayout::Active(config(3, 2));
    save_operation(&wallet, VaultOperationKind::FinishRecovery, &layout, bundle).await?;
    wait_for_operation(&wallet, is_confirmed).await?;
    let finished = started.child(layout);
    wait_for_vault(&mut wallet, &finished).await?;

    let (again, bundle) = start_paid(&alice, &wallet, &finished, &config(4, 2)).await?;
    record(
        &alice,
        launcher_id,
        "start-again",
        &bundle,
        Expected::Accept,
    )
    .await?;
    let start = VaultOperationKind::StartRecovery;
    save_operation(&wallet, start, &again.layout, bundle).await?;
    wait_for_vault(&mut wallet, &again).await?;
    Ok(())
}

/// Whoever starts a recovery can leave out what it leads to. The everyday key can stop it anyway.
#[test(tokio::test)]
async fn test_stop_an_unknown_recovery() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let launcher_id = vault.launcher_id();

    let stop = async |wallet: &TestWallet, target: &VaultConfig, fee| {
        let mut ctx = SpendContext::new();
        let status = wallet.wallet.vault_status().await?;
        assert!(status.recovery.is_some() && status.layout.is_none());
        assert!(status.can_sign_with(&[key(1).pk]));

        // Nobody knows what finishing it would do.
        assert!(matches!(
            wallet.wallet.finish_vault_recovery(&mut ctx, &status, None),
            Err(WalletError::VaultSafety(VaultSafetyError::UnknownLayout))
        ));

        let replacement = VaultReplacement {
            target,
            keys: &[key(1).pk],
            markers: &[],
            expires_at: expires_in(600),
        };
        wallet
            .wallet
            .replace_vault_keys(&mut ctx, &status, replacement, fee, &[])
            .await?;
        let coin_spends = ctx.take();

        // It's only signed as what it is.
        for action in [
            VaultAction::ChangeKeys { target },
            VaultAction::FinishRecovery { target },
        ] {
            assert!(
                sign_operation(wallet, coin_spends.clone(), action, &[key(1).sk])
                    .await
                    .is_err()
            );
        }

        let action = VaultAction::StopRecovery { target };
        let bundle = sign_operation(wallet, coin_spends, action, &[key(1).sk]).await?;
        record(&alice, launcher_id, "stop", &bundle, Expected::Accept).await?;
        save_operation(
            wallet,
            VaultOperationKind::StopRecovery,
            &VaultLayout::Active(target.clone()),
            bundle,
        )
        .await?;
        wait_for_operation(wallet, is_confirmed).await
    };

    let started = start_without_memo(&alice, &vault, 2, config(3, 2)).await?;
    wait_until_recovering(&wallet, &started).await?;
    stop(&wallet, &config(1, 2), 0).await?;
    let layout = vault.layout.clone();
    let stopped = started.child(layout.clone()).child(layout);
    wait_for_vault(&mut wallet, &stopped).await?;

    let mut tx = wallet.wallet.db.tx().await?;
    for row in tx.vault_operations().await? {
        tx.delete_vault_operation(row.id).await?;
    }
    tx.commit().await?;

    // The same recovery can be started again, unless the recovery key is replaced.
    let started = start_without_memo(&alice, &stopped, 2, config(3, 2)).await?;
    wait_until_recovering(&wallet, &started).await?;
    stop(&wallet, &config(1, 5), 100).await?;
    let layout = VaultLayout::Active(config(1, 5));
    let stopped = started.child(layout.clone()).child(layout);
    wait_for_vault(&mut wallet, &stopped).await?;
    wait_for_balance(&mut wallet, 900).await
}

/// If another app replaced the recovery key without saying how, what the vault was before that must
/// not be brought back. The everyday key can still stop a recovery by replacing the recovery key.
#[test(tokio::test)]
async fn test_stop_never_goes_back_further() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[]).await?;

    let changed = change(&alice, &vault, 1, config(1, 5), false).await?;
    wait_until_recovering(&wallet, &changed).await?;
    let started = start(&alice, &changed, 5, config(3, 5)).await?;
    wait_until_recovering(&wallet, &started).await?;

    let status = wallet.wallet.vault_status().await?;
    assert!(status.layout.is_some() && status.config.is_none());
    assert!(status.can_sign_with(&[key(1).pk]));

    let stop = async |target: &VaultConfig| {
        let mut ctx = SpendContext::new();
        let replacement = VaultReplacement {
            target,
            keys: &[key(1).pk],
            markers: &[],
            expires_at: expires_in(600),
        };
        wallet
            .wallet
            .replace_vault_keys(&mut ctx, &status, replacement, 0, &[])
            .await?;
        let action = VaultAction::StopRecovery { target };
        sign_operation(&wallet, ctx.take(), action, &[key(1).sk]).await
    };

    assert!(stop(&config(1, 2)).await.is_err());
    let bundle = stop(&config(1, 7)).await?;
    alice.peer.send_transaction(bundle).await?;

    let layout = VaultLayout::Active(config(1, 7));
    let stopped = started.child(layout.clone()).child(layout);
    wait_for_vault(&mut wallet, &stopped).await
}

async fn wait_until_recovering(wallet: &TestWallet, started: &TestVault) -> anyhow::Result<()> {
    timeout(Duration::from_secs(30), async {
        while wallet
            .wallet
            .vault_status()
            .await?
            .history
            .current()
            .is_none_or(|current| current.coin != started.vault.coin)
        {
            sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
    .await?
}

/// Another app's keys don't have to work the way that Sage's do.
#[test(tokio::test)]
async fn test_recover_with_another_apps_keys() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let puzzle_signed = |public_key| {
        VaultSigners::single(VaultMember::Bls {
            public_key,
            puzzle_signed: true,
        })
    };
    let before = VaultConfig {
        everyday: puzzle_signed(key(1).pk),
        recovery: puzzle_signed(key(2).pk),
        ..config(1, 2)
    };
    let vault = create(&alice, before.clone(), true).await?;
    let launcher_id = vault.launcher_id();
    let mut wallet = alice.vault(launcher_id, Vec::new()).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    // The recovery key stays the way it is, and only the everyday key is Sage's.
    let target = VaultConfig {
        everyday: config(3, 2).everyday,
        ..before
    };
    let (started, bundle) = start_paid(&alice, &wallet, &vault, &target).await?;
    record(
        &alice,
        launcher_id,
        "start-puzzle",
        &bundle,
        Expected::Accept,
    )
    .await?;
    let kind = VaultOperationKind::StartRecovery;
    save_operation(&wallet, kind, &started.layout, bundle).await?;
    wait_for_vault(&mut wallet, &started).await?;

    alice.sim.lock().await.pass_time(WAIT);
    let first_spend = VaultRecoveryFirstSpend {
        keys: &[key(3).pk],
        markers: &[],
        expires_at: expires_in(600),
    };
    let bundle = finish_with(&wallet, Some(first_spend)).await?;
    record(
        &alice,
        launcher_id,
        "finish-puzzle",
        &bundle,
        Expected::Accept,
    )
    .await?;
    Ok(())
}

#[test(tokio::test)]
async fn test_reorg_undoes_a_start() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let (vault, wallet) = open_vault(&alice, &[]).await?;
    let (started, bundle) = start_paid(&alice, &wallet, &vault, &config(3, 2)).await?;
    let chain = snapshot(&alice).await?;

    let kind = VaultOperationKind::StartRecovery;
    save_operation(&wallet, kind, &started.layout, bundle).await?;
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
    let sim = alice.sim.lock().await;
    assert!(sim.coin_state(started.coin_id()).is_some());
    Ok(())
}
