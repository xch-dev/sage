//! Offers that ask for an NFT or option have to ask for the NFT or option itself.

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::{
        Memos,
        nft::NftMetadata,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    driver::{Launcher, NftMint, SettlementLayer, encode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    test::BlsPair,
    types::{payment_assertion, tree_hash_notarized_payment},
    utils::Address,
};
use sage_api::{Amount, GetSyncStatus, Login};

use super::{
    TestApp,
    options::{Seller, import, take, view},
};

async fn assert_refused(app: &TestApp, offer: &str, reason: &str) {
    for result in [
        view(app, offer).await.map(|_| ()),
        import(app, offer).await,
        take(app, offer).await,
    ] {
        let error = result.expect_err("the offer was accepted").to_string();
        assert!(error.contains(reason), "{error}");
    }
}

/// Offers 100 mojos for the payments of a settlement coin with this puzzle.
async fn offer_for(
    app: &TestApp,
    seller: &Seller,
    ctx: &mut SpendContext,
    puzzle: NodePtr,
    groups: &[&[u64]],
) -> Result<String> {
    let own = seller.puzzle_hash();
    let coin = app.sim.lock().await.new_coin(own, 100);
    let hint = ctx.hint(own)?;
    let puzzle_hash = ctx.tree_hash(puzzle).into();
    let mut offered =
        Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 100, Memos::None);
    let mut notarized = Vec::new();
    for (index, amounts) in groups.iter().enumerate() {
        let payments = amounts
            .iter()
            .map(|&amount| Payment::new(own, amount, hint))
            .collect();
        let nonce = if index == 0 {
            Offer::nonce(vec![coin.coin_id()])
        } else {
            own
        };
        let payment = NotarizedPayment::new(nonce, payments);
        offered = offered.with(payment_assertion(
            puzzle_hash,
            tree_hash_notarized_payment(ctx, &payment),
        ));
        notarized.push(payment);
    }
    let solution = ctx.alloc(&SettlementPaymentsSolution::new(notarized))?;
    let requested = CoinSpend::new(
        Coin::new(Bytes32::default(), puzzle_hash, 0),
        ctx.serialize(&puzzle)?,
        ctx.serialize(&solution)?,
    );

    seller.layer().spend(ctx, coin, offered)?;
    let mut spend_bundle = seller.sign(ctx.take())?;
    spend_bundle.coin_spends.push(requested);

    Ok(encode_offer(&spend_bundle)?)
}

async fn check_refusals(
    app: &TestApp,
    seller: &Seller,
    ctx: &mut SpendContext,
    puzzle: NodePtr,
) -> Result<()> {
    for amounts in [&[2][..], &[1, 2], &[1, 1], &[]] {
        let offer = offer_for(app, seller, ctx, puzzle, &[amounts]).await?;
        assert_refused(
            app,
            &offer,
            &DriverError::UnsupportedSingletonPayment.to_string(),
        )
        .await;
    }
    // The SDK accepts each group individually. Sage still requires one payment in total.
    let offer = offer_for(app, seller, ctx, puzzle, &[&[1], &[1]]).await?;
    assert_refused(app, &offer, "The offer doesn't ask for NFT or option").await;
    Ok(())
}

#[tokio::test]
async fn offers_for_xch_from_an_nft_are_refused() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    let puzzle_hash = Address::decode(&address)?.puzzle_hash;
    let seller = Seller(BlsPair::new(1000));

    let coin = app.sim.lock().await.new_coin(seller.puzzle_hash(), 1);
    let mut ctx = SpendContext::new();
    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let mint = NftMint::new(metadata, puzzle_hash, 0, None);
    let (mint_nft, nft) = Launcher::new(coin.coin_id(), 1).mint_nft(&mut ctx, &mint)?;
    seller.layer().spend(&mut ctx, coin, mint_nft)?;
    let spend_bundle = seller.sign(ctx.take())?;
    app.sim.lock().await.new_transaction(spend_bundle)?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_puzzles().await;

    let mut ctx = SpendContext::new();
    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let info = NftInfo {
        metadata,
        p2_puzzle_hash: SETTLEMENT_PAYMENT_HASH.into(),
        ..nft.info
    };
    let puzzle = info
        .into_layers(SettlementLayer)
        .construct_puzzle(&mut ctx)?;

    check_refusals(&app, &seller, &mut ctx, puzzle).await?;

    // The NFT itself can still be bought.
    let offer = offer_for(&app, &seller, &mut ctx, puzzle, &[&[1]]).await?;
    assert_eq!(view(&app, &offer).await?.taker[0].amount, Amount::u64(1));
    take(&app, &offer).await?;
    app.wait_for_coins().await;

    let children = app.sim.lock().await.children(nft.coin.coin_id());
    assert_eq!(children.len(), 1);

    Ok(())
}

#[tokio::test]
async fn offers_for_xch_from_an_option_are_refused() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let seller = Seller(BlsPair::new(1000));
    let hash = |byte| Bytes32::new([byte; 32]);
    let settlement = SETTLEMENT_PAYMENT_HASH.into();

    let mut ctx = SpendContext::new();
    let puzzle = OptionInfo::new(hash(1), hash(2), hash(3), settlement)
        .into_layers(SettlementLayer)
        .construct_puzzle(&mut ctx)?;

    check_refusals(&app, &seller, &mut ctx, puzzle).await?;

    Ok(())
}
