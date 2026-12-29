//! Options that somebody else minted, and sells through an offer.

use std::slice::from_ref;

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::{
        EveProof, Memos, Proof,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    driver::{
        Launcher, OptionMetadata, OptionType, OptionUnderlying, SettlementLayer, SingletonInfo,
        encode_offer,
    },
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    test::{BlsPair, sign_transaction},
    types::payment_assertion,
    utils::Address,
};
use sage_api::{
    Amount, GetCats, GetOffers, GetOption, ImportOffer, IssueCat, Login, MakeOffer, OfferAmount,
    OfferSummary, TakeOffer, ViewOffer,
};

use super::TestApp;

const EXPIRATION: u64 = 1 << 40;

pub(super) struct Seller(pub(super) BlsPair);

/// How the CAT that an option holds is kept.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Backing {
    Locked,
    Unlocked,
    /// It's locked, but the seller can revoke it.
    Revocable,
}

impl Seller {
    pub(super) fn layer(&self) -> StandardLayer {
        StandardLayer::new(self.0.pk)
    }

    pub(super) fn puzzle_hash(&self) -> Bytes32 {
        self.layer().tree_hash().into()
    }

    pub(super) fn sign(&self, coin_spends: Vec<CoinSpend>) -> Result<SpendBundle> {
        let signature = sign_transaction(&coin_spends, from_ref(&self.0.sk))?;
        Ok(SpendBundle::new(coin_spends, signature))
    }

    /// Mints an option for 500 of a CAT.
    async fn mint_option(
        &self,
        app: &TestApp,
        strike: OptionType,
        claimed_strike: OptionType,
        backing: Backing,
    ) -> Result<(OptionContract, Cat)> {
        let layer = self.layer();
        let own = self.puzzle_hash();
        let (coin, cat_parent) = {
            let mut sim = app.sim.lock().await;
            (sim.new_coin(own, 1), sim.new_coin(own, 500))
        };
        let mut ctx = SpendContext::new();

        let launcher = Launcher::with_memos(coin.coin_id(), 1, ctx.hint(own)?);
        let launcher_coin = launcher.coin();
        let underlying =
            OptionUnderlying::new(launcher_coin.coin_id(), own, EXPIRATION, 500, strike);
        let locked = underlying.tree_hash().into();
        let puzzle_hash = if backing == Backing::Unlocked {
            own
        } else {
            locked
        };

        let hint = ctx.hint(puzzle_hash)?;
        let (issue, cats) = Cat::single_issuance(
            &mut ctx,
            cat_parent.coin_id(),
            (backing == Backing::Revocable).then_some(own),
            500,
            Conditions::new().create_coin(puzzle_hash, 500, hint),
        )?;
        layer.spend(&mut ctx, cat_parent, issue)?;

        let hint = ctx.hint(own)?;
        let eve_spend = ctx.delegated_spend(Conditions::new().create_coin(own, 1, hint))?;
        let info = OptionInfo::new(
            launcher_coin.coin_id(),
            cats[0].coin.coin_id(),
            underlying.delegated_puzzle().tree_hash().into(),
            ctx.tree_hash(eve_spend.puzzle).into(),
        );
        let (launch, eve_coin) = launcher.spend(
            &mut ctx,
            info.inner_puzzle_hash().into(),
            OptionMetadata::new(EXPIRATION, claimed_strike),
        )?;
        layer.spend(&mut ctx, coin, launch)?;

        let proof = Proof::Eve(EveProof {
            parent_parent_coin_info: launcher_coin.parent_coin_info,
            parent_amount: launcher_coin.amount,
        });
        let eve = OptionContract::new(eve_coin, proof, info);
        eve.spend(&mut ctx, eve_spend)?;

        let spend_bundle = self.sign(ctx.take())?;
        app.sim.lock().await.new_transaction(spend_bundle)?;

        Ok((eve.child(own, 1), cats[0]))
    }

    /// Takes back what an option holds, without needing the option.
    async fn revoke(&self, app: &TestApp, cat: Cat) -> Result<()> {
        let mut ctx = SpendContext::new();
        let own = self.puzzle_hash();
        let conditions = Conditions::new().create_coin(own, cat.coin.amount, Memos::None);
        let spend = self.layer().spend_with_conditions(&mut ctx, conditions)?;
        Cat::spend_all(&mut ctx, &[CatSpend::revoke(cat, spend)])?;
        let spend_bundle = self.sign(ctx.take())?;
        app.sim.lock().await.new_transaction(spend_bundle)?;
        Ok(())
    }

    /// Offers the option for 100 mojos.
    fn offer(&self, option: &OptionContract) -> Result<String> {
        let mut ctx = SpendContext::new();
        let payment = Payment::new(self.puzzle_hash(), 100, Memos::None);
        let payment = NotarizedPayment::new(option.coin.coin_id(), vec![payment]);
        let settlement_hash = SETTLEMENT_PAYMENT_HASH.into();
        let payment_ptr = ctx.alloc(&payment)?;
        let assertion = payment_assertion(settlement_hash, ctx.tree_hash(payment_ptr));
        let _option = option.transfer(
            &mut ctx,
            &self.layer(),
            settlement_hash,
            Conditions::new().with(assertion),
        )?;
        let mut spend_bundle = self.sign(ctx.take())?;

        let solution = SettlementPaymentsSolution::new(vec![payment]);
        let requested = SettlementLayer.construct_spend(&mut ctx, solution)?;
        ctx.spend(Coin::new(Bytes32::default(), settlement_hash, 0), requested)?;
        spend_bundle.coin_spends.extend(ctx.take());

        Ok(encode_offer(&spend_bundle)?)
    }
}

pub(super) async fn view(app: &TestApp, offer: &str) -> Result<OfferSummary> {
    let offer = offer.to_string();
    Ok(app.view_offer(ViewOffer { offer }).await?.offer)
}

pub(super) async fn take(app: &TestApp, offer: &str) -> Result<()> {
    app.take_offer(TakeOffer {
        offer: offer.to_string(),
        amount: None,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    Ok(())
}

/// Makes an offer for the option, without saving it.
async fn request(app: &TestApp, option: &OptionContract) -> Result<()> {
    let option_id = Address::new(option.info.launcher_id, "option".to_string()).encode()?;
    app.make_offer(MakeOffer {
        require_explicit_terms: false,
        auto_import: false,
        ..trade(None, 100, Some(option_id), 1)
    })
    .await?;
    Ok(())
}

pub(super) async fn import(app: &TestApp, offer: &str) -> Result<()> {
    let offer = offer.to_string();
    app.import_offer(ImportOffer { offer }).await?;
    Ok(())
}

fn trade(
    offered: Option<String>,
    offered_amount: u64,
    requested: Option<String>,
    requested_amount: u64,
) -> MakeOffer {
    let asset = |asset_id, amount| OfferAmount {
        asset_id,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![asset(requested, requested_amount)],
        offered_assets: vec![asset(offered, offered_amount)],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        auto_import: true,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
        never_expires: None,
        reserve_coins: None,
    }
}

async fn is_saved_offer_described(app: &TestApp) -> Result<bool> {
    let offers = app.get_offers(GetOffers::default()).await?.offers;
    assert_eq!(offers.len(), 1);
    Ok(offers[0].summary.maker[0].option_assets.is_some())
}

/// Buying an option pays for what it's said to hold, so that has to be true.
#[tokio::test]
async fn unbacked_options_are_not_bought() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let seller = Seller(BlsPair::new(1000));
    let strike = OptionType::Xch { amount: 5000 };
    let cheaper = OptionType::Xch { amount: 5 };

    // There's no such token, and it's not XCH either.
    let nonexistent = OptionType::Cat {
        asset_id: Bytes32::default(),
        amount: 5,
    };

    for (strike, claimed_strike, backing) in [
        (strike, strike, Backing::Unlocked),
        (strike, cheaper, Backing::Locked),
        (nonexistent, nonexistent, Backing::Locked),
    ] {
        let (option, _) = seller
            .mint_option(&app, strike, claimed_strike, backing)
            .await?;
        let offer = seller.offer(&option)?;

        for result in [
            take(&app, &offer).await,
            view(&app, &offer).await.map(|_| ()),
            import(&app, &offer).await,
            take(&app, &offer).await,
        ] {
            let error = result.expect_err("the option was accepted").to_string();
            assert!(error.contains("couldn't be verified"), "{error}");
        }
    }

    // Nothing of it is left behind.
    app.get_offers(GetOffers::default()).await?;

    Ok(())
}

/// What an option holds can be gone by the time it's bought, even if it was locked for it.
#[tokio::test]
async fn emptied_options_are_not_bought() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let seller = Seller(BlsPair::new(1000));
    let strike = OptionType::Xch { amount: 5 };

    for is_viewed_before in [false, true] {
        let (option, cat) = seller
            .mint_option(&app, strike, strike, Backing::Revocable)
            .await?;
        let offer = seller.offer(&option)?;

        if is_viewed_before {
            view(&app, &offer).await?;
            request(&app, &option).await?;
        }

        seller.revoke(&app, cat).await?;

        for result in [
            take(&app, &offer).await,
            view(&app, &offer).await.map(|_| ()),
            request(&app, &option).await,
            take(&app, &offer).await,
        ] {
            let error = result.expect_err("the option was accepted").to_string();
            assert!(error.contains("doesn't hold anything"), "{error}");
        }
    }

    Ok(())
}

#[tokio::test]
async fn backed_option_is_bought() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let seller = Seller(BlsPair::new(1000));
    let strike = OptionType::RevocableCat {
        asset_id: Bytes32::new([7; 32]),
        hidden_puzzle_hash: Bytes32::new([8; 32]),
        amount: 5,
    };
    let (option, _) = seller
        .mint_option(&app, strike, strike, Backing::Locked)
        .await?;
    let offer = seller.offer(&option)?;

    let summary = view(&app, &offer).await?;
    let assets = summary.maker[0].option_assets.as_ref().expect("no assets");
    assert_eq!(assets.underlying_amount.to_u64(), Some(500));
    assert_eq!(assets.strike_amount.to_u64(), Some(5));
    assert!(assets.strike_asset.revocation_address.is_some());

    take(&app, &offer).await?;
    app.wait_for_coins().await;

    let option_id = Address::new(option.info.launcher_id, "option".to_string()).encode()?;
    let record = app.get_option(GetOption { option_id }).await?.option;
    let record = record.expect("the option wasn't received");
    assert!(record.is_owned);
    assert!(record.strike_asset.revocation_address.is_some());

    // It can be sold on. The offer is still listed if it isn't known what the option holds, until
    // that's looked up again.
    let offer = app
        .make_offer(trade(Some(record.launcher_id), 1, None, 200))
        .await?
        .offer;
    assert!(is_saved_offer_described(&app).await?);
    update_database(&app, alice, "UPDATE options SET is_verified = FALSE").await?;
    assert!(!is_saved_offer_described(&app).await?);
    view(&app, &offer).await?;
    assert!(is_saved_offer_described(&app).await?);

    // It can't be exercised if the strike turns out to be an NFT.
    let query = "UPDATE assets SET kind = 1 WHERE id = (SELECT strike_asset_id FROM options)";
    update_database(&app, alice, query).await?;
    let error = view(&app, &offer).await.expect_err("the option was shown");
    assert!(error.to_string().contains("couldn't be verified"));

    Ok(())
}

/// The wallet could never pay to exercise it with the token that it has.
#[tokio::test]
async fn option_for_other_terms_of_a_held_token_is_not_bought() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    app.issue_cat(IssueCat {
        name: "Held".to_string(),
        ticker: "HELD".to_string(),
        amount: Amount::u64(100),
        revocable: false,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let asset_id = app.get_cats(GetCats {}).await?.cats[0].asset_id.clone();
    let asset_id = Bytes32::try_from(hex::decode(asset_id.expect("no asset id"))?)?;
    let seller = Seller(BlsPair::new(1000));
    let same = OptionType::Cat {
        asset_id,
        amount: 5,
    };
    let other = OptionType::RevocableCat {
        asset_id,
        hidden_puzzle_hash: Bytes32::new([8; 32]),
        amount: 5,
    };

    let (option, _) = seller
        .mint_option(&app, other, other, Backing::Locked)
        .await?;
    let offer = seller.offer(&option)?;
    let summary = view(&app, &offer).await?;
    let assets = summary.maker[0].option_assets.as_ref().expect("no assets");
    assert!(assets.strike_asset.revocation_address.is_some());
    for result in [take(&app, &offer).await, request(&app, &option).await] {
        let error = result.expect_err("the option was bought").to_string();
        assert!(error.contains("revocation terms"), "{error}");
    }

    let (option, _) = seller
        .mint_option(&app, same, same, Backing::Locked)
        .await?;
    request(&app, &option).await?;
    take(&app, &seller.offer(&option)?).await?;

    Ok(())
}

async fn update_database(app: &TestApp, fingerprint: u32, query: &'static str) -> Result<()> {
    let path = app.sage.read().await.wallet_db_path(fingerprint)?;
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display())).await?;
    sqlx::query(query).execute(&pool).await?;
    pool.close().await;
    Ok(())
}
