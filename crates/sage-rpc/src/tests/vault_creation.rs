//! Creating a vault, which is only shown as one once it exists.

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    test::{Simulator, sign_transaction},
};
use sage_api::{
    Amount, CancelVaultOperation, CreateVault, CreateVaultResponse, DeleteDatabase, DeleteWallet,
    FindVaults, GetDerivations, GetKeys, GetSyncStatus, GetVault, GetVaultPayers, GetWalletAddress,
    GetWallets, Login, NewVaultKey, RaiseVaultOperationFee, SendXch, VaultOperationInfo,
    VaultOperationState, VaultState,
};
use sage_database::VaultOperationRow;
use sage_wallet::{SyncEvent, VAULT_FINAL_BLOCKS, vault_payment_coin_id};
use tokio::{
    sync::MutexGuard,
    time::{sleep, timeout},
};

use super::{
    vault_keys::{wait_for, wait_for_peak},
    vaults::{WAIT, connected_app, expect_error, mnemonic, secret_key, wait_until_confirmed},
    *,
};

const PAYER: u8 = 50;

fn request() -> CreateVault {
    CreateVault {
        name: "Savings".to_string(),
        custody_keys: vec![NewVaultKey::New],
        custody_threshold: 1,
        recovery_keys: vec![mnemonic(2).to_string()],
        recovery_threshold: 1,
        save_recovery_keys: true,
        recovery_wait: WAIT,
        payer: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
        emoji: None,
    }
}

fn payer_key() -> SecretKey {
    master_to_wallet_unhardened(&secret_key(PAYER), 0).derive_synthetic()
}

/// Imports a wallet that can pay for vaults, with a coin of each of the given amounts.
pub async fn add_payer(app: &mut TestApp, amounts: &[u64]) -> Result<(u32, Vec<Coin>)> {
    let p2_puzzle_hash = StandardArgs::curry_tree_hash(payer_key().public_key()).into();
    let coins = {
        let mut sim = app.sim.lock().await;
        let coins = amounts
            .iter()
            .map(|&amount| sim.new_coin(p2_puzzle_hash, amount))
            .collect();
        // Otherwise what's spent next would be at the height that the wallet is synced to.
        sim.create_block();
        coins
    };

    let fingerprint = app
        .import_wallet(ImportWallet {
            name: "Payer".to_string(),
            key: mnemonic(PAYER).to_string(),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: true,
            emoji: None,
        })
        .await?
        .fingerprint;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    // That could have come from the wallet that was open before.
    let balance = Amount::u64(amounts.iter().sum());
    timeout(Duration::from_secs(10), async {
        while !app
            .get_sync_status(GetSyncStatus {})
            .await
            .is_ok_and(|status| status.selectable_balance == balance)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;

    Ok((fingerprint, coins))
}

/// Spends a coin of the paying wallet without Sage knowing about it.
pub fn spend_elsewhere(sim: &mut Simulator, coin: Coin) -> Result<()> {
    let key = payer_key();
    let mut ctx = SpendContext::new();
    StandardLayer::new(key.public_key()).spend(
        &mut ctx,
        coin,
        Conditions::new().create_coin(Bytes32::default(), coin.amount, Memos::None),
    )?;
    let coin_spends = ctx.take();
    let signature = sign_transaction(&coin_spends, &[key])?;
    sim.new_transaction(SpendBundle::new(coin_spends, signature))?;
    Ok(())
}

/// The coin that makes the open vault what it is.
async fn payment_coin(app: &TestApp) -> Result<Coin> {
    let wallet = app.sage.read().await.wallet()?;
    let launcher_id = wallet.kind.launcher_id().expect("a vault is open");
    let operations = wallet.db.vault_operations().await?;
    let coin_spends = &operations[0].operation.spend_bundle.coin_spends;
    let coin_id = vault_payment_coin_id(launcher_id, coin_spends).expect("it creates the vault");

    Ok(coin_spends
        .iter()
        .find(|spend| spend.coin.coin_id() == coin_id)
        .expect("the transaction spends it")
        .coin)
}

async fn is_spent(app: &TestApp, coin_id: Bytes32) -> bool {
    let sim = app.sim.lock().await;
    let state = sim.coin_state(coin_id).expect("the coin exists");
    state.spent_height.is_some()
}

async fn creation(app: &TestApp) -> Result<Option<VaultOperationInfo>> {
    Ok(app.get_vault(GetVault {}).await?.vault.operation)
}

async fn wait_for_creation(
    app: &TestApp,
    is_done: impl Fn(Option<&VaultOperationInfo>) -> bool,
) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        while !is_done(creation(app).await?.as_ref()) {
            sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
    .await?
}

fn is_confirming(info: Option<&VaultOperationInfo>) -> bool {
    info.is_some_and(|info| info.state == VaultOperationState::Confirming)
}

/// Adds enough blocks for everything that's in one now to be final.
async fn bury(app: &TestApp) -> Result<()> {
    wait_for_peak(app).await;

    let (height, hash) = {
        let mut sim = app.sim.lock().await;
        for _ in 0..VAULT_FINAL_BLOCKS {
            sim.create_block();
        }
        (sim.height(), sim.header_hash())
    };
    app.sage.read().await.peer_state.lock().await.update_peak(
        app.sim.socket_addr().ip(),
        height,
        hash,
    );

    Ok(())
}

async fn selectable_balance(app: &TestApp) -> Result<Amount> {
    Ok(app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance)
}

/// Creates a vault while nodes don't answer, so that it can't be confirmed until the returned lock
/// is dropped.
async fn create_unconfirmed(
    app: &TestApp,
    request: CreateVault,
) -> Result<(CreateVaultResponse, MutexGuard<'_, Simulator>)> {
    let response = app.sage.write().await.create_vault(request).await?;
    let sim = app.sim.lock().await;
    Ok((response, sim))
}

#[tokio::test]
async fn test_create_vault() -> Result<()> {
    let mut app = connected_app().await?;
    app.setup_bls(500).await?;
    let (payer, _) = add_payer(&mut app, &[1000]).await?;

    // A vault is paid for by the wallet that has the most, whichever is open.
    let payers = app.get_vault_payers(GetVaultPayers {}).await?.payers;
    let balances: Vec<_> = payers.iter().map(|payer| payer.balance.clone()).collect();
    assert_eq!(balances, [1000, 500].map(Amount::u64));
    assert_eq!(payers[0].fingerprint, payer);

    let request = || CreateVault {
        fee: Amount::u64(100),
        ..request()
    };

    // Looking at the fee first doesn't save anything.
    let keys = app.get_keys(GetKeys {}).await?.keys.len();
    let preview = app
        .create_vault(CreateVault {
            auto_submit: false,
            ..request()
        })
        .await?;
    assert_eq!(preview.fee, Amount::u64(100));
    assert_eq!(preview.amount, Amount::u64(1));
    assert_eq!(preview.payer.fingerprint, payer);
    assert_eq!(preview.fingerprint, None);
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys);
    assert_eq!(app.get_wallets(GetWallets {}).await?.wallets.len(), 2);
    assert_eq!(selectable_balance(&app).await?, Amount::u64(1000));

    let (created, sim) = create_unconfirmed(&app, request()).await?;
    let fingerprint = created.fingerprint.expect("the vault was created");
    assert_eq!(created.fee, preview.fee);
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), keys + 2);

    // Its address could still turn out to belong to nobody.
    let info = creation(&app).await?.expect("it isn't final");
    assert_eq!(info.state, VaultOperationState::Pending);
    assert_eq!(info.payer, Some(payer));
    assert_eq!(info.confirmations, 0);
    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert_eq!(status.receive_address, "");
    let derivations = || GetDerivations {
        hardened: false,
        offset: 0,
        limit: 10,
    };
    expect_error(app.get_derivations(derivations()).await, "no address yet")?;
    expect_error(
        app.get_wallet_address(GetWalletAddress {
            fingerprint,
            network_id: "testnet11".to_string(),
        })
        .await,
        "no address yet",
    )?;

    let delete = || DeleteWallet {
        fingerprint,
        delete_keys: false,
    };
    expect_error(app.delete_wallet(delete()).await, "still being created")?;
    drop(sim);

    wait_for_creation(&app, is_confirming).await?;
    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert!(status.receive_address.starts_with("txch1"));
    let derivations = app.get_derivations(derivations()).await?.derivations;
    assert_eq!(derivations[0].address, status.receive_address);
    expect_error(app.delete_wallet(delete()).await, "still being created")?;
    expect_error(
        app.cancel_vault_operation(CancelVaultOperation {
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: true,
        })
        .await,
        "isn't waiting to be created",
    )?;

    // The recovery words are enough to find it.
    let found = app
        .find_vaults(FindVaults {
            query: mnemonic(2).to_string(),
            time_limit: None,
        })
        .await?
        .vaults;
    assert_eq!(found.len(), 1);

    bury(&app).await?;
    wait_for_creation(&app, |info| info.is_none()).await?;
    let vault = app.get_vault(GetVault {}).await?.vault;
    assert_eq!(vault.vault_id, found[0].vault_id);
    assert_eq!(vault.state, VaultState::Active);

    app.login(Login { fingerprint: payer }).await?;
    wait_until_confirmed(&app, 1000 - 100 - 1).await?;
    app.delete_wallet(delete()).await?;

    Ok(())
}

/// Whatever happens before the transaction is in a block, opening the vault again submits it. Until
/// then, the coins that pay for it are left alone.
#[tokio::test]
async fn test_creation_continues_once_the_vault_is_opened() -> Result<()> {
    let mut app = connected_app().await?;
    let (payer, coins) = add_payer(&mut app, &[1000, 300]).await?;

    let fingerprint = {
        let mut sage = app.sage.write().await;
        let created = sage.create_vault(request()).await?;
        sage.login(Login { fingerprint: payer }).await?;
        created.fingerprint.expect("the vault was created")
    };

    let free = selectable_balance(&app).await?;
    let held = coins
        .iter()
        .find(|coin| Amount::u64(1300 - coin.amount) == free)
        .expect("one of the coins is held");
    let send = app
        .send_xch(SendXch {
            address: Address::new(Bytes32::default(), "txch".to_string()).encode()?,
            amount: Amount::u64(10),
            fee: Amount::u64(0),
            fee_per_cost: None,
            deduct_fee: false,
            coin_ids: Some(vec![hex::encode(held.coin_id())]),
            memos: Vec::new(),
            clawback: None,
            confirmed_handles: Vec::new(),
            auto_submit: true,
        })
        .await;
    expect_error(send, "cannot be selected")?;

    app.login(Login { fingerprint }).await?;
    wait_for_creation(&app, is_confirming).await?;

    Ok(())
}

/// One of the coins that pay for the vault was already spent by another device, which the paying
/// wallet can't know unless it's synced. So nodes turn the vault down until something else pays.
#[tokio::test]
async fn test_raise_creation_fee() -> Result<()> {
    let mut app = connected_app().await?;
    let (payer, coins) = add_payer(&mut app, &[600, 500]).await?;

    let (_, mut sim) = create_unconfirmed(
        &app,
        CreateVault {
            fee: Amount::u64(700),
            ..request()
        },
    )
    .await?;
    let vault_id = app.get_vault(GetVault {}).await?.vault.vault_id;
    let payment = payment_coin(&app).await?;
    let other = coins
        .into_iter()
        .find(|coin| *coin != payment)
        .expect("both coins pay");
    spend_elsewhere(&mut sim, other)?;
    drop(sim);

    wait_for_creation(&app, |info| info.is_some_and(|info| info.error.is_some())).await?;

    let raise = |fee| RaiseVaultOperationFee {
        fee: Amount::u64(fee),
        fee_per_cost: None,
        auto_submit: true,
    };

    // What's left can't pay for that.
    assert!(app.raise_vault_operation_fee(raise(800)).await.is_err());

    // The paying wallet finds out about another coin once it's opened again.
    let vault = app.sage.read().await.config.global.fingerprint;
    let p2_puzzle_hash = StandardArgs::curry_tree_hash(payer_key().public_key()).into();
    app.sim.lock().await.new_coin(p2_puzzle_hash, 2000);
    app.login(Login { fingerprint: payer }).await?;
    wait_until_confirmed(&app, 2000).await?;
    app.login(Login {
        fingerprint: vault.expect("the vault is open"),
    })
    .await?;

    let raised = app.raise_vault_operation_fee(raise(800)).await?;
    assert_eq!(raised.fee, Amount::u64(800));

    wait_for_creation(&app, is_confirming).await?;
    let vault = app.get_vault(GetVault {}).await?.vault;
    assert_eq!(vault.vault_id, vault_id);
    assert_eq!(vault.operation.map(|info| info.fee), Some(raised.fee));
    assert!(is_spent(&app, payment.coin_id()).await);

    Ok(())
}

/// The vault can only be deleted once it's certain that it won't exist, and the coins are free
/// again after that.
#[tokio::test]
async fn test_cancel_vault_operation() -> Result<()> {
    let mut app = connected_app().await?;
    let (payer, coins) = add_payer(&mut app, &[20_000_600, 500]).await?;

    let (created, mut sim) = create_unconfirmed(
        &app,
        CreateVault {
            fee: Amount::u64(20_000_700),
            ..request()
        },
    )
    .await?;
    let payment = payment_coin(&app).await?;
    let other = coins
        .into_iter()
        .find(|coin| *coin != payment)
        .expect("both coins pay");
    spend_elsewhere(&mut sim, other)?;
    drop(sim);

    wait_for_creation(&app, |info| info.is_some_and(|info| info.error.is_some())).await?;

    let cancel = CancelVaultOperation {
        fee: Amount::u64(10),
        fee_per_cost: None,
        auto_submit: true,
    };
    app.cancel_vault_operation(cancel).await?;

    timeout(Duration::from_secs(30), async {
        while !is_spent(&app, payment.coin_id()).await {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;

    // It's in a block, but that could still be undone.
    let info = creation(&app).await?.expect("it isn't final");
    assert_eq!(info.state, VaultOperationState::Cancelling);
    let delete = DeleteWallet {
        fingerprint: created.fingerprint.expect("the vault was created"),
        delete_keys: false,
    };
    expect_error(app.delete_wallet(delete).await, "still being created")?;

    bury(&app).await?;
    wait_for_creation(&app, |info| {
        info.is_some_and(|info| info.state == VaultOperationState::Failed)
    })
    .await?;
    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert_eq!(status.receive_address, "");

    app.login(Login { fingerprint: payer }).await?;
    wait_until_confirmed(&app, payment.amount - 10).await?;
    let network = app.sage.read().await.network().name.clone();
    expect_error(
        app.delete_database(DeleteDatabase {
            fingerprint: delete.fingerprint,
            network,
            shared: true,
        })
        .await,
        "no address yet",
    )?;
    expect_error(
        app.get_wallet_address(GetWalletAddress {
            fingerprint: delete.fingerprint,
            network_id: "testnet11".to_string(),
        })
        .await,
        "no address yet",
    )?;
    app.delete_wallet(delete).await?;

    Ok(())
}

/// Creates a vault that's never confirmed, since the simulator turns down whatever is signed. What
/// it paid leaves one million mojos of a coin.
async fn create_without_confirming() -> Result<TestApp> {
    let mut app = connected_app().await?;
    for network in &mut app.sage.write().await.network_list.networks {
        network.agg_sig_me = Some(Bytes32::new([9; 32]));
    }
    add_payer(&mut app, &[200_000_000, 150_000_000]).await?;
    app.create_vault(CreateVault {
        fee: Amount::u64(199_000_000),
        ..request()
    })
    .await?;
    Ok(app)
}

async fn operation(app: &TestApp) -> Result<VaultOperationRow> {
    let db = app.sage.read().await.wallet()?.db.clone();
    let row = db.vault_operations().await?.pop();
    Ok(row.expect("the vault is being created"))
}

/// Nodes only replace a transaction with one that spends all of the same coins.
fn spends_the_same(replaced: &SpendBundle, spend_bundle: &SpendBundle) -> bool {
    replaced.coin_spends.iter().all(|replaced| {
        spend_bundle
            .coin_spends
            .iter()
            .any(|spend| spend.coin == replaced.coin)
    })
}

/// Giving up can't replace the creation, so it doesn't have to pay more. But giving up again has to
/// pay more than the first time.
#[tokio::test]
async fn test_cancel_creation_twice() -> Result<()> {
    let app = create_without_confirming().await?;
    let cancel = |fee, fee_per_cost, auto_submit| CancelVaultOperation {
        fee: Amount::u64(fee),
        fee_per_cost,
        auto_submit,
    };

    let first = app.cancel_vault_operation(cancel(10, None, true)).await?;
    assert_eq!(first.fee, Amount::u64(10));
    let first = operation(&app).await?.cancel_spend_bundle;

    expect_error(
        app.cancel_vault_operation(cancel(10_000_009, None, false))
            .await,
        "at least 10000010 mojos",
    )?;
    let quote = app
        .cancel_vault_operation(cancel(0, Some(0.0), false))
        .await?;
    assert_eq!(quote.fee, Amount::u64(10_000_010));
    let second = app
        .cancel_vault_operation(cancel(10_000_010, None, true))
        .await?;
    assert_eq!(second.fee, quote.fee);
    let second = operation(&app).await?.cancel_spend_bundle;
    assert!(spends_the_same(
        &first.expect("it's cancelled"),
        &second.expect("it's cancelled")
    ));

    Ok(())
}

/// Another coin makes the transaction cost more, so it has to pay more than the usual increase.
#[tokio::test]
async fn test_raise_creation_fee_with_another_coin() -> Result<()> {
    let app = create_without_confirming().await?;
    let before = operation(&app).await?.operation.spend_bundle;
    let raise = |fee, fee_per_cost, auto_submit| RaiseVaultOperationFee {
        fee: Amount::u64(fee),
        fee_per_cost,
        auto_submit,
    };

    let quote = app
        .raise_vault_operation_fee(raise(0, Some(0.0), false))
        .await?
        .fee
        .to_u64()
        .expect("it fits");
    assert!(quote > 209_000_000, "{quote}");

    for fee in [199_500_000, 209_000_000, quote - 1] {
        expect_error(
            app.raise_vault_operation_fee(raise(fee, None, false)).await,
            &format!("at least {quote} mojos"),
        )?;
    }

    let raised = app
        .raise_vault_operation_fee(raise(quote, None, true))
        .await?;
    assert_eq!(raised.fee, Amount::u64(quote));
    let after = operation(&app).await?.operation.spend_bundle;
    assert!(spends_the_same(&before, &after));
    assert!(after.coin_spends.len() > before.coin_spends.len());

    Ok(())
}

/// Wallets lend a vault their words, but never their own key, which would become public.
#[tokio::test]
async fn test_create_vaults_with_wallet_keys() -> Result<()> {
    let mut app = connected_app().await?;
    let (payer, _) = add_payer(&mut app, &[1000, 1000]).await?;

    let mut public_keys = Vec::new();

    for (name, balance) in [("First", 1999), ("Second", 1998)] {
        app.sim.lock().await.create_block();
        app.create_vault(CreateVault {
            name: name.to_string(),
            custody_keys: vec![NewVaultKey::Wallet { fingerprint: payer }, NewVaultKey::New],
            custody_threshold: 2,
            ..request()
        })
        .await?;
        wait_for_creation(&app, is_confirming).await?;

        wait_for(&app, |info| info.setup.is_some()).await?;
        let setup = app.get_vault(GetVault {}).await?.vault.setup;
        let custody = setup.expect("the setup is known").custody;
        assert!(custody.can_sign);
        public_keys.extend(custody.keys.into_iter().map(|key| key.key));

        app.login(Login { fingerprint: payer }).await?;
        wait_until_confirmed(&app, balance).await?;
    }

    public_keys.sort();
    public_keys.dedup();
    assert_eq!(public_keys.len(), 4);
    let wallet_key = hex::encode(secret_key(PAYER).public_key().to_bytes());
    assert!(!public_keys.iter().any(|key| key.ends_with(&wallet_key)));

    Ok(())
}

#[tokio::test]
async fn test_refuse_to_create_vault() -> Result<()> {
    let mut app = connected_app().await?;

    expect_error(app.create_vault(request()).await, "can pay")?;
    let (payer, _) = add_payer(&mut app, &[1000]).await?;

    // Its words would give away the wallet's key.
    let own_words = CreateVault {
        recovery_keys: vec![mnemonic(PAYER).to_string()],
        ..request()
    };
    expect_error(app.create_vault(own_words).await, "wallet")?;

    let short_words = CreateVault {
        recovery_keys: vec![Mnemonic::from_entropy(&[7; 16])?.to_string()],
        ..request()
    };
    expect_error(app.create_vault(short_words).await, "24")?;

    let short_wait = CreateVault {
        recovery_wait: 3599,
        ..request()
    };
    expect_error(app.create_vault(short_wait).await, "hour")?;

    let unknown_payer = CreateVault {
        payer: Some(payer.wrapping_add(1)),
        ..request()
    };
    expect_error(app.create_vault(unknown_payer).await, "pay")?;

    for (custody_threshold, recovery_threshold) in [(0, 1), (2, 1), (1, 0), (1, 2)] {
        let thresholds = CreateVault {
            custody_threshold,
            recovery_threshold,
            ..request()
        };
        assert!(app.create_vault(thresholds).await.is_err());
    }

    let repeated = CreateVault {
        recovery_keys: vec![mnemonic(2).to_string(); 2],
        ..request()
    };
    assert!(app.create_vault(repeated).await.is_err());

    let expensive = CreateVault {
        fee: Amount::u64(1000),
        ..request()
    };
    assert!(app.create_vault(expensive).await.is_err());

    // None of that left anything behind.
    assert_eq!(app.get_wallets(GetWallets {}).await?.wallets.len(), 1);
    assert_eq!(app.get_keys(GetKeys {}).await?.keys.len(), 1);
    assert_eq!(selectable_balance(&app).await?, Amount::u64(1000));

    Ok(())
}
