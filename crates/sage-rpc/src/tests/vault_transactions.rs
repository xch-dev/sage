//! What a vault submitted can be confirmed until it expires, whatever happens to it in the
//! meantime. So Sage doesn't forget about it.

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::{LineageProof, Memos, Proof, singleton::SingletonSolution},
    clvm_traits::clvm_quote,
    clvmr::NodePtr,
    driver::{Layer, SingletonLayer},
    utils::Address,
};
use sage_api::{
    Amount, DeleteDatabase, DeleteWallet, GetPendingTransactions, GetSyncStatus, Resync, SendXch,
    SignCoinSpends, SpendBundleJson, wallet_connect,
};
use sage_database::VaultConfig;
use sage_wallet::{SyncEvent, VAULT_MESSAGE_MODE, vault_p2_puzzle_hash};
use tokio::time::{sleep, timeout};

use super::{
    vaults::{
        WAIT, connected_app, create_vault, import, mnemonic, secret_key, vault_id,
        wait_until_confirmed,
    },
    *,
};

const TARGET: Bytes32 = Bytes32::new([1; 32]);

/// An app with an open vault that has two coins of 1000.
pub async fn setup() -> Result<(TestApp, u32, [Coin; 2])> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;
    let address = vault_p2_puzzle_hash(launcher_id, 0);

    let coins = {
        let mut sim = app.sim.lock().await;
        [sim.new_coin(address, 1000), sim.new_coin(address, 1000)]
    };

    let fingerprint = app
        .import_vault(import(vault_id(launcher_id), Some(mnemonic(1))))
        .await?
        .fingerprint;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    Ok((app, fingerprint, coins))
}

/// Pays with a coin, and returns what was signed.
pub async fn pay(app: &TestApp, coin: Coin, auto_submit: bool) -> Result<SpendBundleJson> {
    let address = Address::new(TARGET, "txch".to_string()).encode()?;
    pay_to(app, coin, address, auto_submit).await
}

async fn pay_to(
    app: &TestApp,
    coin: Coin,
    address: String,
    auto_submit: bool,
) -> Result<SpendBundleJson> {
    let made = app
        .send_xch(SendXch {
            address,
            amount: Amount::u64(1000),
            fee: Amount::u64(0),
            fee_per_cost: None,
            deduct_fee: false,
            coin_ids: Some(vec![hex::encode(coin.coin_id())]),
            memos: Vec::new(),
            clawback: None,
            confirmed_handles: Vec::new(),
            auto_submit: false,
        })
        .await?;

    Ok(app
        .sign_coin_spends(SignCoinSpends {
            coin_spends: made.coin_spends,
            aggregated_signature: None,
            auto_submit,
            partial: false,
        })
        .await?
        .spend_bundle)
}

/// Submits something the way that a connected app does, and returns the status.
pub async fn submit_from_app(app: &TestApp, signed: SpendBundleJson) -> Result<u8> {
    Ok(app
        .sage
        .read()
        .await
        .send_transaction_immediately(wallet_connect::SendTransactionImmediately {
            spend_bundle: wallet_connect::SpendBundle {
                coin_spends: signed
                    .coin_spends
                    .into_iter()
                    .map(|spend| wallet_connect::CoinSpend {
                        coin: wallet_connect::Coin {
                            parent_coin_info: spend.coin.parent_coin_info,
                            puzzle_hash: spend.coin.puzzle_hash,
                            amount: spend.coin.amount,
                        },
                        puzzle_reveal: spend.puzzle_reveal,
                        solution: spend.solution,
                    })
                    .collect(),
                aggregated_signature: signed.aggregated_signature,
            },
        })
        .await?
        .status)
}

async fn selectable_balance(app: &TestApp) -> Result<Amount> {
    Ok(app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance)
}

async fn pending_count(app: &TestApp) -> Result<usize> {
    Ok(app
        .get_pending_transactions(GetPendingTransactions {})
        .await?
        .transactions
        .len())
}

async fn paid_count(app: &TestApp) -> usize {
    app.sim.lock().await.unspent_coins(TARGET, false).len()
}

/// Resyncing starts over with what's on chain, which doesn't have the payment yet.
#[tokio::test]
async fn test_resync_keeps_submitted_transactions() -> Result<()> {
    let (app, fingerprint, coins) = setup().await?;
    pay(&app, coins[0], true).await?;
    assert_eq!(pending_count(&app).await?, 1);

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

    timeout(Duration::from_secs(30), async {
        while paid_count(&app).await == 0 {
            // Both of its coins are never free at once, so it can't be paid again by accident.
            let balance = selectable_balance(&app).await?;
            assert!(
                [0, 1000].map(Amount::u64).contains(&balance),
                "{balance:?} can be spent"
            );
            sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    wait_until_confirmed(&app, 1000).await?;
    assert_eq!(paid_count(&app).await, 1);

    Ok(())
}

/// An app can submit what the vault signed for it, and be told that it failed. It can still be
/// confirmed after that.
#[tokio::test]
async fn test_app_submission_is_kept_after_it_was_turned_down() -> Result<()> {
    use super::recipients::{pending_handle_count, store_handle, stored_handle, wallet_pool};

    let (app, fingerprint, coins) = setup().await?;
    let pool = wallet_pool(&app, fingerprint).await?;
    store_handle(&app, "alice", TARGET, |_| {}).await?;
    let signed = pay_to(&app, coins[0], "@alice".to_string(), false).await?;
    assert_eq!(pending_handle_count(&pool).await?, 1);

    // The app could submit it at any time, so its coin isn't used for anything else.
    assert_eq!(selectable_balance(&app).await?, Amount::u64(1000));
    assert_eq!(pending_count(&app).await?, 0);

    // The vault moves on first, so the peer turns it down.
    pay(&app, coins[1], true).await?;
    wait_until_confirmed(&app, 0).await?;

    assert_eq!(submit_from_app(&app, signed).await?, 3);
    assert_eq!(pending_count(&app).await?, 1);
    assert_eq!(pending_handle_count(&pool).await?, 0);
    assert_eq!(
        stored_handle(&app, "alice").await?.last_sent_puzzle_hash,
        Some(TARGET)
    );
    assert_eq!(selectable_balance(&app).await?, Amount::u64(0));

    // Sage submits it again with the vault's newest coin.
    wait_until_confirmed(&app, 0).await?;
    assert_eq!(paid_count(&app).await, 2);

    Ok(())
}

/// If the vault was imported again, it wouldn't know about the payment.
#[tokio::test]
async fn test_vault_cant_be_deleted_with_a_pending_transaction() -> Result<()> {
    let (app, fingerprint, coins) = setup().await?;
    pay(&app, coins[0], true).await?;

    let delete_wallet = || DeleteWallet {
        fingerprint,
        delete_keys: false,
    };
    let delete_database = DeleteDatabase {
        fingerprint,
        network: "testnet11".to_string(),
        shared: false,
    };

    let mut sage = app.sage.write().await;
    let error = sage.delete_wallet(delete_wallet()).await.unwrap_err();
    assert!(error.to_string().contains("could still be confirmed"));
    let error = sage.delete_database(delete_database).await.unwrap_err();
    assert!(error.to_string().contains("could still be confirmed"));
    drop(sage);

    wait_until_confirmed(&app, 1000).await?;
    app.sage
        .write()
        .await
        .delete_wallet(delete_wallet())
        .await?;

    Ok(())
}

/// Anyone can make up a spend that looks like the vault's. If a connected app submits one, it can't
/// keep the vault's coins from being used.
#[tokio::test]
async fn test_app_cant_hold_coins_with_a_made_up_vault() -> Result<()> {
    let (app, _, coins) = setup().await?;
    let launcher_id = app
        .sage
        .read()
        .await
        .wallet()?
        .kind
        .launcher_id()
        .expect("a vault");
    assert_eq!(selectable_balance(&app).await?, Amount::u64(2000));

    let mut ctx = SpendContext::new();
    let mut conditions = Conditions::new()
        .create_coin(Bytes32::new([8; 32]), 1, Memos::None)
        .assert_before_seconds_absolute(u64::MAX);

    for coin in &coins {
        let coin_id = ctx.alloc(&coin.coin_id())?;
        conditions = conditions.send_message(VAULT_MESSAGE_MODE, vec![1; 32].into(), vec![coin_id]);
    }

    let inner_puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let layer = SingletonLayer::new(launcher_id, inner_puzzle);
    let puzzle = layer.construct_puzzle(&mut ctx)?;
    let made_up = Coin::new(Bytes32::new([7; 32]), ctx.tree_hash(puzzle).into(), 1);
    let solution = layer.construct_solution(
        &mut ctx,
        SingletonSolution {
            lineage_proof: Proof::Lineage(LineageProof {
                parent_parent_coin_info: Bytes32::default(),
                parent_inner_puzzle_hash: Bytes32::default(),
                parent_amount: 1,
            }),
            amount: 1,
            inner_solution: NodePtr::NIL,
        },
    )?;
    ctx.spend(made_up, Spend::new(puzzle, solution))?;

    submit_from_app(
        &app,
        SpendBundleJson {
            coin_spends: ctx.take().iter().map(json_spend).collect(),
            aggregated_signature: hex::encode(Signature::default().to_bytes()),
        },
    )
    .await?;

    assert_eq!(selectable_balance(&app).await?, Amount::u64(2000));
    assert_eq!(pending_count(&app).await?, 0);
    pay(&app, coins[0], true).await?;

    Ok(())
}
