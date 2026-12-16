//! Partial offers are made, listed, filled, imported and cancelled through the same endpoints
//! as other offers.

use std::{
    fs,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use chia_wallet_sdk::prelude::*;
use sage_api::{
    Amount, AutoCombineCat, AutoCombineXch, CancelOffer, CombineOffers, DeleteDatabase,
    DeleteOffer, DeleteWallet, GetAreCoinsSpendable, GetCats, GetCoinsByIds, GetOffer, GetOffers,
    GetPendingTransactions, GetSpendableCoinCount, GetSyncStatus, GetToken, ImportOffer, IssueCat,
    Login, MakePartialOffer, OfferAmount, OfferKind, OfferRecord, OfferRecordStatus, Resync,
    SendXch, SubmitTransaction, TakeOffer, ViewOffer, ViewOfferResponse,
    wallet_connect::{AssetCoinType, FilterUnlockedCoins, GetAssetBalance, GetAssetCoins},
};
use sage_database::PARTIAL_OFFER_RECLAIM_GRACE_SECONDS;
use sqlx::SqlitePool;

use sage_wallet::incremental_sync;
use tokio::sync::mpsc;

use super::{TestApp, wait_until};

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

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Cancelled)
    })
    .await?;

    // Restore the fork while the maker is offline. A normal login must recover
    // the recreated XCH coin even without a notification for its ID.
    app.login(Login { fingerprint: bob }).await?;
    *app.sim.lock().await = fork;
    app.login(Login { fingerprint: alice }).await?;
    let restored = wait_for_offer(&app, &offer_id, is_active).await?;
    assert_eq!(restored.offer, record.offer);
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

/// Moves a partial offer's expiration back past the grace period, as if that much time had
/// passed, since the endpoint doesn't make offers that have already expired.
async fn pass_grace_period(app: &TestApp, fingerprint: u32, offer_id: &str) -> Result<()> {
    let path = app.sage.read().await.wallet_db_path(fingerprint)?;
    let pool = SqlitePool::connect(&format!("sqlite://{}", path.display())).await?;

    sqlx::query(
        "UPDATE partial_offers SET expiration_timestamp = unixepoch() - ? - 60 WHERE hash = ?",
    )
    .bind(i64::try_from(PARTIAL_OFFER_RECLAIM_GRACE_SECONDS)?)
    .bind(hex::decode(offer_id.trim_start_matches("0x"))?)
    .execute(&pool)
    .await?;

    pool.close().await;

    Ok(())
}

fn same_id(a: &str, b: &str) -> bool {
    a.trim_start_matches("0x") == b.trim_start_matches("0x")
}

/// Whether the request failed because the XCH coins it may select don't cover it.
fn is_insufficient_coins<T>(result: &Result<T>) -> bool {
    result
        .as_ref()
        .is_err_and(|error| error.to_string().contains("Not enough spendable XCH"))
}

#[tokio::test]
async fn test_expired_partial_offer_funds_are_spendable() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (alice, _bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 2;

    let offer_id = app
        .make_partial_offer(MakePartialOffer {
            offered_asset: amount(None, 600),
            requested_asset: amount(Some(&cat_id), 300),
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: Some(expires_at),
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?
        .offer_id;

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Expired)
    })
    .await?;

    // Inside the grace period, the coin is still locked.
    let token = app.get_token(GetToken { asset_id: None }).await?.token;
    assert_eq!(
        token.expect("XCH should exist").selectable_balance,
        Amount::u64(9_400)
    );

    pass_grace_period(&app, alice, &offer_id).await?;

    // The coin counts in the spendable balance of the wallet's own transactions.
    let token = app.get_token(GetToken { asset_id: None }).await?.token;
    assert_eq!(
        token.expect("XCH should exist").selectable_balance,
        Amount::u64(10_000)
    );
    assert_eq!(
        app.get_sync_status(GetSyncStatus {})
            .await?
            .selectable_balance,
        Amount::u64(10_000)
    );
    assert!(
        app.get_are_coins_spendable(GetAreCoinsSpendable {
            coin_ids: vec![offer_id.clone()],
        })
        .await?
        .spendable
    );

    // It still links to its offer, which has expired.
    let coins = app
        .get_coins_by_ids(GetCoinsByIds {
            coin_ids: vec![offer_id.clone()],
        })
        .await?
        .coins;
    assert_eq!(coins.len(), 1);
    assert!(coins[0].offer_expired);
    assert!(same_id(
        coins[0]
            .offer_id
            .as_deref()
            .expect("the coin is in an offer"),
        &offer_id
    ));

    // A dApp can't spend it through the maker's leaf, so for the CHIP-0002 coin methods it's
    // still locked.
    {
        let sage = app.sage.read().await;

        let balance = sage
            .get_asset_balance(GetAssetBalance {
                kind: None,
                asset_id: None,
            })
            .await?;
        assert_eq!(balance.confirmed, Amount::u64(10_000));
        assert_eq!(balance.spendable, Amount::u64(9_400));
        assert_eq!(balance.spendable_coin_count, 1);

        let unlocked = sage
            .get_asset_coins(GetAssetCoins {
                kind: None,
                asset_id: None,
                included_locked: None,
                offset: None,
                limit: None,
            })
            .await?;
        assert_eq!(unlocked.len(), 1);
        assert!(!same_id(&unlocked[0].coin_name, &offer_id));

        let all = sage
            .get_asset_coins(GetAssetCoins {
                kind: None,
                asset_id: None,
                included_locked: Some(true),
                offset: None,
                limit: None,
            })
            .await?;
        let locked = all
            .iter()
            .find(|coin| same_id(&coin.coin_name, &offer_id))
            .expect("the offer's coin should be listed");
        assert!(locked.locked);

        let filtered = sage
            .filter_unlocked_coins(FilterUnlockedCoins {
                coin_ids: vec![offer_id.clone(), unlocked[0].coin_name.clone()],
            })
            .await?;
        assert_eq!(filtered.coin_ids, vec![unlocked[0].coin_name.clone()]);
    }

    // Tidying up coins leaves the offer alone.
    assert_eq!(
        app.get_spendable_coin_count(GetSpendableCoinCount { asset_id: None })
            .await?
            .count,
        1
    );

    let combined = app
        .auto_combine_xch(AutoCombineXch {
            max_coins: 10,
            max_coin_amount: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: false,
        })
        .await?;
    assert!(
        !combined
            .coin_ids
            .iter()
            .any(|coin_id| same_id(coin_id, &offer_id))
    );

    // Offers never select the coin, since their inputs aren't shown before they're shared.
    assert!(is_insufficient_coins(
        &app.make_partial_offer(MakePartialOffer {
            offered_asset: amount(None, 9_500),
            requested_asset: amount(Some(&cat_id), 300),
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await
    ));

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    let send = |auto_submit| SendXch {
        address: address.clone(),
        amount: Amount::u64(9_500),
        fee: Amount::u64(0),
        fee_per_cost: None,
        deduct_fee: false,
        memos: Vec::new(),
        clawback: None,
        auto_submit,
        coin_ids: None,
        confirmed_handles: Vec::new(),
    };

    // Neither does a send that's submitted without its inputs being shown, such as one a dApp
    // asks for.
    assert!(is_insufficient_coins(&app.send_xch(send(true)).await));

    // A send whose inputs are shown first reclaims the coin when it needs it, and says so.
    let response = app.send_xch(send(false)).await?;

    let reclaimed = response
        .summary
        .inputs
        .iter()
        .filter_map(|input| input.reclaimed_offer_id.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(reclaimed.len(), 1);
    assert!(same_id(reclaimed[0], &offer_id));

    Ok(())
}

#[tokio::test]
async fn test_expired_cat_partial_offer_is_left_out_of_tidying() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_alice, bob, cat_id) = setup(&mut app).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 2;

    let offer_id = app
        .make_partial_offer(MakePartialOffer {
            offered_asset: amount(Some(&cat_id), 600),
            requested_asset: amount(None, 300),
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: Some(expires_at),
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?
        .offer_id;

    wait_for_offer(&app, &offer_id, |record| {
        matches!(record.status, OfferRecordStatus::Expired)
    })
    .await?;

    pass_grace_period(&app, bob, &offer_id).await?;

    let token = app
        .get_token(GetToken {
            asset_id: Some(cat_id.clone()),
        })
        .await?
        .token
        .expect("the CAT should exist");
    assert_eq!(token.selectable_balance, Amount::u64(1000));

    // Only the change of 400 counts, for tidying up coins and for a dApp.
    assert_eq!(
        app.get_spendable_coin_count(GetSpendableCoinCount {
            asset_id: Some(cat_id.clone()),
        })
        .await?
        .count,
        1
    );

    let balance = app
        .sage
        .read()
        .await
        .get_asset_balance(GetAssetBalance {
            kind: Some(AssetCoinType::Cat),
            asset_id: Some(cat_id.clone()),
        })
        .await?;
    assert_eq!(balance.confirmed, Amount::u64(1000));
    assert_eq!(balance.spendable, Amount::u64(400));
    assert_eq!(balance.spendable_coin_count, 1);

    let combined = app
        .auto_combine_cat(AutoCombineCat {
            asset_id: cat_id.clone(),
            max_coins: 10,
            max_coin_amount: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: false,
        })
        .await?;
    assert_eq!(combined.coin_ids.len(), 1);
    assert!(!same_id(&combined.coin_ids[0], &offer_id));

    Ok(())
}
