//! The endpoints behind the `WalletConnect` commands.

use std::time::Duration;

use anyhow::{Result, bail};
use chia_wallet_sdk::{
    chia::puzzle_types::{
        Memos,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::clvm_quote,
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
};
use sage::rust_spend;
use sage_api::{
    Amount, BulkMintNfts, CreateDid, GetCats, GetDids, GetSyncStatus, ImportWatchWallet, IssueCat,
    Login, MakeOffer, OfferAmount, SendXch, ViewCoinSpends,
    wallet_connect::{AssetCoinType, GetAssetBalance, GetAssetBalanceResponse, GetAssetCoins},
};
use tokio::time::sleep;

use super::{TestApp, json_spend};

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
        never_expires: None,
        auto_import: true,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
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

/// What the wallet pays is listed no matter which coins it goes through, and how many.
#[tokio::test]
async fn requests_show_coins_in_between() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let recipient = Bytes32::new([9; 32]);
    let encode = |puzzle_hash| Address::new(puzzle_hash, "txch".to_string()).encode();

    let mut coin_spends = app
        .send_xch(SendXch {
            confirmed_handles: Vec::new(),
            address: encode(settlement)?,
            amount: Amount::u64(900),
            fee: Amount::u64(0),
            fee_per_cost: None,
            deduct_fee: false,
            memos: vec![],
            clawback: None,
            auto_submit: false,
            coin_ids: None,
        })
        .await?
        .coin_spends
        .into_iter()
        .map(rust_spend)
        .collect::<sage::Result<Vec<_>>>()?;

    // Each of these coins pays the next one, and only the last one pays the recipient.
    let mut ctx = SpendContext::new();
    let mut quoted = |puzzle_hash| -> Result<_> {
        let puzzle = ctx.alloc(&clvm_quote!(Conditions::new().create_coin(
            puzzle_hash,
            900,
            Memos::None
        )))?;
        Ok((ctx.serialize(&puzzle)?, ctx.tree_hash(puzzle).into()))
    };
    let (last_puzzle, last_hash): (_, Bytes32) = quoted(recipient)?;
    let (first_puzzle, first_hash): (_, Bytes32) = quoted(last_hash)?;

    let paid = Coin::new(coin_spends[0].coin.coin_id(), settlement, 900);
    let first = Coin::new(paid.coin_id(), first_hash, 900);
    let last = Coin::new(first.coin_id(), last_hash, 900);

    coin_spends.push(SettlementLayer.construct_coin_spend(
        &mut ctx,
        paid,
        SettlementPaymentsSolution::new(vec![NotarizedPayment::new(
            Bytes32::default(),
            vec![Payment::new(first_hash, 900, Memos::None)],
        )]),
    )?);
    coin_spends.push(CoinSpend::new(first, first_puzzle, Program::default()));
    coin_spends.push(CoinSpend::new(last, last_puzzle, Program::default()));

    // The order that a request lists them in doesn't matter.
    coin_spends.reverse();

    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: coin_spends.iter().map(json_spend).collect(),
            for_signing: true,
        })
        .await?
        .summary;

    assert_eq!(summary.fee.to_u64(), Some(0));
    assert_eq!(summary.inputs.len(), 4);
    assert!(summary.inputs.iter().all(|input| input.asset.is_some()));

    let last = summary
        .inputs
        .iter()
        .find(|input| input.coin_id == hex::encode(last.coin_id()))
        .expect("the last coin");
    assert_eq!(last.outputs[0].address, encode(recipient)?);

    Ok(())
}
