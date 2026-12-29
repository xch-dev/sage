//! Changing a vault's keys, and what happens to it while that isn't final.

use std::{fs, panic::Location};

use anyhow::{Result, bail};
use sage_api::{
    AddKey, AddVaultKey, Amount, CancelVaultOperation, ChangeVaultKeys, DeleteDatabase, DeleteKey,
    DeleteWallet, FindVaults, GetKeys, GetSyncStatus, GetVault, GetVaultRecoveryKit, ImportWallet,
    Logout, NewVaultKey, RaiseVaultOperationFee, Resync, SendXch, VaultInfo, VaultOperationState,
};
use sage_database::{VaultConfig, VaultMember, VaultOperation};
use sage_wallet::{VAULT_FINAL_BLOCKS, Wallet, vault_p2_puzzle_hash};
use tokio::time::{Instant, sleep, timeout};

use super::{
    vault_transactions::{pay, setup, submit_from_app},
    vaults::{
        WAIT, connected_app, create_vault, expect_error, import, mnemonic, secret_key, vault_id,
        wait_until_confirmed,
    },
    *,
};

fn request() -> ChangeVaultKeys {
    ChangeVaultKeys {
        custody_keys: None,
        custody_threshold: None,
        recovery_keys: None,
        recovery_threshold: None,
        save_recovery_keys: true,
        recovery_wait: None,
        payer: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    }
}

pub fn new_custody_key() -> ChangeVaultKeys {
    ChangeVaultKeys {
        custody_keys: Some(vec![NewVaultKey::New]),
        ..request()
    }
}

pub async fn vault(app: &TestApp) -> Result<VaultInfo> {
    Ok(app.get_vault(GetVault {}).await?.vault)
}

#[track_caller]
pub fn wait_for(
    app: &TestApp,
    is_done: impl Fn(&VaultInfo) -> bool,
) -> impl Future<Output = Result<VaultInfo>> {
    let caller = Location::caller();

    async move {
        let started_at = Instant::now();

        loop {
            let info = timeout(Duration::from_secs(30), vault(app)).await??;

            if is_done(&info) {
                return Ok(info);
            }

            if started_at.elapsed() > Duration::from_secs(30) {
                let peers = app
                    .sage
                    .read()
                    .await
                    .peer_state
                    .lock()
                    .await
                    .peers_with_heights();
                let peaks: Vec<u32> = peers.into_iter().map(|(_, peak)| peak).collect();
                bail!("Timed out at {caller} with the peaks {peaks:?} and {info:#?}");
            }

            sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Waits until nothing can bring back the vault's old keys.
pub async fn wait_until_settled(wallet: &Wallet) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        while !wallet
            .vault_status()
            .await?
            .history
            .current()
            .is_some_and(|current| current.is_settled)
        {
            sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
    .await?
}

pub fn has_state(info: &VaultInfo, state: VaultOperationState) -> bool {
    info.operation
        .as_ref()
        .is_some_and(|operation| operation.state == state)
}

/// Waits until a change is in a block and the wallet can use the new keys.
pub async fn wait_for_change(app: &TestApp) -> Result<VaultInfo> {
    let info = wait_for(app, |info| has_state(info, VaultOperationState::Confirming)).await?;
    let target = info.operation.expect("it isn't final").target;
    let info = wait_for(app, |info| info.setup == target).await?;

    // The new keys spend the vault once in the same transaction, which is followed after that.
    timeout(Duration::from_secs(10), async {
        while app
            .sage
            .read()
            .await
            .wallet()?
            .vault_status()
            .await?
            .offer_mode()
            != Some(sage_wallet::VaultOfferMode::Normal)
        {
            sleep(Duration::from_millis(50)).await;
        }
        Ok(info)
    })
    .await?
}

/// Adds enough blocks for everything that's in one now to be final.
pub async fn bury(app: &TestApp) -> Result<()> {
    wait_for_peak(app).await;

    let mut sim = app.sim.lock().await;
    for _ in 0..=VAULT_FINAL_BLOCKS {
        sim.create_block();
    }
    drop(sim);
    update_peak(app).await;
    Ok(())
}

/// Waits until the wallet knows the last block. If it's announced after ones that the wallet is told
/// about directly, the chain looks shorter again.
pub async fn wait_for_peak(app: &TestApp) {
    let height = app.sim.lock().await.height();

    let announced = timeout(Duration::from_secs(2), async {
        while app
            .sage
            .read()
            .await
            .peer_state
            .lock()
            .await
            .peers_with_heights()
            .iter()
            .any(|(_, peak)| *peak < height)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    // Only blocks for transactions that went through a peer are announced.
    if announced.is_err() {
        update_peak(app).await;
    }
}

/// Tells the wallet about blocks that weren't made for a transaction which went through a peer.
pub async fn update_peak(app: &TestApp) {
    let (height, hash) = {
        let sim = app.sim.lock().await;
        (sim.height(), sim.header_hash())
    };
    app.sage.read().await.peer_state.lock().await.update_peak(
        app.sim.socket_addr().ip(),
        height,
        hash,
    );
}

/// Sends the vault more, and waits until Sage knows.
pub async fn fund(app: &TestApp, amount: u64) -> Result<()> {
    let launcher_id = app.sage.read().await.wallet()?.launcher_id()?;
    let balance = app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance;
    wait_for_peak(app).await;
    let mut sim = app.sim.lock().await;
    sim.new_coin(vault_p2_puzzle_hash(launcher_id, 0), amount);
    sim.create_block();
    drop(sim);
    update_peak(app).await;
    app.sage.write().await.switch_wallet().await?;
    let balance = balance.to_u64().expect("it's small") + amount;
    wait_until_confirmed(app, balance).await
}

pub async fn disconnect(app: &TestApp) {
    let ip = app.sim.socket_addr().ip();
    let sage = app.sage.read().await;
    sage.peer_state.lock().await.remove_peer(ip);
}

pub async fn reconnect(app: &TestApp) -> Result<()> {
    let (peer, receiver) = app.sim.connect_raw().await?;
    app.sage
        .read()
        .await
        .command_sender
        .send(SyncCommand::AddPeer { peer, receiver })
        .await?;
    sleep(Duration::from_millis(500)).await;
    update_peak(app).await;
    app.sage.write().await.switch_wallet().await?;
    Ok(())
}

/// What the wallet saved last.
pub async fn last_operation(app: &TestApp) -> Result<VaultOperation> {
    let wallet = app.sage.read().await.wallet()?;
    let row = wallet.db.vault_operations().await?.pop();
    Ok(row.expect("something is pending").operation)
}

pub fn delete(fingerprint: u32) -> DeleteKey {
    DeleteKey {
        fingerprint,
        delete_vault_key: true,
    }
}

/// Without the database, the vault would seem to have no use for the new key.
#[tokio::test]
async fn test_keep_database_during_a_change() -> Result<()> {
    let (app, fingerprint, _) = setup().await?;
    wait_until_confirmed(&app, 2_000).await?;
    disconnect(&app).await;
    app.change_vault_keys(new_custody_key()).await?;

    let balance = wallet_connect::balance(&app, None, None).await?;
    wallet_connect::assert_balance(&balance, 2_000, 0, 0);

    // Resyncing doesn't forget it either, although it starts over with what's on chain.
    let operation = last_operation(&app).await?;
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
    assert_eq!(last_operation(&app).await?, operation);

    app.logout(Logout {}).await?;
    let network = app.sage.read().await.network().name.clone();
    let result = app
        .delete_database(DeleteDatabase {
            fingerprint,
            network,
            shared: false,
        })
        .await;
    expect_error(result, "still changing")
}

/// There can be two of them if a reorg undoes the first one.
#[tokio::test]
async fn test_cancel_what_is_shown() -> Result<()> {
    let (app, _, _) = setup().await?;
    disconnect(&app).await;
    app.change_vault_keys(new_custody_key()).await?;
    let wallet = app.sage.read().await.wallet()?;
    let second = VaultOperation {
        fee: 5,
        ..last_operation(&app).await?
    };
    let mut tx = wallet.db.tx().await?;
    tx.insert_vault_operation(&second).await?;
    tx.commit().await?;

    let shown = vault(&app).await?.operation.expect("it's pending");
    assert_eq!(shown.fee, Amount::u64(5));
    assert!(shown.started_at > 0);
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;

    let rows = wallet.db.vault_operations().await?;
    let cancelled: Vec<_> = rows
        .iter()
        .map(|row| (row.operation.fee, row.is_cancelled))
        .collect();
    assert_eq!(cancelled, [(0, false), (5, true)]);
    Ok(())
}

#[tokio::test]
async fn test_change_custody_key() -> Result<()> {
    let (app, _, coins) = setup().await?;
    let old_key = secret_key(1).public_key().get_fingerprint();
    let before = vault(&app).await?;
    let keys = app.get_keys(GetKeys {}).await?.keys.len();

    let preview = app
        .change_vault_keys(ChangeVaultKeys {
            auto_submit: false,
            fee: Amount::u64(100),
            ..new_custody_key()
        })
        .await?;
    assert_eq!(preview.fee, Amount::u64(100));
    assert!(preview.payer.is_none() && !preview.replaces_custody_key);
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys);
    assert_eq!(vault(&app).await?, before);

    // What's signed for an app before that doesn't keep its coins forever.
    let signed = pay(&app, coins[1], false).await?;

    app.change_vault_keys(ChangeVaultKeys {
        fee: Amount::u64(100),
        ..new_custody_key()
    })
    .await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys + 1);
    let setup = info.setup.expect("known");
    let old_setup = before.setup.expect("known");
    assert!(setup.custody.can_sign);
    assert_ne!(setup.custody, old_setup.custody);
    assert_eq!(setup.recovery, old_setup.recovery);
    assert_eq!(setup.recovery_wait, old_setup.recovery_wait);
    assert_eq!(info.vault_id, before.vault_id);

    // A reorg could still bring the old key back.
    assert!(info.former_keys.is_empty());
    expect_error(app.delete_key(delete(old_key)).await, "once that's final")?;
    let status = submit_from_app(&app, signed).await;
    assert!(!matches!(status, Ok(1)), "{status:?}");

    bury(&app).await?;
    let info = wait_for(&app, |info| !info.former_keys.is_empty()).await?;
    assert_eq!(info.former_keys, [old_key]);

    // Peers were asked in the background, so one that doesn't answer can't hold this up.
    let sim = app.sim.lock().await;
    let info = timeout(Duration::from_secs(1), vault(&app)).await??;
    assert_eq!(info.former_keys, [old_key]);
    drop(sim);

    // Deleting it would take it away from a wallet that has the same key.
    let wallet = app
        .import_wallet(ImportWallet {
            name: "Alice".to_string(),
            key: mnemonic(1).to_string(),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: false,
            emoji: None,
        })
        .await?
        .fingerprint;
    assert!(vault(&app).await?.former_keys.is_empty());
    app.delete_wallet(DeleteWallet {
        fingerprint: wallet,
        delete_keys: false,
    })
    .await?;
    assert_eq!(vault(&app).await?.former_keys, [old_key]);

    app.delete_key(delete(old_key)).await?;
    assert!(vault(&app).await?.former_keys.is_empty());

    wait_until_confirmed(&app, 1900).await?;
    app.send_xch(SendXch {
        address: Address::new(Bytes32::new([1; 32]), "txch".to_string()).encode()?,
        amount: Amount::u64(1900),
        fee: Amount::u64(0),
        fee_per_cost: None,
        deduct_fee: false,
        coin_ids: None,
        memos: Vec::new(),
        clawback: None,
        confirmed_handles: Vec::new(),
        auto_submit: true,
    })
    .await?;
    wait_until_confirmed(&app, 0).await
}

#[tokio::test]
async fn test_change_recovery_key() -> Result<()> {
    let (mut app, vault_fingerprint, _) = setup().await?;
    let old_kit = app
        .get_vault_recovery_kit(GetVaultRecoveryKit {})
        .await?
        .recovery_kit;

    let payer = app.setup_bls(500).await?;
    app.login(Login {
        fingerprint: vault_fingerprint,
    })
    .await?;
    wait_until_confirmed(&app, 2000).await?;

    let change = |seed: u8| ChangeVaultKeys {
        recovery_keys: Some(vec![mnemonic(seed).to_string()]),
        payer: Some(payer),
        fee: Amount::u64(100),
        ..request()
    };
    expect_error(
        app.change_vault_keys(change(2)).await,
        "wouldn't change anything",
    )?;
    expect_error(app.change_vault_keys(change(1)).await, "can't be both")?;
    expect_error(
        app.change_vault_keys(ChangeVaultKeys {
            recovery_wait: Some(60),
            ..request()
        })
        .await,
        "at least an hour",
    )?;

    let response = app.change_vault_keys(change(5)).await?;
    assert_eq!(response.payer.expect("it pays").fingerprint, payer);
    wait_for_change(&app).await?;

    // Only the new words find it as something that they can recover.
    let found = app
        .find_vaults(FindVaults {
            query: mnemonic(5).to_string(),
            time_limit: None,
        })
        .await?
        .vaults;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].key_role, Some(sage_api::VaultKeyRole::Recovery));
    let kit = app
        .get_vault_recovery_kit(GetVaultRecoveryKit {})
        .await?
        .recovery_kit;
    assert_ne!(kit, old_kit);

    // The vault paid nothing, and the wallet that did gets its change back.
    wait_until_confirmed(&app, 2000).await?;
    app.login(Login { fingerprint: payer }).await?;
    wait_until_confirmed(&app, 400).await
}

/// What the vault's old keys signed would be valid again if it went back to how it was.
#[tokio::test]
async fn test_vault_never_goes_back() -> Result<()> {
    let (app, _, _) = setup().await?;
    let wait = |seconds| ChangeVaultKeys {
        recovery_wait: Some(seconds),
        ..request()
    };

    app.change_vault_keys(wait(7200)).await?;
    let first = wait_for_change(&app).await?.setup.expect("known");
    assert_eq!(first.recovery_wait, 7200);

    // Another change doesn't have to wait until the first one is final.
    let response = app.change_vault_keys(wait(43200)).await?;
    assert!(response.replaces_custody_key);
    let second = wait_for(&app, |info| {
        info.setup
            .as_ref()
            .is_some_and(|setup| setup.recovery_wait == 43200)
    })
    .await?
    .setup
    .expect("known");
    assert_ne!(first.custody, second.custody);
    assert_eq!(first.recovery, second.recovery);
    assert!(second.custody.can_sign);

    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;
    Ok(())
}

/// Something that was signed before the change can still be confirmed first.
#[tokio::test]
async fn test_change_is_signed_again() -> Result<()> {
    let (app, _, coins) = setup().await?;
    let signed = pay(&app, coins[0], false).await?;

    let mut sage = app.sage.write().await;
    // Nothing can be submitted while this is held.
    let mut sim = app.sim.lock().await;
    sage.change_vault_keys(new_custody_key()).await?;
    let info = sage.get_vault(GetVault {}).await?.vault;
    assert!(has_state(&info, VaultOperationState::Pending));
    drop(sage);

    expect_error(pay(&app, coins[1], true).await, "keys are being changed")?;
    expect_error(
        app.change_vault_keys(new_custody_key()).await,
        "already changing the vault",
    )?;

    sim.new_transaction(sage::rust_bundle(signed)?)?;
    drop(sim);
    // The simulator doesn't tell anyone about it.
    update_peak(&app).await;
    app.sage.write().await.switch_wallet().await?;

    wait_for_change(&app).await?;
    wait_until_confirmed(&app, 1000).await
}

#[tokio::test]
async fn test_raise_the_fee_of_a_change_and_cancel_it() -> Result<()> {
    let (app, _, coins) = setup().await?;
    fund(&app, 30_000_000).await?;
    let signed = pay(&app, coins[0], false).await?;

    let mut sage = app.sage.write().await;
    // Nothing can be submitted while this is held.
    let mut sim = app.sim.lock().await;
    sage.change_vault_keys(ChangeVaultKeys {
        fee: Amount::u64(100),
        ..new_custody_key()
    })
    .await?;

    let raise = |fee| RaiseVaultOperationFee {
        fee: Amount::u64(fee),
        fee_per_cost: None,
        auto_submit: true,
    };
    // Nodes only replace a transaction with one that pays a lot more.
    let result = sage.raise_vault_operation_fee(raise(10_000_099)).await;
    assert!(result.is_err_and(|error| error.to_string().contains("at least 10000100 mojos")));
    let expires_at = async |sage: &Sage| {
        let rows = sage.wallet()?.db.vault_operations().await?;
        let [row] = rows.as_slice() else {
            anyhow::bail!("there's more than one");
        };
        Ok(row.operation.expiration_timestamp)
    };
    let expiration = expires_at(&sage).await?;
    let raised = sage.raise_vault_operation_fee(raise(10_000_100)).await?;
    assert_eq!(raised.fee, Amount::u64(10_000_100));
    assert_eq!(expires_at(&sage).await?, expiration);

    let cancelled = sage
        .cancel_vault_operation(CancelVaultOperation {
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: true,
        })
        .await?;
    assert_eq!(cancelled.fee, Amount::u64(0));
    let info = sage.get_vault(GetVault {}).await?.vault;
    assert!(has_state(&info, VaultOperationState::Cancelling));
    drop(sage);

    // It can't happen anymore once the vault is used for something else.
    sim.new_transaction(sage::rust_bundle(signed)?)?;
    drop(sim);
    // The simulator doesn't tell anyone about it.
    update_peak(&app).await;
    app.sage.write().await.switch_wallet().await?;
    wait_until_confirmed(&app, 30_001_000).await?;
    let info = vault(&app).await?;
    assert!(has_state(&info, VaultOperationState::Cancelling));

    // Until then, that could still be undone.
    bury(&app).await?;
    let info = wait_for(&app, |info| info.operation.is_none()).await?;
    assert_eq!(
        info.setup.expect("known").custody.keys[0].key,
        hex::encode(secret_key(1).public_key().to_bytes())
    );
    Ok(())
}

/// The change can still happen for as long as blocks haven't passed its expiration, whatever time
/// it is on this device.
#[tokio::test]
async fn test_cancelled_change_keeps_its_key() -> Result<()> {
    let (app, fingerprint, _) = setup().await?;
    bury(&app).await?;

    disconnect(&app).await;
    app.sage
        .read()
        .await
        .wallet()?
        .set_transaction_expiration(2);
    app.change_vault_keys(new_custody_key()).await?;
    let operation = last_operation(&app).await?;
    let target = vault(&app).await?.operation.and_then(|info| info.target);
    let new_key = target.expect("known").custody.keys[0]
        .fingerprint
        .expect("Sage has it");
    app.cancel_vault_operation(CancelVaultOperation {
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;

    sleep(Duration::from_secs(3)).await;
    reconnect(&app).await?;
    sleep(Duration::from_secs(1)).await;
    assert!(has_state(
        &vault(&app).await?,
        VaultOperationState::Cancelling
    ));
    assert!(app.delete_key(delete(new_key)).await.is_err());
    expect_error(
        app.delete_wallet(DeleteWallet {
            fingerprint,
            delete_keys: true,
        })
        .await,
        "still changing this vault",
    )?;

    app.sim
        .lock()
        .await
        .new_transaction(operation.spend_bundle)?;
    // The simulator disconnects anyone who asks it for a block's time.
    reconnect(&app).await?;
    let info = wait_for(&app, |info| {
        info.setup
            .as_ref()
            .is_some_and(|setup| setup.custody.keys[0].fingerprint == Some(new_key))
    })
    .await?;
    assert!(info.setup.expect("known").custody.can_sign);
    Ok(())
}

/// The same words can be the old key and what the new one is derived from.
#[tokio::test]
async fn test_words_of_the_new_key_are_not_former() -> Result<()> {
    let (app, _, _) = setup().await?;
    let fingerprint = app
        .import_wallet(ImportWallet {
            name: "Alice".to_string(),
            key: mnemonic(1).to_string(),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: false,
            emoji: None,
        })
        .await?
        .fingerprint;
    app.change_vault_keys(ChangeVaultKeys {
        custody_keys: Some(vec![NewVaultKey::Wallet { fingerprint }]),
        ..request()
    })
    .await?;
    wait_for_change(&app).await?;
    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;

    // The vault is all that still uses them.
    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: true,
    })
    .await?;
    let wallet = app.sage.read().await.wallet()?;
    wait_until_settled(&wallet).await?;

    let info = vault(&app).await?;
    assert!(info.former_keys.is_empty());
    assert!(info.setup.expect("known").custody.can_sign);
    Ok(())
}

/// Nothing says which keys of a wallet the vault has had once it's imported again, other than its
/// history.
#[tokio::test]
async fn test_use_a_key_of_the_same_wallet_again() -> Result<()> {
    let (mut app, fingerprint, _) = setup().await?;
    let payer = app.setup_bls(500).await?;
    app.login(Login { fingerprint }).await?;
    let vault_id = wait_for(&app, |info| info.setup.is_some()).await?.vault_id;
    let derive_key = || ChangeVaultKeys {
        custody_keys: Some(vec![NewVaultKey::Wallet { fingerprint: payer }]),
        ..request()
    };

    app.change_vault_keys(derive_key()).await?;
    let first = wait_for_change(&app).await?.setup.expect("known").custody;
    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;
    app.change_vault_keys(new_custody_key()).await?;
    let second = wait_for_change(&app).await?.setup.expect("known").custody;
    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;

    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: false,
    })
    .await?;
    app.import_vault(import(vault_id, None)).await?;
    wait_for(&app, can_sign).await?;

    app.change_vault_keys(derive_key()).await?;
    let third = wait_for_change(&app).await?.setup.expect("known").custody;
    assert!(third.can_sign);
    assert!(third != first && third != second);
    Ok(())
}

/// Two vaults can have the same key, which Sage gets while only one of them is open.
#[tokio::test]
async fn test_key_of_two_vaults() -> Result<()> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let mut fingerprints = Vec::new();

    for _ in 0..2 {
        let launcher_id = create_vault(&app, &config, &[]).await?;
        update_peak(&app).await;
        fingerprints.push(
            app.import_vault(import(vault_id(launcher_id), None))
                .await?
                .fingerprint,
        );
        app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;
        assert!(!can_sign(&vault(&app).await?));
    }

    let [first, second] = fingerprints[..] else {
        panic!("there are two");
    };
    let key = secret_key(1).public_key().get_fingerprint();
    let add = || {
        app.add_key(AddKey {
            key: mnemonic(1).to_string(),
        })
    };

    // The second one is open.
    add().await?;
    wait_for(&app, can_sign).await?;
    wait_until_linked(&app, key, &[first, second]).await?;

    // The same key can also be lost and added again.
    {
        let sage = app.sage.read().await;
        sage.check_wallet_support("send_xch").await?;
        sage.check_wallet_support("sign_coin_spends").await?;
    }
    app.delete_key(delete(key)).await?;
    {
        let sage = app.sage.read().await;
        assert!(sage.check_wallet_support("send_xch").await.is_err());
        assert!(sage.check_wallet_support("sign_coin_spends").await.is_err());
    }
    wait_until_linked(&app, key, &[]).await?;
    app.logout(Logout {}).await?;
    add().await?;
    wait_until_linked(&app, key, &[first, second]).await?;
    app.login(Login { fingerprint: first }).await?;
    wait_for(&app, can_sign).await?;

    // Once this vault has another key, the other one still needs the old one.
    app.change_vault_keys(new_custody_key()).await?;
    wait_for_change(&app).await?;
    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;
    let wallet = app.sage.read().await.wallet()?;
    wait_until_settled(&wallet).await?;
    assert!(vault(&app).await?.former_keys.is_empty());

    Ok(())
}

/// The old recovery key of one vault can still be the only way back into another.
#[tokio::test]
async fn test_recovery_key_of_two_vaults() -> Result<()> {
    let (app, fingerprint, _) = setup().await?;
    let config = VaultConfig::new(secret_key(8).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;
    update_peak(&app).await;
    let other = app
        .import_vault(import(vault_id(launcher_id), None))
        .await?
        .fingerprint;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    app.add_vault_key(AddVaultKey {
        key: mnemonic(2).to_string(),
    })
    .await?;

    app.change_vault_keys(ChangeVaultKeys {
        custody_keys: None,
        recovery_keys: Some(vec![mnemonic(5).to_string()]),
        ..new_custody_key()
    })
    .await?;
    wait_for_change(&app).await?;
    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;
    let wallet = app.sage.read().await.wallet()?;
    wait_until_settled(&wallet).await?;
    wait_until_searched(&app).await?;
    assert!(vault(&app).await?.former_keys.is_empty());

    // If the other vault can't be read, it isn't known what it needs.
    let path = app.sage.read().await.wallet_db_path(other)?;
    let database = fs::read(&path)?;
    fs::write(&path, "nothing")?;
    app.login(Login { fingerprint }).await?;
    wait_until_searched(&app).await?;
    assert!(vault(&app).await?.former_keys.is_empty());

    fs::write(&path, database)?;
    app.delete_wallet(DeleteWallet {
        fingerprint: other,
        delete_keys: false,
    })
    .await?;
    let info = wait_for(&app, |info| !info.former_keys.is_empty()).await?;
    assert_eq!(
        info.former_keys,
        [secret_key(2).public_key().get_fingerprint()]
    );
    Ok(())
}

/// Waits until Sage has looked for the keys of the vaults that aren't open.
async fn wait_until_searched(app: &TestApp) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        while app.sage.read().await.linked_vaults.is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

fn can_sign(info: &VaultInfo) -> bool {
    info.setup
        .as_ref()
        .is_some_and(|setup| setup.custody.can_sign)
}

/// Waits until exactly these wallets use a key.
pub async fn wait_until_linked(app: &TestApp, key: u32, wallets: &[u32]) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        while !app
            .sage
            .read()
            .await
            .wallets_using_key(key)
            .map(|wallet| wallet.fingerprint)
            .eq(wallets.iter().copied())
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

/// If it isn't known what a vault that isn't open needs, none of the keys are offered to be deleted.
#[tokio::test]
async fn test_former_key_of_a_resynced_vault() -> Result<()> {
    former_key_with_unknown_vault(false).await
}

/// The same goes for one without a database, such as after copying the keychain and the config to
/// another computer.
#[tokio::test]
async fn test_former_key_of_a_vault_without_a_database() -> Result<()> {
    former_key_with_unknown_vault(true).await
}

async fn former_key_with_unknown_vault(is_deleted: bool) -> Result<()> {
    let (app, fingerprint, _) = setup().await?;
    let config = VaultConfig::new(secret_key(8).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;
    update_peak(&app).await;
    let other = app
        .import_vault(import(vault_id(launcher_id), None))
        .await?
        .fingerprint;
    app.login(Login { fingerprint }).await?;
    wait_for(&app, |info| info.setup.is_some()).await?;
    app.add_vault_key(AddVaultKey {
        key: mnemonic(2).to_string(),
    })
    .await?;

    if is_deleted {
        let network = app.sage.read().await.network().name.clone();
        app.delete_database(DeleteDatabase {
            fingerprint: other,
            network,
            shared: false,
        })
        .await?;
    } else {
        app.sage
            .write()
            .await
            .resync(Resync {
                fingerprint: other,
                delete_coins: true,
                delete_assets: false,
                delete_files: false,
                delete_offers: false,
                delete_addresses: false,
                delete_blocks: false,
            })
            .await?;
    }

    app.change_vault_keys(ChangeVaultKeys {
        custody_keys: None,
        recovery_keys: Some(vec![mnemonic(5).to_string()]),
        ..new_custody_key()
    })
    .await?;
    wait_for_change(&app).await?;
    bury(&app).await?;
    wait_for(&app, |info| info.operation.is_none()).await?;
    let wallet = app.sage.read().await.wallet()?;
    wait_until_settled(&wallet).await?;
    wait_until_searched(&app).await?;

    // It's the other vault's recovery key.
    assert_eq!(vault(&app).await?.former_keys, Vec::<u32>::new());
    Ok(())
}

#[tokio::test]
async fn deleting_one_custody_key_uses_the_other_without_logging_in_again() -> Result<()> {
    // Try both keys, since the vault chooses signers in puzzle order.
    for removed in [1, 3] {
        let mut app = connected_app().await?;
        let mut config =
            VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
        config
            .custody
            .members
            .push(VaultMember::custody(secret_key(3).public_key()));
        let launcher = create_vault(&app, &config, &[]).await?;
        let coin = app
            .sim
            .lock()
            .await
            .new_coin(vault_p2_puzzle_hash(launcher, 0), 1_000);
        app.import_vault(import(vault_id(launcher), Some(mnemonic(1))))
            .await?;
        app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;
        wait_until_confirmed(&app, 1_000).await?;
        app.add_vault_key(AddVaultKey {
            key: mnemonic(3).to_string(),
        })
        .await?;
        let key = secret_key(removed).public_key().get_fingerprint();
        app.delete_key(delete(key)).await?;
        let wallet = app.sage.read().await.wallet()?;
        let sage_wallet::WalletKind::Vault { keys, .. } = &wallet.kind else {
            bail!("expected an open vault");
        };
        assert_eq!(keys.len(), 1);
        assert_ne!(keys[0].get_fingerprint(), key);
        pay(&app, coin, true).await?;
        wait_until_confirmed(&app, 0).await?;
    }
    Ok(())
}
