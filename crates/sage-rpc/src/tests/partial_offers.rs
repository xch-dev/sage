//! Partial offers are made, listed, filled, imported and cancelled through the same endpoints
//! as other offers.

use std::{
    fs,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use axum::http::StatusCode;
use chia_wallet_sdk::{
    driver::{PartialOfferAsset, PartialOfferBundle, decode_partial_offer},
    prelude::*,
};
use sage::SplashError;
use sage_api::{
    Amount, CancelOffer, CombineOffers, DeleteDatabase, DeleteOffer, DeleteWallet, GetCats,
    GetOffer, GetOffers, GetPendingTransactions, GetToken, ImportOffer, IssueCat, Login,
    MakePartialOffer, OfferAmount, OfferKind, OfferRecord, OfferRecordStatus, OfferSummary, Resync,
    SubmitTransaction, TakeOffer, ViewOffer, ViewOfferResponse,
};
use sage_database::OfferStatus;
use sage_wallet::{decode_partial_offer_coin, incremental_sync, rewind_partial_offer};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{
    TestApp,
    splash::{MockSplash, submit},
    wait_until,
};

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

fn partial_offer_request(cat_id: &str) -> MakePartialOffer {
    MakePartialOffer {
        require_explicit_terms: false,
        offered_asset: amount(None, 600),
        requested_asset: amount(Some(cat_id), 300),
        min_requested_amount: Some(Amount::u64(10)),
        required_fee: None,
        expires_at_second: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        coin_ids: None,
    }
}

async fn make(app: &mut TestApp, cat_id: &str) -> Result<(String, String)> {
    let response = app
        .make_partial_offer(partial_offer_request(cat_id))
        .await?;

    assert!(response.offer.starts_with("partial1"));

    Ok((response.offer, response.offer_id))
}

fn requested_asset(offer: &str) -> Result<PartialOfferAsset> {
    let bundle = PartialOfferBundle::from_spend_bundle(
        &mut Allocator::new(),
        &decode_partial_offer(offer)?,
    )?;
    Ok(bundle.partial_offer().info.requested_asset)
}

#[tokio::test]
async fn test_partial_offer_accepts_an_approved_non_revocable_cat() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, _, cat_id) = setup(&mut app).await?;
    let sage = app.sage.read().await;
    let made = sage
        .make_app_partial_offer(partial_offer_request(&cat_id))
        .await?;
    assert_eq!(
        requested_asset(&made.offer)?,
        PartialOfferAsset::Cat {
            asset_id: hex::decode(cat_id)?.try_into()?,
            hidden_puzzle_hash: None,
        }
    );
    Ok(())
}

#[tokio::test]
async fn test_partial_offer_checks_revocation_after_waiting_for_the_spend_lock() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, _, cat_id) = setup(&mut app).await?;
    let sage = app.sage.read().await;
    let wallet = sage.wallet()?;
    let req = partial_offer_request(&cat_id);
    let asset_id: Bytes32 = hex::decode(&cat_id)?.try_into()?;
    let hash = Bytes32::new([7; 32]);
    // Queue the approved request, then simulate sync learning a revocation address.
    let guard = wallet.lock_spends().await;
    let pending = sage.make_app_partial_offer(req.clone());
    tokio::pin!(pending);
    tokio::select! {
        biased;
        _ = &mut pending => panic!("the spend lock is held"),
        () = std::future::ready(()) => {}
    }
    let mut tx = wallet.db.tx().await?;
    tx.update_hidden_puzzle_hash(asset_id, Some(hash)).await?;
    tx.commit().await?;
    drop(guard);
    // Tokio queues mutex waiters in order. A new waiter must not get the
    // lock first, even if an early database lookup would also have yielded.
    tokio::select! {
        biased;
        _ = wallet.lock_spends() => panic!("the approved request was not queued"),
        () = std::future::ready(()) => {}
    }
    assert!(matches!(
        pending.await,
        Err(sage::Error::RevocableAppPayment)
    ));

    assert!(matches!(
        sage.make_app_partial_offer(req.clone()).await,
        Err(sage::Error::RevocableAppPayment)
    ));
    assert!(
        sage.get_offers(GetOffers::default())
            .await?
            .offers
            .is_empty()
    );
    // An explicitly supplied revocation hash must also fail on the app path.
    let mut explicit = req;
    explicit.requested_asset.hidden_puzzle_hash = Some(hex::encode(hash));
    assert!(matches!(
        sage.make_app_partial_offer(explicit).await,
        Err(sage::Error::RevocableAppPayment)
    ));
    Ok(())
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

    let remaining_coin = partial.coin_id.expect("remaining offer coin");
    // Keep the first fill on both branches, with the cancellation above the
    // maker's last sync checkpoint.
    let fork = {
        let mut sim = app.sim.lock().await;
        sim.create_block();
        sim.clone()
    };
    app.cancel_offer(CancelOffer {
        offer_id: offer_id.clone(),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
        coin_ids: None,
    })
    .await?;

    let cancelled = wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;
    let history = cancelled.summary.partial.expect("cancelled offer");
    assert_eq!(history.coin_id, None);
    assert_eq!(history.claw_back_coin_id, Some(remaining_coin));

    // Restore the fork while the maker is offline. A normal login must recover
    // the recreated XCH coin even without a notification for its ID.
    app.login(Login { fingerprint: bob }).await?;
    *app.sim.lock().await = fork;
    app.login(Login { fingerprint: alice }).await?;
    let restored = wait_for_offer(&app, &offer_id, is_active).await?;
    assert_eq!(restored.offer, record.offer);
    assert_eq!(restored.summary.partial.unwrap().claw_back_coin_id, None);
    assert!(
        app.delete_offer(DeleteOffer {
            offer_id: offer_id.clone()
        })
        .await
        .is_err()
    );
    let network = app.sage.read().await.network_id();
    let err = app
        .delete_database(DeleteDatabase {
            fingerprint: alice,
            network,
            shared: false,
        })
        .await
        .expect_err("restored funds must block deletion");
    assert!(err.to_string().contains("still hold funds"), "{err}");

    // The restored coin is reclaimable and the offer can be deleted afterwards.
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

    // An older backup can include the confirmed parent and unrelated
    // creation spends that the current SDK cannot use in a trade.
    use chia_wallet_sdk::{
        chia::puzzle_types::Memos,
        driver::{OLD_SETTLEMENT_PAYMENT_HASH, decode_partial_offer, encode_partial_offer},
        test::Simulator,
    };
    let mut backup = decode_partial_offer(&encoded)?;
    let parent = backup.coin_spends[0].coin.parent_coin_info;
    let mut ctx = SpendContext::new();
    let maker = Simulator::new().bls(1);
    StandardLayer::new(maker.pk).spend(
        &mut ctx,
        maker.coin,
        Conditions::new().create_coin(OLD_SETTLEMENT_PAYMENT_HASH.into(), 1, Memos::None),
    )?;
    let mut creation = ctx.take();
    creation.push(
        app.sim
            .lock()
            .await
            .coin_spend(parent)
            .expect("confirmed parent"),
    );
    assert!(matches!(
        Offer::from_spend_bundle(
            &mut ctx,
            &SpendBundle::new(creation.clone(), Signature::default())
        ),
        Err(DriverError::OldSettlementPayment)
    ));
    backup.coin_spends.extend(creation);
    let backup = encode_partial_offer(&backup)?;
    let view = app
        .view_offer(ViewOffer {
            offer: backup.clone(),
        })
        .await?;
    assert!(!view.offer.partial.expect("synced offer").is_verified);
    let trade_error = app
        .take_offer(take(&backup, None, false))
        .await
        .unwrap_err();
    assert!(
        trade_error
            .to_string()
            .contains("old settlement payments puzzle"),
        "{trade_error}"
    );
    // Also make the actual parent impossible to replay. The synced coin,
    // not a supplied creation spend, is the authority for recovery.
    let mut unreplayable = decode_partial_offer(&backup)?;
    let spend = unreplayable
        .coin_spends
        .iter_mut()
        .find(|spend| spend.coin.coin_id() == parent)
        .expect("creation spend");
    spend.solution = ctx.serialize(&NodePtr::NIL)?;
    assert!(
        chia_wallet_sdk::driver::PartialOfferBundle::from_spend_bundle(&mut ctx, &unreplayable)
            .is_err()
    );
    let backup = encode_partial_offer(&unreplayable)?;
    assert!(app.take_offer(take(&backup, None, false)).await.is_err());
    let view = app
        .view_offer(ViewOffer {
            offer: backup.clone(),
        })
        .await?;
    assert!(!view.offer.partial.expect("synced offer").is_verified);
    let imported = app.import_offer(ImportOffer { offer: backup }).await?;
    assert_eq!(imported.offer_id, offer_id);

    let record = offer(&app, &offer_id).await?;
    assert_eq!(record.offer, encoded);

    let partial = record.summary.partial.expect("partial offer details");
    assert!(partial.is_verified);
    assert_eq!(partial.remaining_requested_amount, Some(Amount::u64(300)));

    // Importing it again changes nothing.
    let imported = app
        .import_offer(ImportOffer {
            offer: encoded.clone(),
        })
        .await?;
    assert_eq!(imported.offer_id, offer_id);

    app.cancel_offer(cancel).await?;

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;

    Ok(())
}

/// Whether the partial offer still holds this much of what it offers.
fn has_left(summary: &OfferSummary, amount: u64) -> bool {
    summary
        .partial
        .as_ref()
        .is_some_and(|partial| partial.remaining_offered_amount == Amount::u64(amount))
}

/// Every offer that the Splash node received, in order.
fn sent_offers(splash: &MockSplash) -> Vec<Value> {
    splash
        .requests()
        .into_iter()
        .map(|(_, _, _, body)| body)
        .collect()
}

#[tokio::test]
async fn test_partial_offer_is_submitted_to_splash() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;
    let splash = MockSplash::start().await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (encoded, offer_id) = make(&mut app, &cat_id).await?;
    let id = hex::decode(&offer_id)?.try_into()?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    // It can't be filled once it ends.
    let wallet = app.sage.read().await.wallet()?;
    for (status, error) in [
        (OfferStatus::Completed, SplashError::OfferNotActive),
        (OfferStatus::Cancelled, SplashError::OfferNotActive),
        (OfferStatus::Expired, SplashError::OfferExpired),
    ] {
        let mut tx = wallet.db.tx().await?;
        tx.update_partial_offer_status(id, status).await?;
        tx.commit().await?;
        assert_eq!(submit(&app, &offer_id, &splash.url).await, Err(error));
    }
    assert!(splash.requests().is_empty());

    let mut tx = wallet.db.tx().await?;
    tx.update_partial_offer_status(id, OfferStatus::Active)
        .await?;
    tx.commit().await?;

    submit(&app, &offer_id, &splash.url).await?;
    assert_eq!(sent_offers(&splash), [json!({ "offer": encoded })]);

    // Splash versions before 0.3.0 only take regular offers.
    splash.respond(
        StatusCode::OK,
        r#"{"success":false,"error":"Invalid offer format"}"#,
    );
    let refused = submit(&app, &offer_id, &splash.url).await.unwrap_err();
    assert_eq!(
        refused,
        SplashError::PartialRefused("Invalid offer format".to_string())
    );
    assert!(refused.to_string().contains("older than Splash 0.3.0"));
    splash.respond(StatusCode::OK, r#"{"success":true}"#);

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;
    app.take_offer(take(&encoded, Some(100), true)).await?;
    wait_for_view(&app, &encoded, |view| has_left(&view.offer, 400)).await?;

    // What's sent after a fill describes the coin that holds what's left.
    app.login(Login { fingerprint: alice }).await?;
    let record = wait_for_offer(&app, &offer_id, |record| {
        is_active(record) && has_left(&record.summary, 400)
    })
    .await?;
    assert_ne!(record.offer, encoded);

    submit(&app, &offer_id, &splash.url).await?;
    assert_eq!(
        sent_offers(&splash).last(),
        Some(&json!({ "offer": record.offer }))
    );
    let sent = decode_partial_offer_coin(&record.offer)?;
    assert_eq!(sent.coin.amount, 400);

    // Reading the fills again starts from the first coin, which looks like the whole offer until
    // its spend is found. Without a peer, it stays that way.
    {
        let sage = app.sage.read().await;
        let mut peers = sage.peer_state.lock().await;
        for peer in peers.peers() {
            peers.remove_peer(peer.socket_addr().ip());
        }
    }
    let first_coin = decode_partial_offer_coin(&encoded)?.coin;
    let wallet = app.sage.read().await.wallet()?;
    let mut tx = wallet.db.tx().await?;
    rewind_partial_offer(&mut tx, CoinState::new(first_coin, None, Some(1))).await?;
    tx.commit().await?;

    let record = offer(&app, &offer_id).await?;
    assert!(is_active(&record));
    assert_eq!(record.offer, encoded);
    assert_eq!(
        submit(&app, &offer_id, &splash.url).await,
        Err(SplashError::NothingToFill)
    );
    assert_eq!(splash.requests().len(), 3);

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_with_unknown_terms_is_not_submitted_to_splash() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;
    let splash = MockSplash::start().await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;
    forget_and_find(&app, alice, &offer_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

    assert_eq!(
        submit(&app, &offer_id, &splash.url).await,
        Err(SplashError::UnknownTerms)
    );
    assert!(splash.requests().is_empty());

    app.import_offer(ImportOffer {
        offer: encoded.clone(),
    })
    .await?;
    submit(&app, &offer_id, &splash.url).await?;
    assert_eq!(sent_offers(&splash), [json!({ "offer": encoded })]);

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_with_nothing_to_fill_is_not_submitted_to_splash() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;
    let splash = MockSplash::start().await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    // Each fill must pay more than half, so nothing can be filled after the first.
    let response = app
        .make_partial_offer(MakePartialOffer {
            require_explicit_terms: false,
            offered_asset: amount(None, 600),
            requested_asset: amount(Some(&cat_id), 300),
            min_requested_amount: Some(Amount::u64(200)),
            required_fee: None,
            expires_at_second: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    wait_for_offer(&app, &response.offer_id, is_active).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;
    app.take_offer(take(&response.offer, Some(200), true))
        .await?;
    wait_for_view(&app, &response.offer, |view| has_left(&view.offer, 200)).await?;

    app.login(Login { fingerprint: alice }).await?;
    wait_for_offer(&app, &response.offer_id, |record| {
        is_active(record) && has_left(&record.summary, 200)
    })
    .await?;

    assert_eq!(
        submit(&app, &response.offer_id, &splash.url).await,
        Err(SplashError::NothingToFill)
    );
    assert!(splash.requests().is_empty());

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
            require_explicit_terms: false,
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
    let view = wait_for_view(&app, &encoded, |view| has_left(&view.offer, 2)).await?;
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

    for delete_keys in [false, true] {
        let error = app
            .delete_wallet(DeleteWallet {
                fingerprint: alice,
                delete_keys,
            })
            .await
            .expect_err("the wallet has a partial offer that holds funds");
        assert!(error.to_string().contains("still hold funds"), "{error}");
        let sage = app.sage.read().await;
        assert_eq!(sage.wallet()?.fingerprint, alice);
        assert!(sage.keychain.contains(alice));
        assert!(sage.wallet_db_path(alice)?.is_file());
    }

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

#[tokio::test]
async fn test_reversed_claw_back_blocks_deleting_the_wallet_data() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let (_encoded, offer_id) = make(&mut app, &cat_id).await?;
    wait_for_offer(&app, &offer_id, is_active).await?;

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

    // A reorg undoes the claw back: the peer reports the offer's coin as unspent again.
    let wallet = app.sage.read().await.wallet()?;
    let (coin, _) = wallet
        .db
        .partial_offer_coin(hex::decode(&offer_id)?.try_into()?)
        .await?
        .expect("the offer's coin is still known");

    let (sync_sender, _events) = mpsc::channel(32);
    let (command_sender, _commands) = mpsc::channel(32);
    incremental_sync(
        &wallet,
        vec![CoinState::new(coin, None, Some(1))],
        false,
        &sync_sender,
        &command_sender,
    )
    .await?;

    // The offer holds its funds again, so its terms can't be deleted with the database.
    let record = offer(&app, &offer_id).await?;
    assert!(is_active(&record));
    assert!(
        record
            .summary
            .partial
            .expect("partial offer details")
            .is_verified
    );

    let network = app.sage.read().await.network_id();
    let error = app
        .delete_database(DeleteDatabase {
            fingerprint: alice,
            network,
            shared: false,
        })
        .await
        .expect_err("the database has a partial offer that holds funds");
    assert!(error.to_string().contains("still hold funds"), "{error}");

    Ok(())
}

#[tokio::test]
async fn test_unreadable_wallet_database_is_not_deleted() -> Result<()> {
    let app = TestApp::new().await?;

    // A database that can't be read might hold the only copy of an offer's terms.
    let (path, network) = {
        let sage = app.sage.read().await;
        (sage.path.join("wallets").join("4242"), sage.network_id())
    };
    let database = path.join(format!("{network}.sqlite"));

    fs::create_dir_all(&path)?;
    fs::write(
        &database,
        b"this is not a database, but it is long enough to be read",
    )?;

    let error = app
        .delete_database(DeleteDatabase {
            fingerprint: 4242,
            network: network.clone(),
            shared: false,
        })
        .await
        .expect_err("the database can't be checked");
    assert!(error.to_string().contains("couldn't be checked"), "{error}");
    assert!(database.try_exists()?);

    let error = app
        .delete_wallet(DeleteWallet {
            fingerprint: 4242,
            delete_keys: false,
        })
        .await
        .expect_err("the database can't be checked");
    assert!(error.to_string().contains("couldn't be checked"), "{error}");
    assert!(database.try_exists()?);

    // A database from before partial offers has none, so it can be deleted.
    fs::write(&database, b"")?;

    app.delete_database(DeleteDatabase {
        fingerprint: 4242,
        network,
        shared: false,
    })
    .await?;
    assert!(!database.try_exists()?);

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_rejects_the_reserved_asset_id() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    // An asset id of all zeroes is how the wallet stores XCH. As a CAT, the wallet would lose
    // track of the offer's coin, so nothing is signed or submitted for it.
    let zero = "00".repeat(32);

    for (offered, requested) in [
        (amount(None, 600), amount(Some(&zero), 300)),
        (amount(Some(&zero), 600), amount(Some(&cat_id), 300)),
    ] {
        let error = app
            .make_partial_offer(MakePartialOffer {
                require_explicit_terms: false,
                offered_asset: offered,
                requested_asset: requested,
                min_requested_amount: None,
                required_fee: None,
                expires_at_second: None,
                fee: Amount::u64(0),
                fee_per_cost: None,
                coin_ids: None,
            })
            .await
            .expect_err("the reserved asset id can't be a CAT");
        assert!(error.to_string().contains("all zeroes"), "{error}");
    }

    assert_eq!(partial_offer_count(&app, None).await?, 0);
    assert!(
        app.get_pending_transactions(GetPendingTransactions {})
            .await?
            .transactions
            .is_empty()
    );

    Ok(())
}

#[tokio::test]
async fn test_partial_offer_for_another_variant_of_a_held_cat_is_not_taken() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    // The offer requests the revocable variant of a CAT that the taker holds as a CAT which
    // isn't revocable.
    let hidden_puzzle_hash = "07".repeat(32);

    let response = app
        .make_partial_offer(MakePartialOffer {
            require_explicit_terms: false,
            offered_asset: amount(None, 600),
            requested_asset: OfferAmount {
                asset_id: Some(cat_id.clone()),
                hidden_puzzle_hash: Some(hidden_puzzle_hash),
                amount: Amount::u64(300),
            },
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    wait_for_offer(&app, &response.offer_id, is_active).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    // The preview shows the offer's terms, not what the wallet has saved for the CAT.
    let view = wait_for_view(&app, &response.offer, |view| {
        matches!(view.status, OfferRecordStatus::Active)
    })
    .await?;
    assert!(view.offer.taker[0].asset.revocation_address.is_some());

    let error = app
        .take_offer(take(&response.offer, Some(300), false))
        .await
        .expect_err("the wallet holds the CAT with other revocation terms");
    assert!(error.to_string().contains("revocation terms"), "{error}");

    // The wallet's own CAT is still not revocable.
    let token = app
        .get_token(GetToken {
            asset_id: Some(cat_id),
        })
        .await?
        .token
        .expect("the token should exist");
    assert_eq!(token.revocation_address, None);

    Ok(())
}

#[tokio::test]
async fn test_expired_partial_offer_is_not_filled_or_submitted() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    // Long enough to fill the offer before it expires, and short enough to wait for.
    let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 20;

    let response = app
        .make_partial_offer(MakePartialOffer {
            require_explicit_terms: false,
            offered_asset: amount(None, 600),
            requested_asset: amount(Some(&cat_id), 300),
            min_requested_amount: Some(Amount::u64(10)),
            required_fee: None,
            expires_at_second: Some(expires_at),
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    wait_for_offer(&app, &response.offer_id, is_active).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    // Filled while it's valid, and left waiting to be submitted.
    let taken = app
        .take_offer(take(&response.offer, Some(100), false))
        .await?;

    wait_until(expires_at).await?;

    let view = app
        .view_offer(ViewOffer {
            offer: response.offer.clone(),
        })
        .await?;
    assert!(matches!(view.status, OfferRecordStatus::Expired));

    let refused = Box::pin(app.sage.read().await.take_offer(take(
        &response.offer,
        Some(100),
        true,
    )))
    .await;
    assert!(
        matches!(refused, Err(sage::Error::OfferExpired)),
        "an expired partial offer must not be filled: {refused:?}"
    );

    // What was signed before it expired isn't submitted after.
    let refused = app
        .sage
        .read()
        .await
        .submit_transaction(SubmitTransaction {
            spend_bundle: taken.spend_bundle,
        })
        .await;
    assert!(
        matches!(refused, Err(sage::Error::TransactionExpired)),
        "an expired fill must not be submitted: {refused:?}"
    );

    let pending = app
        .get_pending_transactions(GetPendingTransactions {})
        .await?
        .transactions;
    assert!(pending.is_empty(), "nothing must be queued: {pending:?}");

    Ok(())
}
