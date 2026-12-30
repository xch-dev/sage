//! The endpoints behind the `WalletConnect` commands.

use std::time::Duration;

use anyhow::{Result, bail};
use sage_api::{
    Amount, BulkMintNfts, CreateDid, GetCats, GetDids, GetSyncStatus, ImportWatchWallet, IssueCat,
    Login, MakeOffer, OfferAmount, SendXch,
    wallet_connect::{AssetCoinType, GetAssetBalance, GetAssetBalanceResponse, GetAssetCoins},
};
use tokio::time::sleep;

use super::TestApp;

pub(super) async fn balance(
    app: &TestApp,
    kind: Option<AssetCoinType>,
    asset_id: Option<String>,
) -> Result<GetAssetBalanceResponse> {
    let sage = app.sage.read().await;
    Ok(sage
        .get_asset_balance(GetAssetBalance { kind, asset_id })
        .await?)
}

pub(super) fn assert_balance(
    balance: &GetAssetBalanceResponse,
    confirmed: u64,
    spendable: u64,
    spendable_coin_count: u32,
) {
    assert_eq!(balance.confirmed.to_u64(), Some(confirmed));
    assert_eq!(balance.spendable.to_u64(), Some(spendable));
    assert_eq!(balance.spendable_coin_count, spendable_coin_count);
}

#[tokio::test]
async fn asset_balance_counts_every_coin() -> Result<()> {
    let mut app = TestApp::new().await?;

    // More coins than a page of get_asset_coins, which the balance used to be added up from.
    let alice = app.setup_bls_coins(&[100; 25]).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let page = app
        .sage
        .read()
        .await
        .get_asset_coins(GetAssetCoins {
            kind: None,
            asset_id: None,
            included_locked: Some(true),
            offset: None,
            limit: None,
        })
        .await?;
    assert!(page.len() < 25);

    assert_balance(&balance(&app, None, None).await?, 2_500, 2_500, 25);

    Ok(())
}

#[tokio::test]
async fn asset_balance_leaves_offered_coins_out_of_spendable() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(10_000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    app.issue_cat(IssueCat {
        name: "Balance".to_string(),
        ticker: "BAL".to_string(),
        amount: Amount::u64(1_000),
        revocable: false,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let cat_id = app.get_cats(GetCats {}).await?.cats[0]
        .asset_id
        .clone()
        .expect("the CAT has an asset id");
    let cat = || (Some(AssetCoinType::Cat), Some(cat_id.clone()));

    assert_balance(&balance(&app, None, None).await?, 9_000, 9_000, 1);
    let (kind, asset_id) = cat();
    assert_balance(&balance(&app, kind, asset_id).await?, 1_000, 1_000, 1);

    // The wallet has a single CAT coin, so offering part of it locks all of it.
    app.make_offer(MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![OfferAmount {
            asset_id: None,
            hidden_puzzle_hash: None,
            amount: Amount::u64(1),
        }],
        offered_assets: vec![OfferAmount {
            asset_id: Some(cat_id.clone()),
            hidden_puzzle_hash: None,
            amount: Amount::u64(300),
        }],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        auto_import: true,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
        never_expires: None,
        reserve_coins: None,
    })
    .await?;

    let (kind, asset_id) = cat();
    assert_balance(&balance(&app, kind, asset_id).await?, 1_000, 0, 0);
    assert_balance(&balance(&app, None, None).await?, 9_000, 9_000, 1);

    Ok(())
}

#[tokio::test]
async fn asset_balance_leaves_pending_coins_out_of_spendable() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1_000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    // Sending to itself, the wallet owns both the payment and the change, but can't select
    // either until the transaction confirms. The fee makes the outputs differ from the input, so
    // the confirmed total shows it counts the coins being created, not the one being spent.
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    app.send_xch(SendXch {
        confirmed_handles: Vec::new(),
        address,
        amount: Amount::u64(600),
        fee: Amount::u64(100),
        memos: Vec::new(),
        clawback: None,
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    })
    .await?;
    assert_balance(&balance(&app, None, None).await?, 900, 0, 0);

    app.wait_for_coins().await;
    assert_balance(&balance(&app, None, None).await?, 900, 900, 2);

    Ok(())
}

#[tokio::test]
async fn asset_balance_needs_an_asset_id_for_cats() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(0).await?;
    app.login(Login { fingerprint: alice }).await?;

    assert!(balance(&app, Some(AssetCoinType::Cat), None).await.is_err());
    assert_balance(
        &balance(&app, Some(AssetCoinType::Nft), None).await?,
        0,
        0,
        0,
    );

    Ok(())
}

#[tokio::test]
async fn asset_balance_rejects_malformed_cat_asset_ids() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(0).await?;
    app.login(Login { fingerprint: alice }).await?;

    assert!(
        balance(&app, Some(AssetCoinType::Cat), Some("not hex".to_string()))
            .await
            .is_err()
    );
    assert!(
        balance(&app, Some(AssetCoinType::Cat), Some("ab".to_string()))
            .await
            .is_err()
    );

    Ok(())
}

#[tokio::test]
async fn asset_balance_finds_dids_and_nfts_by_id() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1_000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    app.create_did(CreateDid {
        name: "Alice".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let nft_id = app
        .bulk_mint_nfts(serde_json::from_value::<BulkMintNfts>(serde_json::json!({
            "mints": [{}],
            "did_id": did_id,
            "fee": 0,
            "auto_submit": true,
        }))?)
        .await?
        .nft_ids
        .remove(0);
    app.wait_for_coins().await;

    let did = || Some(did_id.clone());
    let nft = || Some(nft_id.clone());

    // Each singleton is a single coin of one mojo.
    assert_balance(
        &balance(&app, Some(AssetCoinType::Did), None).await?,
        1,
        1,
        1,
    );
    assert_balance(
        &balance(&app, Some(AssetCoinType::Did), did()).await?,
        1,
        1,
        1,
    );
    assert_balance(
        &balance(&app, Some(AssetCoinType::Nft), None).await?,
        1,
        1,
        1,
    );
    assert_balance(
        &balance(&app, Some(AssetCoinType::Nft), nft()).await?,
        1,
        1,
        1,
    );

    // An ID is only read as the type it's given as.
    assert!(
        balance(&app, Some(AssetCoinType::Did), nft())
            .await
            .is_err()
    );
    assert!(
        balance(&app, Some(AssetCoinType::Nft), did())
            .await
            .is_err()
    );

    Ok(())
}

#[tokio::test]
async fn asset_balance_shows_nothing_spendable_for_watch_wallets() -> Result<()> {
    let mut app = TestApp::new().await?;

    app.setup_bls(1_000).await?;
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    app.import_watch_wallet(ImportWatchWallet {
        name: "Watch".to_string(),
        addresses: vec![address],
        login: true,
        emoji: None,
    })
    .await?;

    // The watch wallet sees the coin and can select it in its own views, but can't sign for it,
    // so a dapp is told it owns the coin and can't spend it.
    let mut synced = false;

    for _ in 0..300 {
        while app.events.try_recv().is_ok() {}

        if app
            .get_sync_status(GetSyncStatus {})
            .await?
            .selectable_balance
            .to_u64()
            == Some(1_000)
        {
            synced = true;
            break;
        }

        sleep(Duration::from_millis(100)).await;
    }

    if !synced {
        bail!("the watch wallet never saw its coin");
    }

    assert_balance(&balance(&app, None, None).await?, 1_000, 0, 0);

    Ok(())
}

#[tokio::test]
async fn asset_balance_tracks_the_open_vaults_custody_key() -> Result<()> {
    let (app, _, _) = super::vault_offers::setup().await?;
    assert_balance(&balance(&app, None, None).await?, 3_000, 3_000, 2);
    {
        let sage = app.sage.read().await;
        assert!(!sage.is_watch_only());
        sage.check_wallet_support("sign_coin_spends").await?;
    }

    // Removing the only custody key changes signing access without changing wallets.
    let key = super::vaults::secret_key(1).public_key().get_fingerprint();
    app.delete_key(super::vault_keys::delete(key)).await?;
    assert_balance(&balance(&app, None, None).await?, 3_000, 0, 0);
    let sage = app.sage.read().await;
    assert!(!sage.is_watch_only());
    assert!(sage.check_wallet_support("sign_coin_spends").await.is_err());
    Ok(())
}

#[tokio::test]
async fn asset_balance_shows_nothing_spendable_for_a_closed_vault() -> Result<()> {
    let (app, _, _) = super::vault_offers::setup().await?;
    super::vault_keys::disconnect(&app).await;
    let wallet = app.sage.read().await.wallet()?;
    let mut tx = wallet.db.tx().await?;
    let history = tx.vault_history(wallet.launcher_id()?).await?;
    let tip = history
        .current()
        .expect("the open vault has a current coin");
    let height = tip.created_height.expect("confirmed");
    tx.upsert_vault_coin(
        chia_wallet_sdk::prelude::CoinState::new(tip.coin, Some(height + 1), Some(height)),
        tip.inner_puzzle_hash,
    )
    .await?;
    tx.set_vault_melted(tip.coin.coin_id(), true).await?;
    tx.commit().await?;
    assert_balance(&balance(&app, None, None).await?, 3_000, 0, 0);
    Ok(())
}
