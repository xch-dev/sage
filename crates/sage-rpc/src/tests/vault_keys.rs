//! Changing a vault's keys, and what happens to it while that isn't final.

use anyhow::Result;
use sage_api::{
    Amount, CancelVaultOperation, ChangeVaultKeys, DeleteKey, FindVaults, GetKeys, GetVault,
    GetVaultRecoveryKit, NewVaultKey, RaiseVaultOperationFee, SendXch, VaultInfo,
    VaultOperationState,
};
use sage_wallet::VAULT_FINAL_BLOCKS;
use tokio::time::{sleep, timeout};

use super::{
    vault_transactions::{pay, setup, submit_from_app},
    vaults::{expect_error, mnemonic, secret_key, wait_until_confirmed},
    *,
};

fn request() -> ChangeVaultKeys {
    ChangeVaultKeys {
        everyday_keys: None,
        everyday_threshold: None,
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

fn new_everyday_key() -> ChangeVaultKeys {
    ChangeVaultKeys {
        everyday_keys: Some(vec![NewVaultKey::New]),
        ..request()
    }
}

pub async fn vault(app: &TestApp) -> Result<VaultInfo> {
    Ok(app.get_vault(GetVault {}).await?.vault)
}

pub async fn wait_for(app: &TestApp, is_done: impl Fn(&VaultInfo) -> bool) -> Result<VaultInfo> {
    timeout(Duration::from_secs(30), async {
        loop {
            let info = vault(app).await?;

            if is_done(&info) {
                return Ok(info);
            }

            sleep(Duration::from_millis(50)).await;
        }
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
    let mut sim = app.sim.lock().await;
    for _ in 0..=VAULT_FINAL_BLOCKS {
        sim.create_block();
    }
    drop(sim);
    update_peak(app).await;
    Ok(())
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

pub fn delete(fingerprint: u32) -> DeleteKey {
    DeleteKey {
        fingerprint,
        delete_vault_key: true,
    }
}

#[tokio::test]
async fn test_change_everyday_key() -> Result<()> {
    let (app, _, coins) = setup().await?;
    let old_key = secret_key(1).public_key().get_fingerprint();
    let before = vault(&app).await?;
    let keys = app.get_keys(GetKeys {}).await?.keys.len();

    let preview = app
        .change_vault_keys(ChangeVaultKeys {
            auto_submit: false,
            fee: Amount::u64(100),
            ..new_everyday_key()
        })
        .await?;
    assert_eq!(preview.fee, Amount::u64(100));
    assert!(preview.payer.is_none() && !preview.replaces_everyday_key);
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys);
    assert_eq!(vault(&app).await?, before);

    // What's signed for an app before that doesn't keep its coins forever.
    let signed = pay(&app, coins[1], false).await?;

    app.change_vault_keys(ChangeVaultKeys {
        fee: Amount::u64(100),
        ..new_everyday_key()
    })
    .await?;
    let info = wait_for_change(&app).await?;
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys + 1);
    let setup = info.setup.expect("known");
    let old_setup = before.setup.expect("known");
    assert!(setup.everyday.can_sign);
    assert_ne!(setup.everyday, old_setup.everyday);
    assert_eq!(setup.recovery, old_setup.recovery);
    assert_eq!(setup.recovery_wait, old_setup.recovery_wait);
    assert_eq!(info.vault_id, before.vault_id);

    // A reorg could still bring the old key back.
    assert!(info.former_keys.is_empty());
    expect_error(app.delete_key(delete(old_key)).await, "once that's final")?;
    let status = submit_from_app(&app, signed).await;
    assert!(!matches!(status, Ok(1)), "{status:?}");

    bury(&app).await?;
    let info = wait_for(&app, |info| info.operation.is_none()).await?;
    assert_eq!(info.former_keys, [old_key]);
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
    assert!(response.replaces_everyday_key);
    let second = wait_for(&app, |info| {
        info.setup
            .as_ref()
            .is_some_and(|setup| setup.recovery_wait == 43200)
    })
    .await?
    .setup
    .expect("known");
    assert_ne!(first.everyday, second.everyday);
    assert_eq!(first.recovery, second.recovery);
    assert!(second.everyday.can_sign);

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
    sage.change_vault_keys(new_everyday_key()).await?;
    let mut sim = app.sim.lock().await;
    let info = sage.get_vault(GetVault {}).await?.vault;
    assert!(has_state(&info, VaultOperationState::Pending));
    drop(sage);

    expect_error(pay(&app, coins[1], true).await, "keys are being changed")?;
    expect_error(
        app.change_vault_keys(new_everyday_key()).await,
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
    let signed = pay(&app, coins[0], false).await?;

    let mut sage = app.sage.write().await;
    sage.change_vault_keys(ChangeVaultKeys {
        fee: Amount::u64(100),
        ..new_everyday_key()
    })
    .await?;
    let mut sim = app.sim.lock().await;

    let raise = |fee| RaiseVaultOperationFee {
        fee: Amount::u64(fee),
        fee_per_cost: None,
        auto_submit: true,
    };
    let result = sage.raise_vault_operation_fee(raise(100)).await;
    assert!(result.is_err_and(|error| error.to_string().contains("has to be higher")));
    let raised = sage.raise_vault_operation_fee(raise(200)).await?;
    assert_eq!(raised.fee, Amount::u64(200));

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
    let info = wait_for(&app, |info| info.operation.is_none()).await?;
    assert_eq!(
        info.setup.expect("known").everyday.keys[0].key,
        hex::encode(secret_key(1).public_key().to_bytes())
    );
    wait_until_confirmed(&app, 1000).await
}
