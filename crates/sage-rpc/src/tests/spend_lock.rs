//! Requests that select coins run at the same time here, by calling the endpoints on one
//! `Sage` directly, so that nothing above them serializes the requests. When both need the
//! wallet's only spendable coin, exactly one must succeed and the other must find no coin left.
//!
//! `tokio::join!` polls the first request first, so it's the one that gets the spend lock,
//! and the outcome doesn't depend on timing. Without the lock, both requests select the coin
//! before either records it, and both succeed.

use std::{future::Future, time::Duration};

use anyhow::Result;
use sage_api::{
    Amount, BulkMintNfts, CreateDid, GetDids, GetOffers, GetPendingTransactions, GetSyncStatus,
    ImportOffer, Login, MakeOffer, OfferAmount, SendXch, SignCoinSpends, SubmitTransaction,
    TakeOffer,
};
use tokio::time::timeout;

use super::{SyncEvent, TestApp};

fn send(address: &str, auto_submit: bool) -> SendXch {
    SendXch {
        confirmed_handles: Vec::new(),
        address: address.to_string(),
        amount: Amount::u64(600),
        fee: Amount::u64(0),
        memos: Vec::new(),
        clawback: None,
        auto_submit,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    }
}

fn offer(auto_import: bool) -> MakeOffer {
    let xch = |amount| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![xch(600)],
        offered_assets: vec![xch(300)],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        auto_import,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
    }
}

#[tokio::test]
async fn repeated_cat_ids_require_matching_terms() -> Result<()> {
    let mut app = TestApp::new().await?;
    wallet_with_one_coin(&mut app).await?;
    let sage = app.sage.read().await;
    for second in [None, Some("08".repeat(32)), Some("07".repeat(32))] {
        let mut req = offer(false);
        req.require_explicit_terms = true;
        req.requested_assets = vec![
            OfferAmount {
                asset_id: Some("ab".repeat(32)),
                hidden_puzzle_hash: Some("07".repeat(32)),
                amount: Amount::u64(1),
            },
            OfferAmount {
                asset_id: Some("AB".repeat(32)),
                hidden_puzzle_hash: second.clone(),
                amount: Amount::u64(5),
            },
        ];
        let result = sage.make_offer_royalties(req).await;
        if second == Some("07".repeat(32)) {
            result?;
        } else {
            assert!(matches!(result, Err(sage::Error::OfferRevocationTerms)));
        }
    }
    Ok(())
}

#[tokio::test]
async fn requested_terms_learned_while_waiting_for_spends_require_new_approval() -> Result<()> {
    let mut app = TestApp::new().await?;
    wallet_with_one_coin(&mut app).await?;
    let sage = app.sage.read().await;
    let wallet = sage.wallet()?;
    let mut req = offer(false);
    req.require_explicit_terms = true;
    req.requested_assets[0].asset_id = Some("ab".repeat(32));
    sage.make_offer_royalties(req.clone()).await?;
    let partial = sage_api::MakePartialOffer {
        require_explicit_terms: true,
        offered_asset: req.offered_assets[0].clone(),
        requested_asset: req.requested_assets[0].clone(),
        min_requested_amount: None,
        required_fee: None,
        expires_at_second: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        coin_ids: None,
    };

    let held = wallet.lock_spends().await;
    let mut full = Box::pin(sage.make_offer(req));
    let mut partial = Box::pin(sage.make_partial_offer(partial));
    tokio::select! {
        biased;
        _ = &mut full => panic!("offer did not wait for the spend lock"),
        _ = &mut partial => panic!("partial offer did not wait for the spend lock"),
        () = std::future::ready(()) => {}
    }
    wallet
        .db
        .insert_asset(sage_database::Asset {
            hash: [0xab; 32].into(),
            kind: sage_database::AssetKind::Token,
            hidden_puzzle_hash: Some([7; 32].into()),
            name: None,
            ticker: None,
            precision: 3,
            icon_url: None,
            description: None,
            is_sensitive_content: false,
            is_visible: true,
        })
        .await?;
    drop(held);
    assert!(matches!(full.await, Err(sage::Error::OfferRevocationTerms)));
    assert!(matches!(
        partial.await,
        Err(sage::Error::OfferRevocationTerms)
    ));
    Ok(())
}

/// Runs both requests at once, failing rather than hanging if they deadlock. The requests
/// are boxed by the caller, since the endpoint futures are large.
async fn concurrently<A, B>(first: A, second: B) -> (A::Output, B::Output)
where
    A: Future,
    B: Future,
{
    timeout(Duration::from_secs(30), async {
        tokio::join!(first, second)
    })
    .await
    .expect("the requests should finish rather than deadlock")
}

/// Checks that the first request succeeded, and that the second failed because the coin was
/// already taken, rather than for some other reason.
fn assert_first_wins<A, B>(first: &sage::Result<A>, second: &sage::Result<B>) {
    if let Err(error) = first {
        panic!("the first request should succeed: {error}");
    }

    match second {
        Ok(_) => panic!("the second request should fail, since the coin is taken"),
        Err(error) => assert!(
            error.to_string().contains("only 0 XCH is spendable"),
            "the second request should find no coin left, but failed with: {error}"
        ),
    }
}

/// Logs into a new wallet with a single coin of 1000 mojos, and returns its fingerprint and
/// address.
async fn wallet_with_one_coin(app: &mut TestApp) -> Result<(u32, String)> {
    let fingerprint = app.setup_bls(1000).await?;
    app.login(Login { fingerprint }).await?;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    Ok((fingerprint, address))
}

async fn pending_transactions(app: &TestApp) -> Result<usize> {
    Ok(app
        .get_pending_transactions(GetPendingTransactions {})
        .await?
        .transactions
        .len())
}

async fn saved_offers(app: &TestApp) -> Result<usize> {
    Ok(app.get_offers(GetOffers::default()).await?.offers.len())
}

async fn wallet_with_did(app: &mut TestApp) -> Result<(String, String)> {
    let (_, address) = wallet_with_one_coin(app).await?;
    app.create_did(CreateDid {
        name: "Collection".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;
    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    Ok((address, did_id))
}

#[tokio::test]
async fn send_can_finish_while_a_bulk_mint_waits_for_nft_data() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (address, did_id) = wallet_with_did(&mut app).await?;
    let request = serde_json::from_value::<BulkMintNfts>(serde_json::json!({
        "mints": [{"data_uris": ["https://nft.invalid/image"]}],
        "did_id": did_id,
        "fee": 0
    }))?;

    let sage = app.sage.read().await;
    let mut mint = Box::pin(sage.bulk_mint_nfts(request));
    // Poll once up to the download, then hold it there regardless of how
    // quickly the name lookup fails. No response is needed.
    tokio::select! {
        biased;
        result = &mut mint => panic!("expected a pending download, got {result:?}"),
        () = std::future::ready(()) => {},
    }

    let payment = serde_json::from_value(serde_json::json!({
        "actions": [{"type": "send", "id": {"type": "xch"}, "address": address, "amount": 10}]
    }))?;
    timeout(
        Duration::from_secs(5),
        Box::pin(sage.create_transaction(payment)),
    )
    .await??;

    // A second mint, even through create_transaction, waits for the first
    // without holding up a payment.
    let action = serde_json::from_value(serde_json::json!({
        "actions": [{"type": "mint_nft", "parent_id": {"type": "existing", "asset_id": did_id}}]
    }))?;
    tokio::select! {
        biased;
        result = Box::pin(sage.create_transaction(action)) => panic!("second mint finished: {result:?}"),
        result = timeout(Duration::from_secs(5), Box::pin(sage.send_xch(send(&address, true)))) => {
            result.expect("the send should not wait for an NFT download")?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_mint_and_payment_only_spend_the_coin_once() -> Result<()> {
    for mint_first in [false, true] {
        let mut app = TestApp::new().await?;
        let (address, did_id) = wallet_with_did(&mut app).await?;
        let request = serde_json::from_value(serde_json::json!({
            "mints": [{}],
            "did_id": did_id,
            "fee": 400,
            "auto_submit": true
        }))?;
        let sage = app.sage.read().await;
        let payment = Box::pin(sage.send_xch(send(&address, true)));
        let mint = Box::pin(sage.bulk_mint_nfts(request));
        if mint_first {
            let (minted, sent) = concurrently(mint, payment).await;
            assert_first_wins(&minted, &sent);
        } else {
            let (sent, minted) = concurrently(payment, mint).await;
            assert_first_wins(&sent, &minted);
        }
    }
    Ok(())
}

#[tokio::test]
async fn bulk_mint_rechecks_handle_destinations_and_last_sent_addresses() -> Result<()> {
    use super::recipients::{address, confirm, puzzle_hash, store_handle, stored_handle};
    let mut app = TestApp::new().await?;
    let (_, did_id) = wallet_with_did(&mut app).await?;
    let before = pending_transactions(&app).await?;
    let wallet = app.sage.read().await.wallet()?;
    let mut lookups = app.xchandles.pause_replies();

    for (auto_submit, current, last_sent) in [
        (true, 2, None),
        (true, 1, Some(puzzle_hash(2))),
        (false, 1, Some(puzzle_hash(2))),
    ] {
        store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
        store_handle(&app, "bob", puzzle_hash(3), |_| {}).await?;
        let request = serde_json::from_value(serde_json::json!({
            "mints": [{"address": "@alice", "royalty_address": "@bob"}],
            "did_id": did_id,
            "fee": 0,
            "auto_submit": auto_submit
        }))?;
        // Bob moved. Alice either moved too, or a payment to a different
        // address completed while the mint was being prepared.
        let change = async {
            for _ in 0..2 {
                lookups.recv().await.unwrap().send(()).unwrap();
            }
            let resume = lookups.recv().await.unwrap();
            tokio::select! {
                biased;
                _ = wallet.lock_spends() => panic!("destinations must be rechecked under the spend lock"),
                () = std::future::ready(()) => (),
            }
            store_handle(&app, "bob", puzzle_hash(4), |_| {}).await?;
            store_handle(&app, "alice", puzzle_hash(current), |row| {
                row.last_sent_puzzle_hash = last_sent;
            })
            .await?;
            resume.send(()).unwrap();
            lookups.recv().await.unwrap().send(()).unwrap();
            anyhow::Ok(())
        };
        let sage = app.sage.read().await;
        let mut mint = Box::pin(sage.bulk_mint_nfts(request));
        tokio::select! {
            result = &mut mint => panic!("mint finished before the second lookup: {result:?}"),
            result = timeout(Duration::from_secs(5), change) => result??,
        }
        let sage::Error::Recipients(errors) = mint.await.unwrap_err() else {
            panic!("expected a changed recipient");
        };
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(errors[0].handle.as_deref(), Some("alice"));
        assert_eq!(errors[1].handle.as_deref(), Some("bob"));
        assert_eq!(errors[0].previous_address, Some(address(3 - current)));
        assert_eq!(errors[0].address, Some(address(current)));
        assert_eq!(errors[1].previous_address, Some(address(3)));
        assert_eq!(errors[1].address, Some(address(4)));
        assert!(
            errors
                .iter()
                .all(|error| error.kind == sage_api::RecipientErrorKind::Changed)
        );
        assert_eq!(
            stored_handle(&app, "alice").await?.last_sent_puzzle_hash,
            last_sent
        );
        assert_eq!(pending_transactions(&app).await?, before);
    }

    // Allow the draft with explicit confirmation. Save other drafts while the
    // final check is in flight, before the caller receives the preview.
    let request = serde_json::from_value(serde_json::json!({
        "mints": [{"address": "@alice"}],
        "did_id": did_id,
        "fee": 0,
        "confirmed_handles": [confirm("alice", address(1))]
    }))?;
    let response = {
        let sage = app.sage.read().await;
        let save_drafts = async {
            lookups.recv().await.unwrap().send(()).unwrap();
            let resume = lookups.recv().await.unwrap();
            for key in 0..64 {
                wallet
                    .db
                    .save_pending_handle_sends(puzzle_hash(key), &[("bob", puzzle_hash(3))])
                    .await
                    .unwrap();
            }
            resume
        };
        let mut preview = Box::pin(sage.bulk_mint_nfts(request));
        let resume = tokio::select! {
            result = &mut preview => panic!("expected a pending preview: {result:?}"),
            result = timeout(Duration::from_secs(5), save_drafts) => result?,
        };
        // summarize needs the peak. It must already be done by the final
        // handle check, so holding the peak lock must not stall this draft.
        let _peak = sage.peer_state.lock().await;
        resume.send(()).unwrap();
        drop(lookups);
        timeout(Duration::from_secs(5), preview).await??
    };
    assert_eq!(response.nft_ids.len(), 1);
    assert_eq!(response.summary.handles.len(), 1);
    assert_eq!(response.summary.handles[0].handle, "alice");
    assert_eq!(response.summary.handles[0].address, address(1));

    store_handle(&app, "alice", puzzle_hash(3), |_| {}).await?;
    let err = app
        .sign_coin_spends(SignCoinSpends {
            coin_spends: response.coin_spends,
            auto_submit: true,
            partial: false,
            aggregated_signature: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        super::recipients::error_body(&err).1["recipients"][0]["kind"],
        "changed"
    );
    assert_eq!(pending_transactions(&app).await?, before);
    Ok(())
}

#[tokio::test]
async fn matching_address_only_mint_preserves_the_handle_warning() -> Result<()> {
    use super::recipients::{address, confirm, puzzle_hash, store_handle, stored_handle};

    let mut app = TestApp::new().await?;
    let (_, did_id) = wallet_with_did(&mut app).await?;
    app.set_transaction_expiration(sage_api::SetTransactionExpiration { seconds: 0 })
        .await?;
    store_handle(&app, "alice", puzzle_hash(1), |row| {
        row.last_sent_puzzle_hash = Some(puzzle_hash(2));
    })
    .await?;
    let draft = app
        .bulk_mint_nfts(serde_json::from_value(serde_json::json!({
            "mints": [{"address": "@alice"}],
            "did_id": did_id,
            "fee": 0,
            "confirmed_handles": [confirm("alice", address(1))]
        }))?)
        .await?;
    let direct = app
        .bulk_mint_nfts(serde_json::from_value(serde_json::json!({
            "mints": [{"address": address(1)}],
            "did_id": did_id,
            "fee": 0
        }))?)
        .await?;
    // Matching spends need not be returned in the same order.
    let sorted = |spends: &[sage_api::CoinSpendJson]| {
        let mut encoded = spends
            .iter()
            .map(serde_json::to_string)
            .collect::<serde_json::Result<Vec<_>>>()?;
        encoded.sort_unstable();
        anyhow::Ok(encoded)
    };
    assert_eq!(sorted(&draft.coin_spends)?, sorted(&direct.coin_spends)?);
    app.sign_coin_spends(SignCoinSpends {
        coin_spends: direct.coin_spends,
        auto_submit: true,
        partial: false,
        aggregated_signature: None,
    })
    .await?;
    assert_eq!(
        stored_handle(&app, "alice").await?.last_sent_puzzle_hash,
        Some(puzzle_hash(2))
    );
    Ok(())
}

#[tokio::test]
async fn bulk_mint_releases_the_spend_lock_before_loading_the_preview() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, did_id) = wallet_with_did(&mut app).await?;
    let request = serde_json::from_value(serde_json::json!({
        "mints": [{"data_hash": "01".repeat(32)}],
        "did_id": did_id,
        "fee": 0
    }))?;
    let sage = app.sage.read().await;
    let wallet = sage.wallet()?;
    // With no fee rate, the first peak lookup is in summarize. Stop it
    // there, before it can fetch the NFT preview by hash.
    let _peak = sage.peer_state.lock().await;
    let mut preview = Box::pin(sage.bulk_mint_nfts(request));
    tokio::select! {
        biased;
        result = &mut preview => panic!("expected a pending preview: {result:?}"),
        guard = timeout(Duration::from_secs(5), wallet.lock_spends()) => {
            drop(guard.expect("the preview should not hold up other spends"));
        }
    }

    // Retain the mint lock until the preview releases its downloaded files.
    let invalid = serde_json::from_value(serde_json::json!({
        "mints": [{"data_hash": "00"}],
        "did_id": did_id,
        "fee": 0
    }))?;
    let mut next = Box::pin(sage.bulk_mint_nfts(invalid));
    tokio::select! {
        biased;
        result = &mut next => panic!("second mint started during preview: {result:?}"),
        () = std::future::ready(()) => (),
    }
    drop(preview);
    assert!(matches!(
        timeout(Duration::from_secs(5), next).await?,
        Err(sage::Error::InvalidHash(_))
    ));
    Ok(())
}

#[tokio::test]
async fn concurrent_sends_dont_select_the_same_coin() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, address) = wallet_with_one_coin(&mut app).await?;

    let (first, second) = {
        let sage = app.sage.read().await;
        concurrently(
            Box::pin(sage.send_xch(send(&address, true))),
            Box::pin(sage.send_xch(send(&address, true))),
        )
        .await
    };

    assert_first_wins(&first, &second);
    assert_eq!(pending_transactions(&app).await?, 1);

    Ok(())
}

#[tokio::test]
async fn send_doesnt_spend_a_coin_locked_by_a_concurrent_offer() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, address) = wallet_with_one_coin(&mut app).await?;

    let (made, sent) = {
        let sage = app.sage.read().await;
        concurrently(
            Box::pin(sage.make_offer(offer(true))),
            Box::pin(sage.send_xch(send(&address, true))),
        )
        .await
    };

    assert_first_wins(&made, &sent);
    assert_eq!(saved_offers(&app).await?, 1);
    assert_eq!(pending_transactions(&app).await?, 0);

    Ok(())
}

#[tokio::test]
async fn send_doesnt_select_a_coin_a_concurrent_submission_spends() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, address) = wallet_with_one_coin(&mut app).await?;

    let coin_spends = app.send_xch(send(&address, false)).await?.coin_spends;
    let spend_bundle = app
        .sign_coin_spends(SignCoinSpends {
            coin_spends,
            auto_submit: false,
            partial: false,
            aggregated_signature: None,
        })
        .await?
        .spend_bundle;

    let (submitted, sent) = {
        let sage = app.sage.read().await;
        concurrently(
            Box::pin(sage.submit_transaction(SubmitTransaction { spend_bundle })),
            Box::pin(sage.send_xch(send(&address, true))),
        )
        .await
    };

    assert_first_wins(&submitted, &sent);
    assert_eq!(pending_transactions(&app).await?, 1);

    Ok(())
}

#[tokio::test]
async fn send_doesnt_spend_a_coin_locked_by_a_concurrent_import() -> Result<()> {
    let mut app = TestApp::new().await?;
    let (_, address) = wallet_with_one_coin(&mut app).await?;

    let encoded = app.make_offer(offer(false)).await?.offer;

    let (imported, sent) = {
        let sage = app.sage.read().await;
        concurrently(
            Box::pin(sage.import_offer(ImportOffer { offer: encoded })),
            Box::pin(sage.send_xch(send(&address, true))),
        )
        .await
    };

    assert_first_wins(&imported, &sent);
    assert_eq!(saved_offers(&app).await?, 1);
    assert_eq!(pending_transactions(&app).await?, 0);

    Ok(())
}

#[tokio::test]
async fn send_doesnt_select_a_coin_a_concurrent_take_spends() -> Result<()> {
    let mut app = TestApp::new().await?;

    // The maker asks for 600, which the taker can only pay with its 1000 mojo coin.
    let (maker, _) = wallet_with_one_coin(&mut app).await?;
    let (taker, address) = wallet_with_one_coin(&mut app).await?;

    // A repeat login at the same checkpoint may have no coin updates.
    app.login(Login { fingerprint: maker }).await?;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;
    let encoded = app.make_offer(offer(false)).await?.offer;

    app.login(Login { fingerprint: taker }).await?;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let (taken, sent) = {
        let sage = app.sage.read().await;
        concurrently(
            Box::pin(sage.take_offer(TakeOffer {
                amount: None,
                offer: encoded,
                fee: Amount::u64(0),
                auto_submit: true,
                fee_per_cost: None,
            })),
            Box::pin(sage.send_xch(send(&address, true))),
        )
        .await
    };

    assert_first_wins(&taken, &sent);
    assert_eq!(pending_transactions(&app).await?, 1);

    Ok(())
}
