//! Partial offers are made, listed, filled, imported and cancelled through the same endpoints
//! as other offers.

use std::time::Duration;

use anyhow::Result;
use sage_api::{
    Amount, CancelOffer, CombineOffers, DeleteDatabase, DeleteOffer, DeleteWallet, GetCats,
    GetOffer, GetOffers, GetToken, ImportOffer, IssueCat, Login, MakePartialOffer, OfferAmount,
    OfferKind, OfferRecord, OfferRecordStatus, Resync, TakeOffer, ViewOffer, ViewOfferResponse,
};

use super::TestApp;

fn amount(asset_id: Option<&str>, amount: u64) -> OfferAmount {
    OfferAmount {
        asset_id: asset_id.map(str::to_string),
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    }
}

async fn offer(app: &TestApp, offer_id: &str) -> Result<OfferRecord> {
    Ok(app
        .get_offer(GetOffer {
            offer_id: offer_id.to_string(),
        })
        .await?
        .offer)
}

/// Waits for the wallet's record of the offer to match.
async fn wait_for_offer(
    app: &TestApp,
    offer_id: &str,
    matches: impl Fn(&OfferRecord) -> bool,
) -> Result<OfferRecord> {
    let mut record = offer(app, offer_id).await?;

    for _ in 0..100 {
        if matches(&record) {
            return Ok(record);
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
        record = offer(app, offer_id).await?;
    }

    panic!("the offer never matched: {record:?}");
}

fn is_active(record: &OfferRecord) -> bool {
    matches!(record.status, OfferRecordStatus::Active)
}

fn take(offer: &str, amount: Option<u64>, auto_submit: bool) -> TakeOffer {
    TakeOffer {
        offer: offer.to_string(),
        amount: amount.map(Amount::u64),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit,
    }
}

/// Waits for the offer string to be seen a certain way, as a wallet that didn't make it sees it.
async fn wait_for_view(
    app: &TestApp,
    offer: &str,
    matches: impl Fn(&ViewOfferResponse) -> bool,
) -> Result<ViewOfferResponse> {
    let view = || {
        app.view_offer(ViewOffer {
            offer: offer.to_string(),
        })
    };

    let mut response = view().await?;

    for _ in 0..100 {
        if matches(&response) {
            return Ok(response);
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
        response = view().await?;
    }

    panic!("the offer was never seen that way: {response:?}");
}

async fn partial_offer_count(app: &TestApp, kind: Option<OfferKind>) -> Result<usize> {
    Ok(app
        .get_offers(GetOffers {
            kind,
            ..Default::default()
        })
        .await?
        .offers
        .len())
}

async fn cat_balance(app: &TestApp, asset_id: &str) -> Result<Amount> {
    Ok(app
        .get_token(GetToken {
            asset_id: Some(asset_id.to_string()),
        })
        .await?
        .token
        .expect("the token should exist")
        .balance)
}

/// Sets up a maker with XCH and a taker with a CAT, and returns the CAT's asset id.
async fn setup(app: &mut TestApp) -> Result<(u32, u32, String)> {
    let alice = app.setup_bls(10_000).await?;
    let bob = app.setup_bls(10_000).await?;

    app.issue_cat(IssueCat {
        name: "Partial".to_string(),
        ticker: "PRT".to_string(),
        amount: Amount::u64(1000),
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
        .expect("the CAT should have an asset id");

    Ok((alice, bob, cat_id))
}

async fn make(app: &mut TestApp, cat_id: &str) -> Result<(String, String)> {
    let response = app
        .make_partial_offer(MakePartialOffer {
            offered_asset: amount(None, 600),
            requested_asset: amount(Some(cat_id), 300),
            min_requested_amount: Some(Amount::u64(10)),
            required_fee: None,
            expires_at_second: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;

    assert!(response.offer.starts_with("partial1"));

    Ok((response.offer, response.offer_id))
}

#[tokio::test]
async fn test_partial_offer_lifecycle() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (encoded, offer_id) = make(&mut app, &cat_id).await?;

    // The offer is saved right away, and becomes active once its coin is confirmed.
    let record = offer(&app, &offer_id).await?;
    assert_eq!(record.kind, OfferKind::Partial);
    assert_eq!(record.offer, encoded);

    let record = wait_for_offer(&app, &offer_id, is_active).await?;
    let partial = record.summary.partial.expect("partial offer details");
    assert!(partial.is_verified);
    assert_eq!(partial.coin_id.as_deref(), Some(offer_id.as_str()));
    assert_eq!(partial.total_offered_amount, Amount::u64(600));
    assert_eq!(partial.remaining_offered_amount, Amount::u64(600));
    assert_eq!(partial.remaining_requested_amount, Some(Amount::u64(300)));
    assert_eq!(partial.min_requested_amount, Some(Amount::u64(10)));
    assert!(partial.fills.is_empty());
    assert_eq!(record.summary.maker[0].amount, Amount::u64(600));
    assert_eq!(record.summary.taker[0].amount, Amount::u64(300));

    assert_eq!(partial_offer_count(&app, None).await?, 1);
    assert_eq!(
        partial_offer_count(&app, Some(OfferKind::Partial)).await?,
        1
    );
    assert_eq!(partial_offer_count(&app, Some(OfferKind::Normal)).await?, 0);

    // The offer is how the wallet gets its funds back, so it can't be deleted while it has any.
    assert!(
        app.delete_offer(DeleteOffer {
            offer_id: offer_id.clone()
        })
        .await
        .is_err()
    );

    assert!(
        app.combine_offers(CombineOffers {
            offers: vec![encoded.clone()]
        })
        .await
        .is_err()
    );

    // The taker fills a third of the offer.
    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let view = app
        .view_offer(ViewOffer {
            offer: encoded.clone(),
        })
        .await?;
    assert!(matches!(view.status, OfferRecordStatus::Active));
    assert_eq!(
        view.offer
            .partial
            .expect("partial offer details")
            .remaining_offered_amount,
        Amount::u64(600)
    );

    // Less than the offer's minimum is refused.
    assert!(
        app.take_offer(TakeOffer {
            offer: encoded.clone(),
            amount: Some(Amount::u64(9)),
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: false,
        })
        .await
        .is_err()
    );

    app.take_offer(TakeOffer {
        offer: encoded.clone(),
        amount: Some(Amount::u64(100)),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    app.wait_for_coins().await;

    // The string that the taker has still leads to what's left of the offer.
    let mut remaining = Amount::u64(0);

    for _ in 0..100 {
        remaining = app
            .view_offer(ViewOffer {
                offer: encoded.clone(),
            })
            .await?
            .offer
            .partial
            .expect("partial offer details")
            .remaining_offered_amount;

        if remaining == Amount::u64(400) {
            break;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_eq!(remaining, Amount::u64(400));

    // The maker sees the fill, and gets a new string for what's left.
    app.login(Login { fingerprint: alice }).await?;

    let record = wait_for_offer(&app, &offer_id, |record| {
        record.offer != encoded
            && record
                .summary
                .partial
                .as_ref()
                .is_some_and(|partial| partial.fills.len() == 1)
    })
    .await?;
    assert!(is_active(&record));

    let partial = record.summary.partial.expect("partial offer details");
    assert_eq!(partial.remaining_offered_amount, Amount::u64(400));
    assert_eq!(partial.filled_offered_amount, Amount::u64(200));
    assert_eq!(partial.filled_requested_amount, Amount::u64(100));
    assert_eq!(partial.remaining_requested_amount, Some(Amount::u64(200)));

    // The payment is a CAT coin, which takes the wallet a moment longer to sync.
    let mut balance = cat_balance(&app, &cat_id).await;

    for _ in 0..100 {
        if matches!(&balance, Ok(balance) if *balance == Amount::u64(100)) {
            break;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
        balance = cat_balance(&app, &cat_id).await;
    }

    assert_eq!(balance?, Amount::u64(100));

    // Cancelling claws back what's left.
    app.cancel_offer(CancelOffer {
        offer_id: offer_id.clone(),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
        coin_ids: None,
    })
    .await?;

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;

    app.delete_offer(DeleteOffer {
        offer_id: offer_id.clone(),
    })
    .await?;
    assert!(offer(&app, &offer_id).await.is_err());

    // The taker sees that the offer was cancelled, and can't take what was clawed back.
    app.login(Login { fingerprint: bob }).await?;

    let view = wait_for_view(&app, &encoded, |view| {
        matches!(view.status, OfferRecordStatus::Cancelled)
    })
    .await?;
    let partial = view.offer.partial.expect("partial offer details");
    assert_eq!(partial.coin_id, None);
    assert_eq!(partial.remaining_offered_amount, Amount::u64(0));

    let error = app
        .take_offer(take(&encoded, None, false))
        .await
        .expect_err("a cancelled offer can't be taken");
    assert!(error.to_string().contains("cancelled"), "{error}");

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_taken_whole() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    // Someone else's partial offer can be viewed and taken, but not saved.
    let error = app
        .import_offer(ImportOffer {
            offer: encoded.clone(),
        })
        .await
        .expect_err("only the maker can import a partial offer");
    assert!(error.to_string().contains("this wallet"), "{error}");
    assert_eq!(partial_offer_count(&app, None).await?, 0);

    // Without an amount, everything that's left is taken.
    app.take_offer(take(&encoded, None, true)).await?;
    app.wait_for_coins().await;

    let view = wait_for_view(&app, &encoded, |view| {
        matches!(view.status, OfferRecordStatus::Completed)
    })
    .await?;
    let partial = view.offer.partial.expect("partial offer details");
    assert_eq!(partial.coin_id, None);
    assert_eq!(partial.remaining_offered_amount, Amount::u64(0));

    let error = app
        .take_offer(take(&encoded, None, false))
        .await
        .expect_err("a used up offer can't be taken");
    assert!(error.to_string().contains("already been filled"), "{error}");

    assert_eq!(cat_balance(&app, &cat_id).await?, Amount::u64(700));

    // The maker was paid all that the offer requested.
    app.login(Login { fingerprint: alice }).await?;

    let record = wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Completed)
    })
    .await?;

    let partial = record.summary.partial.expect("partial offer details");
    assert_eq!(partial.remaining_offered_amount, Amount::u64(0));
    assert_eq!(partial.filled_offered_amount, Amount::u64(600));
    assert_eq!(partial.filled_requested_amount, Amount::u64(300));
    assert_eq!(partial.fills.len(), 1);
    assert_eq!(partial.fills[0].requested_amount, Amount::u64(300));
    assert_eq!(partial.fills[0].offered_amount, Amount::u64(600));

    Ok(())
}

fn resync(fingerprint: u32, delete_coins: bool, delete_offers: bool) -> Resync {
    Resync {
        fingerprint,
        delete_coins,
        delete_assets: false,
        delete_files: false,
        delete_offers,
        delete_addresses: false,
        delete_blocks: false,
    }
}

/// Forgets the partial offer, as a wallet restored from its keys would have, which leaves it to
/// be found on chain, where its terms aren't written.
async fn forget_and_find(app: &TestApp, fingerprint: u32, offer_id: &str) -> Result<OfferRecord> {
    let wallet = app.sage.read().await.wallet()?;
    wallet
        .db
        .delete_partial_offer(hex::decode(offer_id)?.try_into()?)
        .await?;

    app.resync(resync(fingerprint, true, false)).await?;

    for _ in 0..100 {
        if let Ok(found) = offer(app, offer_id).await {
            return Ok(found);
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    panic!("the offer should be found again");
}

#[tokio::test]
async fn test_partial_offer_with_unknown_terms_can_be_deleted() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (_encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    let record = forget_and_find(&app, alice, &offer_id).await?;
    let partial = record.summary.partial.expect("partial offer details");
    assert!(!partial.is_verified);

    // The wallet can't claw the offer back without its terms, so nothing is lost by removing it.
    app.delete_offer(DeleteOffer {
        offer_id: offer_id.clone(),
    })
    .await?;
    assert!(offer(&app, &offer_id).await.is_err());

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_with_funds_survives_deleting_offers() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    // The terms of a partial offer aren't on chain, and without them its funds are stuck. So
    // the offer is kept, even when the wallet's coins are forgotten along with its offers.
    app.resync(resync(alice, true, true)).await?;

    // The offer has no coin until it's found on chain again.
    let record = wait_for_offer(&app, &offer_id, |record| {
        is_active(record)
            && record
                .summary
                .partial
                .as_ref()
                .is_some_and(|partial| partial.coin_id.is_some())
    })
    .await?;
    assert_eq!(record.offer, encoded);

    let partial = record.summary.partial.expect("partial offer details");
    assert!(partial.is_verified);
    assert_eq!(partial.coin_id.as_deref(), Some(offer_id.as_str()));

    // Once its coin is synced again, it can still be cancelled, after which there's nothing
    // left to keep.
    let cancel = CancelOffer {
        offer_id: offer_id.clone(),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
        coin_ids: None,
    };

    let mut cancelled = app.cancel_offer(cancel.clone()).await;

    for _ in 0..100 {
        if cancelled.is_ok() {
            break;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
        cancelled = app.cancel_offer(cancel.clone()).await;
    }

    cancelled?;
    app.wait_for_coins().await;

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;

    app.resync(resync(alice, false, true)).await?;

    // It's forgotten, and isn't found again as the wallet syncs.
    for _ in 0..10 {
        assert!(offer(&app, &offer_id).await.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_found_on_chain_is_imported() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    let record = forget_and_find(&app, alice, &offer_id).await?;
    assert_eq!(record.kind, OfferKind::Partial);
    assert_eq!(record.offer, "");

    let partial = record.summary.partial.expect("partial offer details");
    assert!(!partial.is_verified);
    assert_eq!(partial.total_offered_amount, Amount::u64(600));
    assert_eq!(partial.remaining_requested_amount, None);

    // It holds funds, so it's kept when the wallet's offers are deleted.
    app.resync(resync(alice, false, true)).await?;
    assert_eq!(offer(&app, &offer_id).await?.kind, OfferKind::Partial);

    // Its funds can't be reclaimed until the terms are known.
    let cancel = CancelOffer {
        offer_id: offer_id.clone(),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
        coin_ids: None,
    };
    assert!(app.cancel_offer(cancel.clone()).await.is_err());

    // Importing the offer string fills them in.
    let imported = app
        .import_offer(ImportOffer {
            offer: encoded.clone(),
        })
        .await?;
    assert_eq!(imported.offer_id, offer_id);

    // Importing it again changes nothing.
    let imported = app
        .import_offer(ImportOffer {
            offer: encoded.clone(),
        })
        .await?;
    assert_eq!(imported.offer_id, offer_id);

    let record = offer(&app, &offer_id).await?;
    assert_eq!(record.offer, encoded);

    let partial = record.summary.partial.expect("partial offer details");
    assert!(partial.is_verified);
    assert_eq!(partial.remaining_requested_amount, Some(Amount::u64(300)));

    app.cancel_offer(cancel).await?;

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_view_adds_up_its_fills() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    // 3 mojos for 10 of the CAT, so that a fill pays for more than it's given: 5 of the CAT
    // only release 1 mojo.
    let response = app
        .make_partial_offer(MakePartialOffer {
            offered_asset: amount(None, 3),
            requested_asset: amount(Some(&cat_id), 10),
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    let (encoded, offer_id) = (response.offer, response.offer_id);
    wait_for_offer(&app, &offer_id, is_active).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    app.take_offer(take(&encoded, Some(5), true)).await?;
    app.wait_for_coins().await;

    // The taker sees what the fill paid, not what the difference in what's left suggests.
    let view = wait_for_view(&app, &encoded, |view| {
        view.offer
            .partial
            .as_ref()
            .is_some_and(|partial| partial.remaining_offered_amount == Amount::u64(2))
    })
    .await?;
    let partial = view.offer.partial.expect("partial offer details");
    assert_eq!(partial.filled_requested_amount, Amount::u64(5));
    assert_eq!(partial.filled_offered_amount, Amount::u64(1));

    // The fill still counts once the maker has taken the rest back.
    app.login(Login { fingerprint: alice }).await?;
    wait_for_offer(&app, &offer_id, |record| {
        is_active(record)
            && record
                .summary
                .partial
                .as_ref()
                .is_some_and(|partial| partial.fills.len() == 1)
    })
    .await?;

    let cancel = CancelOffer {
        offer_id: offer_id.clone(),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
        coin_ids: None,
    };
    app.cancel_offer(cancel).await?;
    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;

    app.login(Login { fingerprint: bob }).await?;

    let view = wait_for_view(&app, &encoded, |view| {
        matches!(view.status, OfferRecordStatus::Cancelled)
    })
    .await?;
    let partial = view.offer.partial.expect("partial offer details");
    assert_eq!(partial.filled_requested_amount, Amount::u64(5));
    assert_eq!(partial.filled_offered_amount, Amount::u64(1));

    Ok(())
}

#[tokio::test]
async fn test_wallet_data_is_kept_while_a_partial_offer_holds_funds() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (_encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    // The terms that claw the offer back are only in the wallet's database, which the key
    // can't restore. So neither the wallet nor its database can be deleted.
    let network = app.sage.read().await.network_id();

    let error = app
        .delete_wallet(DeleteWallet {
            fingerprint: alice,
            delete_keys: false,
        })
        .await
        .expect_err("the wallet has a partial offer that holds funds");
    assert!(error.to_string().contains("still hold funds"), "{error}");

    let error = app
        .delete_database(DeleteDatabase {
            fingerprint: alice,
            network,
            shared: false,
        })
        .await
        .expect_err("the database has a partial offer that holds funds");
    assert!(error.to_string().contains("still hold funds"), "{error}");

    // Nothing was deleted by the attempts.
    assert!(is_active(&offer(&app, &offer_id).await?));

    Ok(())
}
