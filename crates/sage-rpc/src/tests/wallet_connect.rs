//! The endpoints behind the `WalletConnect` commands.

use anyhow::Result;
use sage_api::{
    Amount, GetCats, GetSyncStatus, IssueCat, Login, MakeOffer, OfferAmount, SendXch,
    wallet_connect::{AssetCoinType, GetAssetBalance, GetAssetBalanceResponse, GetAssetCoins},
};

use super::TestApp;

async fn balance(
    app: &TestApp,
    kind: Option<AssetCoinType>,
    asset_id: Option<String>,
) -> Result<GetAssetBalanceResponse> {
    let sage = app.sage.read().await;
    Ok(sage
        .get_asset_balance(GetAssetBalance { kind, asset_id })
        .await?)
}

fn assert_balance(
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
    // either until the transaction confirms.
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    app.send_xch(SendXch {
        confirmed_handles: Vec::new(),
        address,
        amount: Amount::u64(600),
        fee: Amount::u64(0),
        memos: Vec::new(),
        clawback: None,
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    })
    .await?;
    assert_balance(&balance(&app, None, None).await?, 1_000, 0, 0);

    app.wait_for_coins().await;
    assert_balance(&balance(&app, None, None).await?, 1_000, 1_000, 2);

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
