//! The endpoints behind the `WalletConnect` commands.

use std::time::Duration;

use anyhow::{Result, bail};
use chia_wallet_sdk::{
    chia::puzzle_types::{
        Memos,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::clvm_quote,
    clvm_utils::ToTreeHash,
    clvmr::NodePtr,
    driver::ClawbackV2,
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::{payment_assertion, tree_hash_notarized_payment},
};
use sage::rust_spend;
use sage_api::{
    Amount, BulkMintNfts, CreateDid, GetCats, GetDids, GetSyncStatus, ImportWatchWallet, IssueCat,
    Login, MakeOffer, OfferAmount, OutputPurpose, SendXch, ViewCoinSpends,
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
    // Anyone could have the settlement coin pay somebody else instead.
    assert_eq!(last.outputs[0].purpose, Some(OutputPurpose::Trade));

    Ok(())
}

/// The wallet only signs for what its own coins do. If they pay a coin that could do something else
/// than what's shown, it isn't certain that anything comes back.
#[tokio::test]
async fn requests_only_show_what_is_certain() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let wallet = app.sage.read().await.wallet()?;
    let coin = wallet
        .db
        .selectable_xch_coins()
        .await?
        .pop()
        .expect("a coin");
    let address = coin.puzzle_hash;
    let key = wallet.db.public_key(address).await?.expect("a key");

    let mut ctx = SpendContext::new();
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let back = Conditions::new().create_coin(address, 1000, Memos::None);
    let payment = NotarizedPayment::new(
        Bytes32::default(),
        vec![Payment::new(address, 1000, Memos::None)],
    );
    let hash = tree_hash_notarized_payment(&ctx, &payment);
    let insists = payment_assertion(settlement, hash);

    // This does whatever its solution says.
    let open_puzzle = ctx.alloc(&1)?;
    let open_solution = ctx.alloc(&back)?;
    let quoted = ctx.alloc(&clvm_quote!(back.clone()))?;
    let paid = ctx.alloc(&SettlementPaymentsSolution::new(vec![payment]))?;
    let settle = SettlementLayer.construct_puzzle(&mut ctx)?;

    for (name, between, conditions, is_certain) in [
        (
            "open",
            Spend::new(open_puzzle, open_solution),
            Conditions::new(),
            false,
        ),
        (
            "quoted",
            Spend::new(quoted, NodePtr::NIL),
            Conditions::new(),
            true,
        ),
        (
            "settlement",
            Spend::new(settle, paid),
            Conditions::new(),
            false,
        ),
        // The payment has to be made, but another coin could be the one that does.
        (
            "insisted on",
            Spend::new(settle, paid),
            Conditions::new().with(insists),
            false,
        ),
    ] {
        let puzzle_hash = ctx.tree_hash(between.puzzle).into();
        StandardLayer::new(key).spend(
            &mut ctx,
            coin,
            conditions.create_coin(puzzle_hash, 1000, Memos::None),
        )?;
        ctx.spend(Coin::new(coin.coin_id(), puzzle_hash, 1000), between)?;
        assert_certain(&app, name, ctx.take(), is_certain).await?;
    }

    // The wallet would sign a puzzle here that goes by its solution as well.
    let spend = StandardLayer::new(key)
        .delegated_inner_spend(&mut ctx, Spend::new(open_puzzle, open_solution))?;
    ctx.spend(coin, spend)?;
    let open = ctx.take();
    assert_certain(&app, "signature", open.clone(), false).await?;

    // Only one of these spends can happen.
    StandardLayer::new(key).spend(&mut ctx, coin, back)?;
    let decided = ctx.take();
    assert_certain(&app, "signed", decided.clone(), true).await?;
    assert_certain(&app, "twice", [open, decided].concat(), false).await?;

    // Its own coin is only there if the one that it comes from does what's shown.
    for (name, puzzle, solution, is_certain) in [
        ("after an open coin", open_puzzle, true, false),
        ("after a quoted coin", quoted, false, true),
    ] {
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let solution = if solution {
            open_solution
        } else {
            NodePtr::NIL
        };
        StandardLayer::new(key).spend(
            &mut ctx,
            coin,
            Conditions::new().create_coin(puzzle_hash, 1000, Memos::None),
        )?;
        let between = Coin::new(coin.coin_id(), puzzle_hash, 1000);
        ctx.spend(between, Spend::new(puzzle, solution))?;
        StandardLayer::new(key).spend(
            &mut ctx,
            Coin::new(between.coin_id(), address, 1000),
            Conditions::new().create_coin(address, 1000, Memos::None),
        )?;
        assert_certain(&app, name, ctx.take(), is_certain).await?;
    }

    // The wallet knows the address of a coin that somebody sent it with a take-back, which can be
    // paid again. Until then, only the sender can spend it, and could do so in another way.
    let bob = StandardLayer::new(SecretKey::from_seed(&[5; 32]).public_key());
    let sender = bob.tree_hash().into();

    for (name, seconds) in [("sender", 9_999_999_999), ("receiver", 1)] {
        let clawback = ClawbackV2::new(sender, address, seconds, 1000, false);
        let mut tx = wallet.db.tx().await?;
        tx.insert_clawback_p2_puzzle(clawback).await?;
        tx.commit().await?;

        let puzzle_hash = clawback.tree_hash().into();
        let owner = if name == "sender" {
            bob
        } else {
            StandardLayer::new(key)
        };
        let conditions = Conditions::new().create_coin(address, 1000, Memos::None);
        let inner = owner.spend_with_conditions(&mut ctx, conditions)?;
        let between = if name == "sender" {
            clawback.sender_spend(&mut ctx, inner)?
        } else {
            clawback.receiver_spend(&mut ctx, inner)?
        };
        StandardLayer::new(key).spend(
            &mut ctx,
            coin,
            Conditions::new().create_coin(puzzle_hash, 1000, Memos::None),
        )?;
        ctx.spend(Coin::new(coin.coin_id(), puzzle_hash, 1000), between)?;
        assert_certain(&app, name, ctx.take(), false).await?;

        // It's up to the wallet once it has the coin.
        let received = Coin::new(Bytes32::new([3; 32]), puzzle_hash, 1000);
        ctx.spend(received, between)?;
        assert_certain(&app, name, ctx.take(), name == "receiver").await?;
    }

    Ok(())
}

async fn assert_certain(
    app: &TestApp,
    name: &str,
    coin_spends: Vec<CoinSpend>,
    is_certain: bool,
) -> Result<()> {
    let last = coin_spends.last().expect("a spend").coin.coin_id();
    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: coin_spends.iter().map(json_spend).collect(),
            for_signing: true,
        })
        .await?
        .summary;
    let input = summary
        .inputs
        .iter()
        .find(|input| input.coin_id == hex::encode(last))
        .expect("the last coin");
    let expected = (!is_certain).then_some(OutputPurpose::Trade);

    assert!(input.asset.is_some(), "{name}");
    assert_eq!(input.outputs[0].receiving, is_certain, "{name}");
    assert_eq!(input.outputs[0].purpose, expected, "{name}");

    Ok(())
}
