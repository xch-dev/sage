//! Recovering a vault, and stopping a recovery that somebody else started.

use std::fs;

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    driver::{Vault, VaultVersion},
    test::sign_transaction,
};
use sage_api::{
    AcknowledgeVaultRecovery, AddVaultKey, Amount, CancelVaultOperation, ChangeVaultKeys,
    ContinueVaultRecovery, CreateVault, DeleteWallet, FindVaults, FinishVaultRecovery, GetKeys,
    GetVault, GetVaultPayers, NewVaultKey, OutputPurpose, RaiseVaultOperationFee, Resync,
    StartVaultRecovery, StopVaultRecovery, VaultFinishOption, VaultInfo, VaultKeyRole,
    VaultOperationKind, VaultOperationState, VaultState, ViewCoinSpends,
};
use sage_database::{VaultConfig, VaultMember, VaultOperation, VaultSigners};
use sage_wallet::{VaultStatus, build_vault, spend_custody_side, spend_recovery_side};
use tokio::time::{sleep, timeout};

use super::{
    vault_creation::{self, add_payer},
    vault_keys::{
        bury, delete, disconnect, has_state, last_operation, new_custody_key, reconnect,
        update_peak, vault, wait_for, wait_for_change, wait_for_peak, wait_until_linked,
        wait_until_settled,
    },
    vault_transactions::{pay, setup},
    vaults::{
        WAIT, connected_app, create_vault, expect_error, import, mnemonic, secret_key, unix_time,
        vault_id, wait_until_confirmed,
    },
    *,
};

/// When the vault's current coin was created, as far as the wallet knows.
const CREATED: i64 = 1_000_000;

/// Starts a recovery with a new custody key, and with recovery words unless Sage has them.
fn start(words: Option<u8>) -> StartVaultRecovery {
    StartVaultRecovery {
        recovery_keys: words.map(|seed| vec![mnemonic(seed).to_string()]),
        custody_keys: vec![NewVaultKey::New],
        custody_threshold: 1,
        payer: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    }
}

fn finish() -> FinishVaultRecovery {
    FinishVaultRecovery {
        payer: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        accept_unknown_keys: false,
        when_ready: false,
        auto_submit: true,
    }
}

fn stop(new_words: Option<u8>) -> StopVaultRecovery {
    StopVaultRecovery {
        recovery_keys: new_words.map(|seed| vec![mnemonic(seed).to_string()]),
        recovery_threshold: None,
        save_recovery_keys: true,
        payer: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    }
}

fn has_kind(info: &VaultInfo, kind: VaultOperationKind) -> bool {
    info.operation
        .as_ref()
        .is_some_and(|operation| operation.kind == kind)
}

async fn wait_for_recovery(app: &TestApp) -> Result<VaultInfo> {
    wait_for(app, |info| {
        info.recovery.is_some() && has_state(info, VaultOperationState::Confirming)
    })
    .await
}

/// Waits until nothing is left to do. The recovery is either finished or stopped.
async fn wait_until_final(app: &TestApp) -> Result<VaultInfo> {
    bury(app).await?;
    wait_for(app, |info| info.operation.is_none()).await
}

/// Sets how long ago the recovery started, which wallets can't find out from the simulator.
async fn set_elapsed(app: &TestApp, elapsed: u64) -> Result<()> {
    let wallet = app.sage.read().await.wallet()?;
    let status = wallet.vault_status().await?;
    let height = status
        .history
        .current()
        .and_then(|current| current.created_height)
        .expect("on chain");
    let hash = Bytes32::default();
    let now = CREATED + i64::try_from(elapsed)?;
    wallet
        .db
        .insert_block(height, hash, Some(CREATED), false)
        .await?;
    wallet
        .db
        .insert_block(height + 1, hash, Some(now), false)
        .await?;
    Ok(())
}

/// Lets the recovery wait pass.
async fn pass_wait(app: &TestApp) -> Result<()> {
    wait_for_peak(app).await;
    let mut sim = app.sim.lock().await;
    sim.pass_time(WAIT);
    sim.create_block();
    drop(sim);
    update_peak(app).await;
    set_elapsed(app, WAIT).await
}

/// How many vaults the recovery words find.
async fn count_found(app: &TestApp, seed: u8) -> Result<usize> {
    Ok(app
        .find_vaults(FindVaults {
            query: mnemonic(seed).to_string(),
            time_limit: None,
        })
        .await?
        .vaults
        .len())
}

#[tokio::test]
async fn test_recover_a_vault() -> Result<()> {
    let (mut app, vault_fingerprint, coins) = setup().await?;
    let before = vault(&app).await?;
    let old_key = secret_key(1).public_key().get_fingerprint();

    expect_error(app.start_vault_recovery(start(None)).await, "takes 1 of")?;
    let added = app
        .add_vault_key(AddVaultKey {
            key: mnemonic(2).to_string(),
        })
        .await?;
    assert_eq!(added.role, VaultKeyRole::Recovery);

    // The vault can't pay for its own recovery.
    let with_fee = || StartVaultRecovery {
        fee: Amount::u64(100),
        ..start(None)
    };
    expect_error(
        app.start_vault_recovery(with_fee()).await,
        "can pay for a vault",
    )?;

    let payer = app.setup_bls(500).await?;
    app.login(Login {
        fingerprint: vault_fingerprint,
    })
    .await?;
    wait_until_confirmed(&app, 2000).await?;

    let keys = app.get_keys(GetKeys {}).await?.keys.len();
    let preview = app
        .start_vault_recovery(StartVaultRecovery {
            auto_submit: false,
            ..with_fee()
        })
        .await?;
    assert_eq!(preview.fee, Amount::u64(100));
    assert_eq!(preview.payer.expect("it pays").fingerprint, payer);
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys);
    expect_error(app.finish_vault_recovery(finish()).await, "being recovered")?;
    expect_error(app.stop_vault_recovery(stop(None)).await, "being recovered")?;

    app.start_vault_recovery(with_fee()).await?;
    let info = wait_for_recovery(&app).await?;
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys + 1);
    assert_eq!(info.state, VaultState::Recovering);
    assert_eq!(info.offer_mode, None);
    assert!(has_kind(&info, VaultOperationKind::StartRecovery));
    let recovery = info.recovery.expect("it started");
    let target = recovery.target.expect("known");
    let old_setup = before.setup.expect("known");
    assert!(recovery.is_sealed && recovery.is_expected && recovery.can_stop);
    assert_eq!(recovery.finish, VaultFinishOption::Available);
    assert_eq!(target.recovery.keys[0].key, old_setup.recovery.keys[0].key);
    assert_eq!(target.recovery_wait, WAIT);
    assert_ne!(target.custody, old_setup.custody);
    assert_eq!(info.setup.expect("known").custody, old_setup.custody);

    // The fee's coin leaves what the recovery words need to find the vault.
    wait_for(&app, |info| info.can_be_found == Some(true)).await?;
    assert_eq!(count_found(&app, 2).await?, 1);

    // The wallet that paid isn't open, but its change can pay for the next step once it's final.
    wait_until_final(&app).await?;
    let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
    assert_eq!(payers[0].balance, Amount::u64(400));

    // The old custody key could still stop it, but it can't send anything.
    assert!(pay(&app, coins[0], true).await.is_err());
    expect_error(app.start_vault_recovery(start(None)).await, "")?;

    set_elapsed(&app, 0).await?;
    expect_error(app.finish_vault_recovery(finish()).await, "wait is over")?;
    let when_ready = || FinishVaultRecovery {
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    };
    app.finish_vault_recovery(when_ready()).await?;
    let info = vault(&app).await?;
    assert!(has_kind(&info, VaultOperationKind::FinishRecovery));
    assert!(has_state(&info, VaultOperationState::Waiting));

    // It wasn't submitted yet, so nothing is left once it's cancelled.
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    assert!(vault(&app).await?.operation.is_none());

    app.finish_vault_recovery(when_ready()).await?;
    assert!(has_state(&vault(&app).await?, VaultOperationState::Waiting));
    pass_wait(&app).await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    assert!(info.recovery.is_none() && info.stopped_recovery.is_none());
    assert_eq!(info.setup, Some(target));

    wait_until_final(&app).await?;
    let info = wait_for(&app, |info| !info.former_keys.is_empty()).await?;
    assert_eq!(info.former_keys, [old_key]);
    app.delete_key(delete(old_key)).await?;
    pay(&app, coins[0], true).await?;
    wait_until_confirmed(&app, 1000).await?;

    app.login(Login { fingerprint: payer }).await?;
    wait_until_confirmed(&app, 300).await
}

/// Words that are only typed in are never saved, so they may be needed again.
#[tokio::test]
async fn test_recover_with_typed_words() -> Result<()> {
    let (app, _, coins) = setup().await?;
    let recovery_key = secret_key(2).public_key().get_fingerprint();

    let not_recovery_key = "aren't this vault's recovery key";
    expect_error(
        app.start_vault_recovery(start(Some(3))).await,
        not_recovery_key,
    )?;
    expect_error(
        app.start_vault_recovery(start(Some(1))).await,
        "You don't need to recover",
    )?;

    let again = |seed| ContinueVaultRecovery {
        recovery_keys: vec![mnemonic(seed).to_string()],
    };
    assert!(app.continue_vault_recovery(again(2)).await.is_err());

    // Something that was signed before can still be confirmed first.
    let signed = pay(&app, coins[0], false).await?;
    let mut sage = app.sage.write().await;
    // Nothing can be submitted while this is held.
    let mut sim = app.sim.lock().await;
    sage.start_vault_recovery(start(Some(2))).await?;
    assert!(has_state(
        &sage.get_vault(GetVault {}).await?.vault,
        VaultOperationState::Pending
    ));

    // The same as restarting Sage.
    sage.entered_recovery_keys
        .lock()
        .expect("lock poisoned")
        .clear();
    drop(sage);
    sim.new_transaction(sage::rust_bundle(signed)?)?;
    drop(sim);
    update_peak(&app).await;
    app.sage.write().await.switch_wallet().await?;

    wait_for(&app, |info| has_state(info, VaultOperationState::NeedsKey)).await?;
    expect_error(
        app.continue_vault_recovery(again(3)).await,
        not_recovery_key,
    )?;
    app.continue_vault_recovery(again(2)).await?;
    wait_for_recovery(&app).await?;

    let keys = app.get_keys(GetKeys {}).await?.keys;
    assert!(keys.iter().all(|key| key.fingerprint != recovery_key));

    // They aren't needed anymore, so they're forgotten.
    wait_until_forgotten(&app).await?;

    // What they need to find the vault was signed before that. Without a fee, it's only left once
    // the recovery is finished.
    assert_eq!(vault(&app).await?.can_be_found, Some(false));
    pass_wait(&app).await?;
    app.finish_vault_recovery(finish()).await?;
    wait_for_change(&app).await?;
    wait_for(&app, |info| info.can_be_found == Some(true)).await?;
    assert_eq!(count_found(&app, 2).await?, 1);
    Ok(())
}

/// They're only for the vault that was open when they were entered.
#[tokio::test]
async fn test_forget_typed_words_in_another_wallet() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[1000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    disconnect(&app).await;
    app.start_vault_recovery(start(Some(2))).await?;

    let count = async || {
        let sage = app.sage.read().await;
        sage.entered_recovery_keys
            .lock()
            .expect("lock poisoned")
            .len()
    };
    assert_eq!(count().await, 1);
    app.login(Login { fingerprint: payer }).await?;
    assert_eq!(count().await, 0);
    Ok(())
}

/// The wallet that pays can use its coins for something else until the wait is over.
#[tokio::test]
async fn test_payment_is_spent_during_the_wait() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, coins) = add_payer(&mut app, &[1000, 1000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;
    set_elapsed(&app, 0).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    })
    .await?;

    let operation = last_operation(&app).await?;
    let coin_ids: Vec<_> = operation
        .spend_bundle
        .coin_spends
        .iter()
        .map(|spend| spend.coin.coin_id())
        .collect();
    let [paid] = coins
        .iter()
        .filter(|coin| coin_ids.contains(&coin.coin_id()))
        .collect::<Vec<_>>()[..]
    else {
        panic!("one coin is enough");
    };
    vault_creation::spend_elsewhere(&mut *app.sim.lock().await, *paid)?;

    pass_wait(&app).await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    Ok(())
}

/// What a wallet pays for a change can't be spent once somebody starts a recovery, so stopping it
/// can use the same coins.
#[tokio::test]
async fn test_stop_with_coins_held_for_a_change() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[1000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    let mut sage = app.sage.write().await;
    let db = sage.wallet()?.db.clone();
    let peers = sage.peer_state.clone();
    let change = sage.change_vault_keys(ChangeVaultKeys {
        payer: Some(payer),
        fee: Amount::u64(100),
        ..new_custody_key()
    });
    // The payment has to be looked up first, but after that, nothing can be submitted.
    let disconnect = async {
        loop {
            let mut peers = peers.lock().await;
            if !db.vault_operations().await?.is_empty() {
                peers.remove_peer(app.sim.socket_addr().ip());
                return Ok::<_, anyhow::Error>(());
            }
            drop(peers);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let (change, disconnected) = tokio::join!(change, disconnect);
    change?;
    disconnected?;
    drop(sage);
    let target = VaultConfig::new(secret_key(7).public_key(), secret_key(2).public_key(), WAIT);
    start_elsewhere(&app, target).await?;
    reconnect(&app).await?;
    wait_for(&app, |info| info.recovery.is_some()).await?;

    app.stop_vault_recovery(StopVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(200),
        ..stop(Some(5))
    })
    .await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    Ok(())
}

async fn wait_until_forgotten(app: &TestApp) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        loop {
            let sage = app.sage.read().await;
            let is_empty = sage
                .entered_recovery_keys
                .lock()
                .expect("lock poisoned")
                .is_empty();
            drop(sage);

            if is_empty {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

/// Stopping a recovery keeps the custody key, and can replace the recovery key at the same time.
#[tokio::test]
async fn test_stop_a_recovery() -> Result<()> {
    let (app, _, _) = setup().await?;
    let before = vault(&app).await?.setup.expect("known");

    app.start_vault_recovery(start(Some(2))).await?;
    let info = wait_for_recovery(&app).await?;
    assert!(info.recovery.expect("it started").is_expected);

    // It can be stopped even though Sage is about to finish it.
    set_elapsed(&app, 0).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        when_ready: true,
        ..finish()
    })
    .await?;
    app.stop_vault_recovery(StopVaultRecovery {
        fee: Amount::u64(100),
        ..stop(None)
    })
    .await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.setup.as_ref(), Some(&before));
    assert!(info.recovery.is_none() && info.stopped_recovery.is_none());
    let info = wait_until_final(&app).await?;
    assert!(info.stopped_recovery.is_none());
    wait_until_confirmed(&app, 1900).await?;

    // The recovery key can start it again, unless it's replaced.
    app.start_vault_recovery(start(Some(2))).await?;
    let target = wait_for_recovery(&app)
        .await?
        .recovery
        .and_then(|recovery| recovery.target)
        .expect("known");
    expect_error(
        app.stop_vault_recovery(stop(Some(1))).await,
        "can't be both",
    )?;
    wait_until_final(&app).await?;

    // Without the new key, finishing it would lock Sage out of the vault.
    let new_key = target.custody.keys[0].fingerprint.expect("Sage made it");
    app.delete_key(delete(new_key)).await?;
    let recovery = vault(&app).await?.recovery.expect("it's running");
    assert_eq!(recovery.finish, VaultFinishOption::StopInstead);
    expect_error(
        app.finish_vault_recovery(FinishVaultRecovery {
            accept_unknown_keys: true,
            ..finish()
        })
        .await,
        "can be stopped instead",
    )?;

    app.stop_vault_recovery(stop(Some(5))).await?;
    let setup = wait_for_change(&app).await?.setup.expect("known");
    assert_eq!(setup.custody, before.custody);
    assert_ne!(setup.recovery, before.recovery);
    assert!(setup.recovery.can_sign);
    expect_error(
        app.start_vault_recovery(start(Some(2))).await,
        "aren't this vault's recovery key",
    )?;
    assert_eq!(count_found(&app, 5).await?, 1);

    Ok(())
}

/// The device that started the recovery is gone, along with the new custody key.
#[tokio::test]
async fn test_recover_again_after_losing_the_device() -> Result<()> {
    let (app, fingerprint, coins) = setup().await?;
    let vault_id = vault(&app).await?.vault_id;

    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;
    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: true,
    })
    .await?;
    assert!(app.get_keys(GetKeys {}).await?.keys.is_empty());

    app.import_vault(import(vault_id, Some(mnemonic(2))))
        .await?;
    let info = wait_for(&app, |info| info.recovery.is_some()).await?;
    let recovery = info.recovery.expect("it's running");
    assert!(!recovery.is_expected && !recovery.can_stop && recovery.is_sealed);
    assert_eq!(recovery.finish, VaultFinishOption::RecoverAgain);
    expect_error(app.stop_vault_recovery(stop(None)).await, "")?;

    app.acknowledge_vault_recovery(AcknowledgeVaultRecovery {})
        .await?;
    let info = vault(&app).await?;
    assert!(info.recovery.expect("it's running").is_expected);

    pass_wait(&app).await?;
    expect_error(
        app.finish_vault_recovery(finish()).await,
        "has to be confirmed",
    )?;

    // Nobody has to sign it, so it never expires. There's nothing to wait for once it's cancelled.
    let accepted = || FinishVaultRecovery {
        accept_unknown_keys: true,
        ..finish()
    };
    disconnect(&app).await;
    app.finish_vault_recovery(accepted()).await?;
    assert!(last_operation(&app).await?.expiration_timestamp.is_none());
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    assert!(vault(&app).await?.operation.is_none());
    reconnect(&app).await?;
    app.finish_vault_recovery(accepted()).await?;
    let info = wait_for(&app, |info| {
        info.recovery.is_none() && has_state(info, VaultOperationState::Confirming)
    })
    .await?;
    assert!(!info.setup.expect("known").custody.can_sign);

    // The recovery key still works, so it doesn't matter who has the custody key.
    app.start_vault_recovery(start(None)).await?;
    let info = wait_for_recovery(&app).await?;
    let recovery = info.recovery.expect("it started");
    assert_eq!(recovery.finish, VaultFinishOption::Available);
    pass_wait(&app).await?;
    app.finish_vault_recovery(finish()).await?;
    let info = wait_for_change(&app).await?;
    assert!(info.setup.expect("known").custody.can_sign);

    wait_for(&app, |info| info.can_be_found == Some(true)).await?;
    pay(&app, coins[0], true).await?;
    wait_until_confirmed(&app, 1000).await
}

/// Somebody else created the vault without leaving what the recovery words need to find it.
#[tokio::test]
async fn test_missing_markers_are_added_later() -> Result<()> {
    let (app, _, coins) = setup().await?;
    wait_for(&app, |info| info.can_be_found == Some(false)).await?;
    assert_eq!(count_found(&app, 2).await?, 0);

    app.add_vault_key(AddVaultKey {
        key: mnemonic(2).to_string(),
    })
    .await?;
    let recovery_key = secret_key(2).public_key().get_fingerprint();

    timeout(Duration::from_secs(10), async {
        let wallet = app.sage.read().await.wallet()?;
        while wallet
            .db
            .vault_marker(secret_key(2).public_key())
            .await?
            .is_none_or(|marker| marker.signature.is_none())
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    // It's signed already, so it doesn't matter if the key is gone by the next transaction.
    app.delete_key(delete(recovery_key)).await?;
    let signed = pay(&app, coins[0], true).await?;

    // It isn't something that's sent to anyone.
    let purposes = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: signed.coin_spends,
            for_signing: false,
        })
        .await?
        .summary
        .inputs
        .into_iter()
        .flat_map(|input| input.outputs)
        .map(|output| output.purpose)
        .collect::<Vec<_>>();
    assert_eq!(purposes, [None, Some(OutputPurpose::VaultMarker)]);

    wait_until_confirmed(&app, 1000).await?;
    wait_for(&app, |info| info.can_be_found == Some(true)).await?;
    assert_eq!(count_found(&app, 2).await?, 1);

    Ok(())
}

#[tokio::test]
async fn test_cancel_a_recovery() -> Result<()> {
    let (app, _, coins) = setup().await?;
    let signed = pay(&app, coins[0], false).await?;

    let mut sage = app.sage.write().await;
    // Nothing can be submitted while this is held.
    let mut sim = app.sim.lock().await;
    sage.start_vault_recovery(start(Some(2))).await?;

    // The vault can't pay for this, and no wallet does.
    let raised = sage
        .raise_vault_operation_fee(RaiseVaultOperationFee {
            fee: Amount::u64(200),
            fee_per_cost: None,
            auto_submit: true,
        })
        .await;
    assert!(raised.is_err_and(|error| error.to_string().contains("can pay for a vault")));

    sage.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    let info = sage.get_vault(GetVault {}).await?.vault;
    assert!(has_state(&info, VaultOperationState::Cancelling));
    drop(sage);

    // It can't happen anymore once the vault is used for something else.
    sim.new_transaction(sage::rust_bundle(signed)?)?;
    drop(sim);
    bury(&app).await?;
    app.sage.write().await.switch_wallet().await?;
    let info = wait_for(&app, |info| info.operation.is_none()).await?;
    assert!(info.recovery.is_none());
    wait_until_forgotten(&app).await
}

/// Spends the vault the way that another device could, without this Sage knowing about it.
async fn spend_elsewhere(
    app: &TestApp,
    seed: u8,
    build: impl FnOnce(&mut SpendContext, &Vault, &VaultStatus) -> Result<()>,
) -> Result<()> {
    let wallet = app.sage.read().await.wallet()?;
    let status = wallet.vault_status().await?;
    let vault = status.vault(wallet.launcher_id()?)?;
    let mut ctx = SpendContext::new();
    build(&mut ctx, &vault, &status)?;
    let coin_spends = ctx.take();
    let signature = sign_transaction(&coin_spends, &[secret_key(seed)])?;
    app.sim
        .lock()
        .await
        .new_transaction(SpendBundle::new(coin_spends, signature))?;
    Ok(())
}

/// A custody key that comes from a wallet's key.
fn derived_key(seed: u8, index: u32) -> PublicKey {
    [12381, 8444, 12, index]
        .into_iter()
        .fold(secret_key(seed), |key, index| key.derive_hardened(index))
        .public_key()
}

async fn start_elsewhere(app: &TestApp, target: VaultConfig) -> Result<()> {
    spend_elsewhere(app, 2, |ctx, vault, status| {
        let config = status.config.as_ref().expect("known");
        let keys = [secret_key(2).public_key()];
        let (spend, _) = spend_recovery_side(ctx, config, target, 1, Conditions::new(), &keys)?;
        vault.spend(ctx, &spend)?;
        Ok(())
    })
    .await
}

async fn replace_elsewhere(app: &TestApp, target: &VaultConfig) -> Result<()> {
    spend_elsewhere(app, 1, |ctx, vault, status| {
        let built = build_vault(ctx, target)?;
        let delegated = ctx.delegated_spend(Conditions::new().create_coin(
            built.hashes.inner_puzzle_hash.into(),
            1,
            Memos::Some(built.memos),
        ))?;
        let layout = status.layout.as_ref().expect("known");
        let spend = spend_custody_side(ctx, layout, delegated, &[secret_key(1).public_key()])?;
        vault.spend(ctx, &spend)?;
        Ok(())
    })
    .await
}

async fn refresh(app: &TestApp) -> Result<()> {
    update_peak(app).await;
    app.sage.write().await.switch_wallet().await?;
    Ok(())
}

/// Whoever has the recovery words can put their own key next to the user's, so that finishing it
/// looks harmless.
#[tokio::test]
async fn test_finish_with_somebody_elses_key() -> Result<()> {
    let (app, _, _) = setup().await?;
    let target = VaultConfig {
        custody: VaultSigners::new(
            vec![
                VaultMember::custody(secret_key(1).public_key()),
                VaultMember::custody(secret_key(66).public_key()),
            ],
            1,
        ),
        recovery: VaultSigners::single(VaultMember::recovery(secret_key(66).public_key())),
        wait: 1,
        version: VaultVersion::ForceSingletonRecreation,
    };
    start_elsewhere(&app, target).await?;
    refresh(&app).await?;

    let info = wait_for(&app, |info| info.recovery.is_some()).await?;
    let recovery = info.recovery.expect("it's running");
    assert!(recovery.can_stop && !recovery.is_expected);
    assert_eq!(recovery.finish, VaultFinishOption::StopInstead);
    pass_wait(&app).await?;
    let anyway = |when_ready| FinishVaultRecovery {
        accept_unknown_keys: true,
        when_ready,
        ..finish()
    };
    for when_ready in [false, true] {
        expect_error(
            app.finish_vault_recovery(anyway(when_ready)).await,
            "can be stopped instead",
        )?;
    }

    app.stop_vault_recovery(stop(Some(5))).await?;
    let setup = wait_for_change(&app).await?.setup.expect("known");
    assert_eq!((setup.custody.keys.len(), setup.recovery_wait), (1, WAIT));
    Ok(())
}

/// Whoever has the custody key can stop the user's recovery. The user finds out even if Sage never
/// saw it running.
#[tokio::test]
async fn test_recovery_stopped_elsewhere() -> Result<()> {
    let (app, fingerprint, _) = setup().await?;
    app.start_vault_recovery(start(Some(2))).await?;
    let info = wait_for_recovery(&app).await?;
    assert!(info.stopped_recovery.is_none());
    let wallet = app.sage.read().await.wallet()?;
    let coin_id = |status: VaultStatus| status.history.current().map(|vault| vault.coin.coin_id());
    let recovery = coin_id(wallet.vault_status().await?).expect("on chain");

    let config = wallet.vault_status().await?.config.expect("known");
    replace_elsewhere(&app, &config).await?;
    refresh(&app).await?;
    let info = wait_for(&app, |info| info.state == VaultState::Active).await?;
    assert_eq!(info.stopped_recovery, Some(hex::encode(recovery)));

    // It doesn't matter what happens to the vault after that.
    wait_until_final(&app).await?;
    app.change_vault_keys(new_custody_key()).await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.stopped_recovery, Some(hex::encode(recovery)));

    // If it's imported again, nothing says that the recovery was the user's.
    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: false,
    })
    .await?;
    app.import_vault(import(info.vault_id, None)).await?;
    let info = wait_for(&app, |info| info.setup.is_some()).await?;
    assert!(info.stopped_recovery.is_none());
    Ok(())
}

/// A payment that's for later can be used until then, such as to create another vault.
#[tokio::test]
async fn test_payment_is_held_for_another_vault() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[1000, 1000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_until_final(&app).await?;
    set_elapsed(&app, 0).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    })
    .await?;
    let coin_ids = |operation: VaultOperation| -> Vec<Bytes32> {
        let coin_spends = operation.spend_bundle.coin_spends;
        coin_spends
            .iter()
            .map(|spend| spend.coin.coin_id())
            .collect()
    };
    let planned = coin_ids(last_operation(&app).await?);

    // The other vault is saved, but there's nobody left to submit it to.
    let wallets = app.sage.read().await.path.join("wallets");
    let count = fs::read_dir(&wallets)?.count();
    let peers = app.sage.read().await.peer_state.clone();
    let mut sage = app.sage.write().await;
    let create = sage.create_vault(CreateVault {
        name: "Other".to_string(),
        custody_keys: vec![NewVaultKey::New],
        custody_threshold: 1,
        recovery_keys: vec![mnemonic(9).to_string()],
        recovery_threshold: 1,
        save_recovery_keys: true,
        recovery_wait: WAIT,
        payer: Some(payer),
        fee: Amount::u64(100),
        fee_per_cost: None,
        auto_submit: true,
        emoji: None,
    });
    let cut = async {
        loop {
            let mut peers = peers.lock().await;
            if fs::read_dir(&wallets)?.count() > count {
                peers.remove_peer(app.sim.socket_addr().ip());
                return Ok::<_, anyhow::Error>(());
            }
            drop(peers);
            sleep(Duration::from_millis(1)).await;
        }
    };
    let (created, cut) = timeout(
        Duration::from_secs(30),
        Box::pin(async { tokio::join!(create, cut) }),
    )
    .await?;
    let other = created?.fingerprint.expect("submitted");
    cut?;
    drop(sage);
    let held = coin_ids(last_operation(&app).await?);
    assert!(held.iter().any(|coin_id| planned.contains(coin_id)));

    // Finishing is paid with something else, so both work out.
    app.login(Login { fingerprint }).await?;
    reconnect(&app).await?;
    pass_wait(&app).await?;
    wait_for_change(&app).await?;
    let spent = coin_ids(last_operation(&app).await?);
    assert!(held.iter().all(|coin_id| !spent.contains(coin_id)));

    app.login(Login { fingerprint: other }).await?;
    wait_for(&app, |info| info.state == VaultState::Active).await?;
    Ok(())
}

/// Without the custody key, all that Sage can do is to finish what somebody else started, and then
/// recover the vault again.
#[tokio::test]
async fn test_finishing_is_reconsidered() -> Result<()> {
    let (app, _) = finish_for_somebody_else().await?;

    app.add_vault_key(AddVaultKey {
        key: mnemonic(1).to_string(),
    })
    .await?;
    expect_stopping(&vault(&app).await?);
    Ok(())
}

/// The custody key can also be added while another wallet is open.
#[tokio::test]
async fn test_finishing_is_reconsidered_later() -> Result<()> {
    let (app, fingerprint) = finish_for_somebody_else().await?;

    app.import_wallet(ImportWallet {
        name: "Main".to_string(),
        key: mnemonic(1).to_string(),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets: true,
        login: true,
        emoji: None,
    })
    .await?;
    let key = secret_key(1).public_key().get_fingerprint();
    wait_until_linked(&app, key, &[fingerprint, key]).await?;

    app.login(Login { fingerprint }).await?;
    expect_stopping(&vault(&app).await?);
    Ok(())
}

/// The recovery can be stopped now, so Sage doesn't finish it anymore.
fn expect_stopping(info: &VaultInfo) {
    assert!(info.operation.is_none());
    let recovery = info.recovery.as_ref().expect("it's still running");
    assert!(recovery.can_stop);
    assert_eq!(recovery.finish, VaultFinishOption::StopInstead);
}

/// Schedules the end of a recovery to a key that Sage doesn't have.
async fn finish_for_somebody_else() -> Result<(TestApp, u32)> {
    let (app, fingerprint, _) = setup().await?;
    let vault_id = vault(&app).await?.vault_id;
    let target = VaultConfig::new(
        secret_key(66).public_key(),
        secret_key(2).public_key(),
        WAIT,
    );
    start_elsewhere(&app, target).await?;
    refresh(&app).await?;
    wait_for(&app, |info| info.recovery.is_some()).await?;
    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: true,
    })
    .await?;

    let fingerprint = app
        .import_vault(import(vault_id, Some(mnemonic(2))))
        .await?
        .fingerprint;
    wait_for(&app, |info| info.recovery.is_some()).await?;
    set_elapsed(&app, 0).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        accept_unknown_keys: true,
        when_ready: true,
        ..finish()
    })
    .await?;
    assert!(has_kind(
        &vault(&app).await?,
        VaultOperationKind::FinishRecovery
    ));
    Ok((app, fingerprint))
}

/// A key isn't needed anymore if another device replaced it, but only once that's final.
#[tokio::test]
async fn test_key_replaced_elsewhere() -> Result<()> {
    let (app, _, _) = setup().await?;
    let old_key = secret_key(1).public_key().get_fingerprint();
    let target = VaultConfig::new(secret_key(3).public_key(), secret_key(2).public_key(), WAIT);
    replace_elsewhere(&app, &target).await?;
    refresh(&app).await?;
    let info = wait_for(&app, |info| {
        info.setup
            .as_ref()
            .is_some_and(|setup| !setup.custody.can_sign)
    })
    .await?;
    assert!(info.operation.is_none() && info.former_keys.is_empty());

    bury(&app).await?;
    let info = wait_for(&app, |info| !info.former_keys.is_empty()).await?;
    assert_eq!(info.former_keys, [old_key]);
    Ok(())
}

/// Another device can also change to a key that's derived from the old one, which Sage has then.
#[tokio::test]
async fn test_key_derived_elsewhere() -> Result<()> {
    let (app, _, _) = setup().await?;
    let target = VaultConfig::new(derived_key(1, 0), secret_key(2).public_key(), WAIT);
    replace_elsewhere(&app, &target).await?;
    refresh(&app).await?;
    let new_key = hex::encode(target.custody.bls_keys().next().expect("one").to_bytes());
    let info = wait_for(&app, |info| {
        info.setup
            .as_ref()
            .is_some_and(|setup| setup.custody.keys[0].key == new_key && setup.custody.can_sign)
    })
    .await?;
    assert_eq!(
        info.setup.expect("known").custody.keys[0].fingerprint,
        Some(secret_key(1).public_key().get_fingerprint())
    );

    bury(&app).await?;
    let wallet = app.sage.read().await.wallet()?;
    wait_until_settled(&wallet).await?;
    assert!(vault(&app).await?.former_keys.is_empty());
    Ok(())
}

/// Another device replaced the recovery key while a change was pending here, which the change would
/// bring back.
#[tokio::test]
async fn test_outdated_change_is_not_signed_again() -> Result<()> {
    let (app, _, _) = setup().await?;
    disconnect(&app).await;
    app.change_vault_keys(ChangeVaultKeys {
        custody_keys: Some(vec![NewVaultKey::New]),
        custody_threshold: None,
        recovery_keys: None,
        recovery_threshold: None,
        save_recovery_keys: true,
        recovery_wait: None,
        payer: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;

    let target = VaultConfig::new(secret_key(1).public_key(), secret_key(5).public_key(), WAIT);
    replace_elsewhere(&app, &target).await?;
    reconnect(&app).await?;
    let is_replaced = |info: &VaultInfo| {
        let key = hex::encode(secret_key(5).public_key().to_bytes());
        info.setup
            .as_ref()
            .is_some_and(|setup| setup.recovery.keys[0].key == key)
    };
    wait_for(&app, is_replaced).await?;

    expect_error(
        app.raise_vault_operation_fee(RaiseVaultOperationFee {
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: true,
        })
        .await,
        "has been changed since then",
    )?;
    bury(&app).await?;
    let info = wait_for(&app, |info| has_state(info, VaultOperationState::Failed)).await?;
    assert!(is_replaced(&info));
    Ok(())
}

/// A start that lost against another device's must not happen once that one is stopped, since its key
/// could be gone by then.
#[tokio::test]
async fn test_failed_start_never_comes_back() -> Result<()> {
    let (app, _, _) = setup().await?;
    disconnect(&app).await;
    app.start_vault_recovery(start(Some(2))).await?;
    let ours = last_operation(&app).await?;

    let before = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let target = VaultConfig::new(secret_key(7).public_key(), secret_key(2).public_key(), WAIT);
    start_elsewhere(&app, target).await?;
    reconnect(&app).await?;
    bury(&app).await?;
    wait_for(&app, |info| has_state(info, VaultOperationState::Failed)).await?;
    wait_for(&app, |info| info.recovery.is_some()).await?;

    replace_elsewhere(&app, &before).await?;
    refresh(&app).await?;
    wait_for(&app, |info| info.recovery.is_none()).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let info = vault(&app).await?;
    assert!(info.recovery.is_none() && has_state(&info, VaultOperationState::Failed));
    assert_eq!(
        last_operation(&app).await?.inner_puzzle_hash,
        ours.inner_puzzle_hash
    );
    Ok(())
}

/// The key that a recovery leads to can come from the same words as the one that it replaces.
#[tokio::test]
async fn test_add_words_of_several_keys() -> Result<()> {
    let app = connected_app().await?;
    let config = VaultConfig::new(derived_key(1, 0), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;
    app.import_vault(import(vault_id(launcher_id), Some(mnemonic(2))))
        .await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    let target = VaultConfig::new(derived_key(1, 1), secret_key(2).public_key(), WAIT);
    start_elsewhere(&app, target).await?;
    refresh(&app).await?;
    wait_for(&app, |info| info.recovery.is_some()).await?;

    let added = app
        .add_vault_key(AddVaultKey {
            key: mnemonic(1).to_string(),
        })
        .await?;
    assert_eq!(added.role, VaultKeyRole::Custody);
    let recovery = vault(&app).await?.recovery.expect("it's running");
    assert!(recovery.can_stop);
    assert!(recovery.target.expect("known").custody.can_sign);
    Ok(())
}

/// Schedules the end of the user's recovery, which another wallet pays for.
async fn schedule_paid_finish(
    app: &mut TestApp,
    fingerprint: u32,
    amounts: &[u64],
) -> Result<(u32, Vec<Coin>)> {
    let (payer, coins) = add_payer(app, amounts).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(app, |info| info.setup.is_some()).await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(app).await?;
    wait_until_final(app).await?;
    set_elapsed(app, 0).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    })
    .await?;
    Ok((payer, coins))
}

/// What was signed can still be confirmed if the paying wallet is gone.
#[tokio::test]
async fn test_finish_after_deleting_the_payer() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = schedule_paid_finish(&mut app, fingerprint, &[1000]).await?;
    app.delete_wallet(DeleteWallet {
        fingerprint: payer,
        delete_keys: true,
    })
    .await?;

    pass_wait(&app).await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    Ok(())
}

/// Until a scheduled finish is submitted, the coins that pay for it can be used for something else. That
/// doesn't change if it pays more.
#[tokio::test]
async fn test_raise_the_fee_of_a_scheduled_finish() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    schedule_paid_finish(&mut app, fingerprint, &[20_000_000]).await?;
    app.raise_vault_operation_fee(RaiseVaultOperationFee {
        fee: Amount::u64(10_000_100),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;

    let operation = vault(&app).await?.operation.expect("it's scheduled");
    assert_eq!(operation.fee, Amount::u64(10_000_100));
    let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
    assert_eq!(payers[0].balance, Amount::u64(20_000_000));
    Ok(())
}

/// The wallet that paid for the start only has its change to pay for the end with. That's known as soon
/// as the start is in a block, so it doesn't look like nothing can pay.
#[tokio::test]
async fn test_schedule_a_finish_with_the_change() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[1_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    app.start_vault_recovery(StartVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        ..start(Some(2))
    })
    .await?;
    wait_for_recovery(&app).await?;
    set_elapsed(&app, 0).await?;

    let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
    assert_eq!(payers[0].balance, Amount::u64(999_900));
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    })
    .await?;

    pass_wait(&app).await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    wait_until_final(&app).await?;
    let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
    assert_eq!(payers[0].balance, Amount::u64(999_800));
    Ok(())
}

/// The user can see why a scheduled finish can't be paid for.
#[tokio::test]
async fn test_error_of_a_finish_that_cannot_be_paid() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (_, coins) = schedule_paid_finish(&mut app, fingerprint, &[1000]).await?;
    vault_creation::spend_elsewhere(&mut *app.sim.lock().await, coins[0])?;

    pass_wait(&app).await?;
    let has_error = |info: &VaultInfo| {
        info.operation
            .as_ref()
            .is_some_and(|operation| operation.error.is_some())
    };
    wait_for(&app, has_error).await?;

    for _ in 0..100 {
        assert!(has_error(&vault(&app).await?), "the error is gone again");
        sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// Finishing isn't submitted before Sage has checked whether it can stop the recovery instead.
#[tokio::test]
async fn test_free_finish_waits_for_the_key_search() -> Result<()> {
    let (app, fingerprint) = finish_for_somebody_else().await?;
    let wallet = app.sage.read().await.wallet()?;
    let status = wallet.vault_status().await?;
    let current = status.history.current().expect("on chain");
    let created = current.created_height.expect("on chain");

    // Outside of tests, it takes 3 seconds until Sage looks for keys again. Holding this has the
    // same effect.
    let mut sage = app.sage.write().await;
    sage.import_wallet(ImportWallet {
        name: "Main".to_string(),
        key: mnemonic(1).to_string(),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets: true,
        login: true,
        emoji: None,
    })
    .await?;

    let (height, hash) = {
        let mut sim = app.sim.lock().await;
        sim.pass_time(WAIT);
        sim.create_block();
        (sim.height(), sim.header_hash())
    };
    sage.peer_state
        .lock()
        .await
        .update_peak(app.sim.socket_addr().ip(), height, hash);
    let now = CREATED + i64::try_from(WAIT)?;
    wallet
        .db
        .insert_block(created + 1, Bytes32::default(), Some(now), false)
        .await?;

    sage.login(Login { fingerprint }).await?;
    sleep(Duration::from_secs(2)).await;
    drop(sage);

    wait_until_linked(
        &app,
        secret_key(1).public_key().get_fingerprint(),
        &[fingerprint, secret_key(1).public_key().get_fingerprint()],
    )
    .await?;
    sleep(Duration::from_secs(1)).await;
    expect_stopping(&vault(&app).await?);
    Ok(())
}

/// The vault is used once more while Sage is about to stop the recovery, so that has to be signed again
/// for another coin. It's still Sage that stops it.
#[tokio::test]
async fn test_stop_is_signed_again() -> Result<()> {
    let (app, _, _) = setup().await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;

    disconnect(&app).await;
    app.stop_vault_recovery(stop(None)).await?;
    let signed_first = last_operation(&app).await?.spend_bundle;

    // Another app with the custody key moves the vault's coin, but the recovery goes on.
    spend_elsewhere(&app, 1, |ctx, vault, status| {
        let inner_puzzle_hash = status
            .history
            .current()
            .and_then(|current| current.inner_puzzle_hash)
            .expect("known");
        let delegated =
            ctx.delegated_spend(Conditions::new().create_coin(inner_puzzle_hash, 1, Memos::None))?;
        let layout = status.layout.as_ref().expect("known");
        let spend = spend_custody_side(ctx, layout, delegated, &[secret_key(1).public_key()])?;
        vault.spend(ctx, &spend)?;
        Ok(())
    })
    .await?;
    reconnect(&app).await?;

    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    assert_ne!(last_operation(&app).await?.spend_bundle, signed_first);
    assert_eq!(info.stopped_recovery, None);
    Ok(())
}

/// Sage was about to stop it, but somebody else did first, and to other keys.
#[tokio::test]
async fn test_stopped_elsewhere_before_sage_could() -> Result<()> {
    let (app, _, _) = setup().await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;

    disconnect(&app).await;
    app.stop_vault_recovery(stop(None)).await?;
    let target = VaultConfig::new(
        secret_key(66).public_key(),
        secret_key(67).public_key(),
        WAIT,
    );
    replace_elsewhere(&app, &target).await?;
    reconnect(&app).await?;

    let info = wait_for(&app, |info| info.state == VaultState::Active).await?;
    assert!(info.stopped_recovery.is_some());
    Ok(())
}

/// By the time that a real wait is over, what was signed at its start has expired, so it has to be
/// signed again. If the paying wallet is gone, that's without a fee.
#[tokio::test]
async fn test_expired_finish_after_deleting_the_payer() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[1000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;
    set_elapsed(&app, 0).await?;

    // It's an hour by default, and the wait is at least that long.
    let wallet = app.sage.read().await.wallet()?;
    wallet.set_transaction_expiration(2);
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    })
    .await?;
    wallet.set_transaction_expiration(3600);
    app.delete_wallet(DeleteWallet {
        fingerprint: payer,
        delete_keys: true,
    })
    .await?;
    sleep(Duration::from_secs(3)).await;

    pass_wait(&app).await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(info.state, VaultState::Active);
    let operation = last_operation(&app).await?;
    assert_eq!((operation.payer, operation.fee), (None, 0));
    Ok(())
}

/// The key can be linked while the vault is closed, and what the vault is doing may not be known yet
/// when it's opened.
#[tokio::test]
async fn test_finishing_is_reconsidered_after_a_resync() -> Result<()> {
    let (app, fingerprint) = finish_for_somebody_else().await?;
    app.import_wallet(ImportWallet {
        name: "Main".to_string(),
        key: mnemonic(1).to_string(),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets: true,
        login: true,
        emoji: None,
    })
    .await?;
    let key = secret_key(1).public_key().get_fingerprint();
    wait_until_linked(&app, key, &[fingerprint, key]).await?;

    app.sage
        .write()
        .await
        .resync(Resync {
            fingerprint,
            delete_coins: true,
            delete_assets: false,
            delete_files: false,
            delete_offers: false,
            delete_addresses: false,
            delete_blocks: false,
        })
        .await?;
    update_peak(&app).await;
    app.login(Login { fingerprint }).await?;
    let info = wait_for(&app, |info| info.recovery.is_some()).await?;
    let recovery = info.recovery.expect("it's running");
    assert!(recovery.can_stop);
    assert_eq!(recovery.finish, VaultFinishOption::StopInstead);

    pass_wait(&app).await?;
    sleep(Duration::from_secs(3)).await;
    let info = vault(&app).await?;
    assert_eq!(
        info.state,
        VaultState::Recovering,
        "somebody else's key is in charge now"
    );
    expect_stopping(&info);
    Ok(())
}

/// The user cancels stopping the recovery, and stops it in another way, but the first one is confirmed
/// after all. Nobody else has done anything.
#[tokio::test]
async fn test_cancelled_stop_is_confirmed() -> Result<()> {
    let (app, _, _) = setup().await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;

    disconnect(&app).await;
    app.stop_vault_recovery(stop(None)).await?;
    let first = last_operation(&app).await?.spend_bundle;
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    app.stop_vault_recovery(stop(Some(5))).await?;

    // Nodes had it before it was cancelled.
    app.sim.lock().await.new_transaction(first)?;
    reconnect(&app).await?;

    let info = wait_for(&app, |info| info.state == VaultState::Active).await?;
    assert_eq!(info.stopped_recovery, None);
    Ok(())
}

/// The user cancels stopping the recovery, and lets it go on. Then somebody else stops it.
#[tokio::test]
async fn test_stopped_elsewhere_after_a_cancelled_stop() -> Result<()> {
    let (app, _, _) = setup().await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;
    let wallet = app.sage.read().await.wallet()?;
    let config = wallet.vault_status().await?.config.expect("known");

    disconnect(&app).await;
    wallet.set_transaction_expiration(1);
    app.stop_vault_recovery(stop(None)).await?;
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    replace_elsewhere(&app, &config).await?;
    reconnect(&app).await?;

    wait_for(&app, |info| info.state == VaultState::Active).await?;
    let status = wallet.vault_status().await?;
    let height = status
        .history
        .current()
        .and_then(|current| current.created_height)
        .expect("on chain");
    let later = i64::try_from(unix_time()?)? + 3600;
    wallet
        .db
        .insert_block(height, Bytes32::default(), Some(later), false)
        .await?;
    wait_for(&app, |info| info.stopped_recovery.is_some()).await?;
    Ok(())
}

/// Nodes still have a finish that was cancelled, so stopping the recovery has to pay more than it, the
/// same as before it was cancelled.
#[tokio::test]
async fn test_stop_replaces_a_cancelled_finish() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[1000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    wait_until_confirmed(&app, 2000).await?;
    super::vault_keys::fund(&app, 30_000_000).await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;

    // The simulator still turns it down, so it stays pending.
    set_elapsed(&app, WAIT).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        ..finish()
    })
    .await?;
    let quote = || StopVaultRecovery {
        fee_per_cost: Some(0.000_001),
        auto_submit: false,
        ..stop(None)
    };
    let before = app.stop_vault_recovery(quote()).await?.fee;
    assert_eq!(before, Amount::u64(10_000_100));

    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    assert_eq!(app.stop_vault_recovery(quote()).await?.fee, before);
    Ok(())
}

/// Until block times are known again, the wait counts as over. But that a finish was checked by then
/// doesn't count once it turns out not to be.
#[tokio::test]
async fn test_finish_is_not_ready_without_block_times() -> Result<()> {
    let (app, fingerprint) = finish_for_somebody_else().await?;
    let wait_until_ready = async |app: &TestApp, is_ready: bool| -> Result<()> {
        timeout(Duration::from_secs(30), async {
            let wallet = app.sage.read().await.wallet()?;
            while wallet
                .db
                .vault_operations()
                .await?
                .pop()
                .expect("it's scheduled")
                .is_ready
                != is_ready
            {
                sleep(Duration::from_millis(50)).await;
            }
            Ok(())
        })
        .await?
    };
    wait_until_ready(&app, false).await?;

    app.sage
        .write()
        .await
        .resync(Resync {
            fingerprint,
            delete_coins: true,
            delete_assets: false,
            delete_files: false,
            delete_offers: false,
            delete_addresses: false,
            delete_blocks: true,
        })
        .await?;
    update_peak(&app).await;
    wait_for(&app, |info| info.recovery.is_some()).await?;
    wait_until_ready(&app, true).await?;
    set_elapsed(&app, 0).await?;
    wait_until_ready(&app, false).await
}

/// The paying wallet can be on another device as well, which could spend the same coin first.
#[tokio::test]
async fn test_a_stop_is_paid_with_another_coin() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let (payer, coins) = add_payer(&mut app, &[100_000_000, 100_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    wait_until_final(&app).await?;

    // It can't be submitted before the coin is spent.
    let mut sage = app.sage.write().await;
    let db = sage.wallet()?.db.clone();
    let peers = sage.peer_state.clone();
    let stopping = sage.stop_vault_recovery(StopVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        ..stop(None)
    });
    let disconnect = async {
        loop {
            let mut peers = peers.lock().await;
            if !db.vault_operations().await?.is_empty() {
                peers.remove_peer(app.sim.socket_addr().ip());
                return Ok::<_, anyhow::Error>(());
            }
            drop(peers);
            sleep(Duration::from_millis(1)).await;
        }
    };
    let (stopping, disconnected) = tokio::join!(stopping, disconnect);
    stopping?;
    disconnected?;
    drop(sage);

    let paid = |operation: &VaultOperation| {
        operation
            .spend_bundle
            .coin_spends
            .iter()
            .map(|spend| spend.coin)
            .find(|coin| coins.contains(coin))
            .expect("it's paid for")
    };
    let first = paid(&last_operation(&app).await?);
    vault_creation::spend_elsewhere(&mut *app.sim.lock().await, first)?;
    reconnect(&app).await?;

    wait_for(&app, |info| info.state == VaultState::Active).await?;
    assert_ne!(paid(&last_operation(&app).await?), first);

    Ok(())
}

async fn connect(app: &TestApp, fingerprint: u32) -> Result<sqlx::SqlitePool> {
    let path = app.sage.read().await.wallet_db_path(fingerprint)?;
    Ok(sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display())).await?)
}

/// Changes the vault's keys while something else that it signed is still being submitted, so that has
/// to wait. Another wallet pays for it.
async fn change_keys_later(app: &TestApp, coin: Coin, payer: u32) -> Result<()> {
    pay(app, coin, false).await?;
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let mut tx = connect(app, fingerprint).await?.begin().await?;
    sqlx::query("UPDATE vault_transactions SET is_submitted = TRUE")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "
        INSERT INTO mempool_items (hash, aggregated_signature, fee, submitted_timestamp)
        SELECT hash, zeroblob(96), zeroblob(8), unixepoch() + 1000 FROM vault_transactions
        ",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    app.change_vault_keys(ChangeVaultKeys {
        payer: Some(payer),
        fee: Amount::u64(100),
        ..new_custody_key()
    })
    .await?;
    assert!(has_state(&vault(app).await?, VaultOperationState::Waiting));

    Ok(())
}

async fn count_held(app: &TestApp, fingerprint: u32) -> Result<i64> {
    let pool = connect(app, fingerprint).await?;
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM held_coins")
        .fetch_one(&pool)
        .await?)
}

/// A higher fee can take more coins, which are held just like the first one.
#[tokio::test]
async fn test_raise_the_fee_of_a_change_that_waits() -> Result<()> {
    let (mut app, fingerprint, coins) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[6_000_000, 6_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    change_keys_later(&app, coins[0], payer).await?;
    assert_eq!(count_held(&app, payer).await?, 1);

    app.raise_vault_operation_fee(RaiseVaultOperationFee {
        fee: Amount::u64(10_000_100),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    assert_eq!(count_held(&app, payer).await?, 2);

    Ok(())
}

/// The vault only finds out that something it cancelled is over while it's open. The wallet that would
/// have paid for it doesn't have to wait for that.
#[tokio::test]
async fn test_cancelled_change_frees_its_payment() -> Result<()> {
    let (mut app, fingerprint, coins) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[6_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    change_keys_later(&app, coins[0], payer).await?;
    cancel(&app).await?;

    // It could still be confirmed.
    app.login(Login { fingerprint: payer }).await?;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(count_held(&app, payer).await?, 1);

    expire_payment(&app, payer).await
}

/// Lets the time run out for what a wallet pays for, and waits until it can use its coins again.
async fn expire_payment(app: &TestApp, payer: u32) -> Result<()> {
    let expired = sqlx::query("UPDATE held_coins SET expires_at = unixepoch() - 600")
        .execute(&connect(app, payer).await?)
        .await?;
    assert_ne!(expired.rows_affected(), 0);

    timeout(Duration::from_secs(10), async {
        while count_held(app, payer).await? > 0 {
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    })
    .await?
}

async fn cancel(app: &TestApp) -> Result<()> {
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;

    Ok(())
}

/// What was cancelled could still be confirmed, even once something else has taken its place.
#[tokio::test]
async fn test_cancelled_payment_is_held_after_another_change() -> Result<()> {
    let (mut app, fingerprint, coins) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[6_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    change_keys_later(&app, coins[0], payer).await?;
    cancel(&app).await?;

    // Nothing pays for the next one.
    app.change_vault_keys(new_custody_key()).await?;

    app.login(Login { fingerprint: payer }).await?;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(count_held(&app, payer).await?, 1);

    expire_payment(&app, payer).await
}

/// The same goes for a vault that isn't in Sage anymore.
#[tokio::test]
async fn test_payment_is_held_after_deleting_the_vault() -> Result<()> {
    let (mut app, fingerprint, coins) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[6_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;

    change_keys_later(&app, coins[0], payer).await?;

    // What the change waits for would keep the vault from being deleted.
    sqlx::query("DELETE FROM vault_transactions")
        .execute(&connect(&app, fingerprint).await?)
        .await?;
    app.login(Login { fingerprint: payer }).await?;
    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: false,
    })
    .await?;

    sleep(Duration::from_secs(2)).await;
    assert_eq!(count_held(&app, payer).await?, 1);

    expire_payment(&app, payer).await
}

/// Without a fee, finishing this recovery doesn't expire. But paying for it does.
#[tokio::test]
async fn test_cancelled_fee_of_a_free_finish() -> Result<()> {
    let (mut app, fingerprint) = finish_for_somebody_else().await?;
    cancel(&app).await?;
    let (payer, _) = add_payer(&mut app, &[60_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.recovery.is_some()).await?;
    set_elapsed(&app, WAIT).await?;

    app.finish_vault_recovery(FinishVaultRecovery {
        accept_unknown_keys: true,
        payer: Some(payer),
        ..finish()
    })
    .await?;
    app.raise_vault_operation_fee(RaiseVaultOperationFee {
        fee: Amount::u64(10_000_100),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    cancel(&app).await?;

    app.login(Login { fingerprint: payer }).await?;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(count_held(&app, payer).await?, 1);

    expire_payment(&app, payer).await
}

/// A free finish takes the place of one that was paid for and cancelled, and isn't kept once it's
/// cancelled too. The first one could still be confirmed.
#[tokio::test]
async fn test_cancelled_payment_is_held_after_a_free_finish() -> Result<()> {
    let (mut app, fingerprint) = finish_for_somebody_else().await?;
    cancel(&app).await?;
    let (payer, _) = add_payer(&mut app, &[1_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.recovery.is_some()).await?;
    set_elapsed(&app, WAIT).await?;

    for fee in [100, 0] {
        app.finish_vault_recovery(FinishVaultRecovery {
            accept_unknown_keys: true,
            payer: (fee > 0).then_some(payer),
            fee: Amount::u64(fee),
            ..finish()
        })
        .await?;
        cancel(&app).await?;
    }

    let db = app.sage.read().await.wallet()?.db.clone();
    assert!(db.vault_operations().await?.is_empty());

    app.login(Login { fingerprint: payer }).await?;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(count_held(&app, payer).await?, 1);

    expire_payment(&app, payer).await
}

/// The coin of a wallet that pays for the last operation. The wallet has to hold just that one.
async fn paid_coin(app: &TestApp, payer: u32) -> Result<Bytes32> {
    let pool = connect(app, payer).await?;
    let held: Vec<u8> = sqlx::query_scalar("SELECT coin_hash FROM held_coins")
        .fetch_one(&pool)
        .await?;
    let coin_id = Bytes32::try_from(held.as_slice())?;
    let operation = last_operation(app).await?;
    assert!(
        operation
            .spend_bundle
            .coin_spends
            .iter()
            .any(|spend| spend.coin.coin_id() == coin_id)
    );

    Ok(coin_id)
}

/// Whatever a wallet paid for before spends the same coin of the vault, so the next attempt can use
/// its coins again. Nodes would only replace the first one with something that does.
#[tokio::test]
async fn test_same_payer_after_cancelling() -> Result<()> {
    let (mut app, fingerprint, coins) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[6_000_000, 6_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    change_keys_later(&app, coins[0], payer).await?;
    let first = paid_coin(&app, payer).await?;
    cancel(&app).await?;

    let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
    assert_eq!(payers[0].balance, Amount::u64(12_000_000));

    app.change_vault_keys(ChangeVaultKeys {
        payer: Some(payer),
        fee: Amount::u64(200),
        ..new_custody_key()
    })
    .await?;
    assert_eq!(paid_coin(&app, payer).await?, first);
    assert_eq!(count_held(&app, payer).await?, 1);
    cancel(&app).await?;

    let response = app
        .start_vault_recovery(StartVaultRecovery {
            payer: Some(payer),
            fee: Amount::u64(300),
            ..start(Some(2))
        })
        .await?;
    assert_eq!(response.payer.map(|payer| payer.fingerprint), Some(payer));
    assert_eq!(paid_coin(&app, payer).await?, first);

    Ok(())
}

/// Schedules a finish that's paid for with a coin which is still held for a cancelled change.
async fn finish_later_with_held_coin() -> Result<(TestApp, u32)> {
    let (mut app, fingerprint, coins) = setup().await?;
    let (payer, _) = add_payer(&mut app, &[6_000_000]).await?;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    change_keys_later(&app, coins[0], payer).await?;
    cancel(&app).await?;

    app.start_vault_recovery(start(Some(2))).await?;
    wait_for_recovery(&app).await?;
    set_elapsed(&app, 0).await?;
    app.finish_vault_recovery(FinishVaultRecovery {
        payer: Some(payer),
        fee: Amount::u64(100),
        when_ready: true,
        ..finish()
    })
    .await?;
    bury(&app).await?;

    let db = app.sage.read().await.wallet()?.db.clone();
    timeout(Duration::from_secs(20), async {
        while db.vault_operations().await?.len() > 1 {
            sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    Ok((app, payer))
}

/// Finishing a recovery later doesn't need anything that was held before.
#[tokio::test]
async fn test_payment_expires_while_a_finish_waits() -> Result<()> {
    let (app, payer) = finish_later_with_held_coin().await?;
    app.login(Login { fingerprint: payer }).await?;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(count_held(&app, payer).await?, 1);

    expire_payment(&app, payer).await
}

/// Once the finish is ready, the coin has to be held until that expires too.
#[tokio::test]
async fn test_ready_finish_holds_its_payment_longer() -> Result<()> {
    let (app, payer) = finish_later_with_held_coin().await?;
    let pool = connect(&app, payer).await?;
    let expires_at = last_operation(&app).await?.expiration_timestamp;
    wait_for_peak(&app).await;

    // Nothing can be submitted for now, so nodes can't turn it down either.
    let sim = app.sim.lock().await;
    sqlx::query("UPDATE held_coins SET expires_at = unixepoch() + 60")
        .execute(&pool)
        .await?;
    set_elapsed(&app, WAIT).await?;

    let db = app.sage.read().await.wallet()?.db.clone();
    timeout(Duration::from_secs(10), async {
        while !db.vault_operations().await?.iter().all(|row| row.is_ready) {
            sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    let held: Option<i64> = sqlx::query_scalar("SELECT expires_at FROM held_coins")
        .fetch_one(&pool)
        .await?;
    drop(sim);

    assert!(expires_at.is_some());
    assert_eq!(held.map(u64::try_from).transpose()?, expires_at);

    Ok(())
}

/// The change of what a wallet paid for is known without opening it, even if the vault is gone.
#[tokio::test]
async fn test_change_of_a_deleted_vault() -> Result<()> {
    for is_deleted in [false, true] {
        let (mut app, fingerprint, _) = setup().await?;
        let (payer, _) = add_payer(&mut app, &[1_000_000]).await?;
        app.login(Login { fingerprint }).await?;
        wait_for(&app, |info| info.setup.is_some()).await?;
        app.change_vault_keys(ChangeVaultKeys {
            payer: Some(payer),
            fee: Amount::u64(100),
            ..new_custody_key()
        })
        .await?;
        wait_for_change(&app).await?;
        wait_until_final(&app).await?;

        if is_deleted {
            app.delete_wallet(DeleteWallet {
                fingerprint,
                delete_keys: true,
            })
            .await?;
        }

        let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
        assert_eq!(payers[0].balance, Amount::u64(999_900));
    }

    Ok(())
}
