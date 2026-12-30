use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use axum::http::StatusCode;
use chia_wallet_sdk::{prelude::*, utils::Address};
use sage_api::{
    Amount, BulkSendXch, HandleConfirmation, Login, MakeOffer, OfferAmount, OfferHandleStatus,
    SendXch, SetTransactionExpiration, SignCoinSpends, SubmitTransaction, TakeOffer,
    TransactionResponse, ViewOffer, wallet_connect::SendTransactionImmediately,
};
use sage_database::{XchandleRow, XchandleStatus};
use sage_wallet::SyncEvent;
use serde_json::Value;

use super::{TestApp, mint_mutable_nft, mint_mutable_nft_named};

pub(super) fn puzzle_hash(byte: u8) -> Bytes32 {
    Bytes32::new([byte; 32])
}

pub(super) fn address(byte: u8) -> String {
    Address::new(puzzle_hash(byte), "txch".to_string())
        .encode()
        .expect("valid address")
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time before epoch")
        .as_secs()
}

pub(super) fn confirm(handle: &str, address: String) -> HandleConfirmation {
    HandleConfirmation {
        handle: handle.to_string(),
        address,
    }
}

pub(super) fn send(
    address: &str,
    confirmed_handles: Vec<HandleConfirmation>,
    auto_submit: bool,
) -> SendXch {
    SendXch {
        address: address.to_string(),
        amount: Amount::u64(100),
        fee: Amount::u64(0),
        memos: vec![],
        clawback: None,
        auto_submit,
        coin_ids: None,
        confirmed_handles,
        fee_per_cost: None,
        deduct_fee: false,
    }
}

async fn registry_launcher_id(app: &TestApp) -> Bytes32 {
    app.sage
        .read()
        .await
        .network()
        .xchandles()
        .expect("missing XCHandles deployment")
        .registry_launcher_id
}

/// Stores a mapping as if it had been verified a minute ago. The test API is unavailable
/// unless a response is configured, so lookups fall back to it.
pub(super) async fn store_handle(
    app: &TestApp,
    handle: &str,
    resolved_puzzle_hash: Bytes32,
    edit: impl FnOnce(&mut XchandleRow),
) -> Result<()> {
    let now = now();

    let mut row = XchandleRow {
        registry_launcher_id: registry_launcher_id(app).await,
        handle: handle.to_string(),
        handle_hash: Bytes32::default(),
        owner_launcher_id: Bytes32::default(),
        resolved_launcher_id: Bytes32::default(),
        resolved_puzzle_hash,
        expiration: now + 365 * 24 * 60 * 60,
        slot_coin_id: Bytes32::default(),
        slot_counter: 0,
        slot_left_handle_hash: Bytes32::default(),
        slot_right_handle_hash: Bytes32::default(),
        slot_parent_id: Bytes32::default(),
        slot_parent_parent_id: Bytes32::default(),
        slot_parent_inner_puzzle_hash: Bytes32::default(),
        slot_confirmation_height: 10,
        resolved_coin_id: Bytes32::default(),
        resolved_confirmation_height: 20,
        indexed_height: 0,
        verified_height: 0,
        verified_timestamp: now - 60,
        last_verified_at: now - 60,
        status: XchandleStatus::Verified,
        status_reason: None,
        previous_resolved_launcher_id: None,
        previous_resolved_puzzle_hash: None,
        last_sent_puzzle_hash: None,
    };

    edit(&mut row);

    let wallet = app.sage.read().await.wallet()?;
    wallet.shared_db.upsert_xchandle(&row).await?;

    Ok(())
}

pub(super) async fn stored_handle(app: &TestApp, handle: &str) -> Result<XchandleRow> {
    let registry_launcher_id = registry_launcher_id(app).await;
    let wallet = app.sage.read().await.wallet()?;

    Ok(wallet
        .shared_db
        .xchandle(registry_launcher_id, handle)
        .await?
        .expect("missing handle mapping"))
}

/// The status and JSON body of a failed request.
pub(super) fn error_body(error: &anyhow::Error) -> (StatusCode, Value) {
    let message = error.to_string();
    let status = if message.contains("status 409") {
        StatusCode::CONFLICT
    } else if message.contains("status 400") {
        StatusCode::BAD_REQUEST
    } else {
        panic!("unexpected error: {message}");
    };

    let body = &message[message.find('{').expect("missing JSON body")..];
    (
        status,
        serde_json::from_str(body).expect("invalid JSON body"),
    )
}

fn recipient_kinds(body: &Value) -> Vec<&str> {
    body["recipients"]
        .as_array()
        .expect("missing recipient errors")
        .iter()
        .map(|recipient| recipient["kind"].as_str().expect("missing kind"))
        .collect()
}

fn pays(response: &TransactionResponse, address: &str) -> bool {
    response
        .summary
        .inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .any(|output| output.address == address)
}

pub(super) async fn funded_app() -> Result<TestApp> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;
    Ok(app)
}

fn sign_draft(draft: &TransactionResponse, auto_submit: bool) -> SignCoinSpends {
    SignCoinSpends {
        coin_spends: draft.coin_spends.clone(),
        auto_submit,
        partial: false,
        aggregated_signature: None,
    }
}

async fn two_wallets() -> Result<(TestApp, u32, u32)> {
    let mut app = TestApp::new().await?;
    let first = app.setup_bls(1000).await?;
    let other = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: first }).await?;
    app.wait_for_coins().await;
    Ok((app, first, other))
}

async fn switch_away_and_back(app: &mut TestApp, first: u32, other: u32) -> Result<()> {
    for fingerprint in [other, first] {
        app.login(Login { fingerprint }).await?;
        app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;
    }
    Ok(())
}

pub(super) async fn wallet_pool(app: &TestApp, fingerprint: u32) -> Result<sqlx::SqlitePool> {
    Ok(app
        .sage
        .read()
        .await
        .connect_to_database(fingerprint)
        .await?)
}

pub(super) async fn pending_handle_count(pool: &sqlx::SqlitePool) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM pending_handle_sends")
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn test_send_to_handle_records_last_sent_address() -> Result<()> {
    let mut app = funded_app().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;

    let response = app.send_xch(send("@alice", vec![], false)).await?;

    // The summary shows the handle with the address it resolved to, which is what's paid.
    assert_eq!(response.summary.handles.len(), 1);
    let handle = &response.summary.handles[0];
    assert_eq!(handle.handle, "alice");
    assert_eq!(handle.address, address(1));
    assert!(handle.cached);
    assert_eq!(handle.changed_from, None);
    // The resolved singleton moved after the slot was last updated.
    assert_eq!(handle.updated_height, 20);
    assert!(pays(&response, &address(1)));

    // A draft is tracked locally but doesn't update the last sent address.
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let pool = wallet_pool(&app, fingerprint).await?;
    assert_eq!(pending_handle_count(&pool).await?, 1);
    assert_eq!(
        stored_handle(&app, "alice").await?.last_sent_puzzle_hash,
        None
    );

    app.sign_coin_spends(sign_draft(&response, true)).await?;
    app.wait_for_coins().await;

    assert_eq!(pending_handle_count(&pool).await?, 0);
    assert_eq!(
        stored_handle(&app, "alice").await?.last_sent_puzzle_hash,
        Some(puzzle_hash(1))
    );

    // Sending to the same address again doesn't need to be confirmed, and surrounding
    // whitespace is ignored.
    app.send_xch(send("@alice", vec![], false)).await?;
    app.send_xch(send(" @alice ", vec![], false)).await?;

    Ok(())
}

#[tokio::test]
async fn test_changed_handle_requires_confirmation() -> Result<()> {
    let mut app = funded_app().await?;

    // The handle was verified as resolving to one address, and now resolves to another.
    store_handle(&app, "alice", puzzle_hash(2), |row| {
        row.previous_resolved_launcher_id = Some(Bytes32::default());
        row.previous_resolved_puzzle_hash = Some(puzzle_hash(1));
    })
    .await?;

    let error = app
        .send_xch(send("@alice", vec![], true))
        .await
        .unwrap_err();
    let (status, body) = error_body(&error);
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["kind"], "recipient");
    assert_eq!(recipient_kinds(&body), ["changed"]);
    assert_eq!(body["recipients"][0]["handle"], "alice");
    assert_eq!(body["recipients"][0]["address"], address(2));
    assert_eq!(body["recipients"][0]["previous_address"], address(1));

    // Confirming the address it used to resolve to doesn't help.
    let error = app
        .send_xch(send("@alice", vec![confirm("alice", address(1))], true))
        .await
        .unwrap_err();
    assert_eq!(error_body(&error).0, StatusCode::CONFLICT);

    // Confirming the new address does, and acknowledges the change once it's submitted.
    app.send_xch(send("@alice", vec![confirm("@alice", address(2))], true))
        .await?;
    app.wait_for_coins().await;

    let row = stored_handle(&app, "alice").await?;
    assert_eq!(row.previous_resolved_puzzle_hash, None);
    assert_eq!(row.last_sent_puzzle_hash, Some(puzzle_hash(2)));

    app.send_xch(send("@alice", vec![], false)).await?;

    // A handle which resolves to a different address than the one last sent to also needs
    // to be confirmed, even if the change was already acknowledged.
    store_handle(&app, "bob", puzzle_hash(3), |row| {
        row.last_sent_puzzle_hash = Some(puzzle_hash(4));
    })
    .await?;

    let error = app.send_xch(send("@bob", vec![], false)).await.unwrap_err();
    let (status, body) = error_body(&error);
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["recipients"][0]["previous_address"], address(4));
    assert_eq!(body["recipients"][0]["address"], address(3));

    Ok(())
}

#[tokio::test]
async fn test_handle_changed_before_submission_is_not_submitted() -> Result<()> {
    let app = funded_app().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;

    let response = app.send_xch(send("@alice", vec![], false)).await?;

    check_moved_handle(&app, response).await
}

#[tokio::test]
async fn test_vault_key_refresh_rechecks_handle_before_submission() -> Result<()> {
    use super::{
        vault_keys::delete,
        vault_transactions::setup,
        vaults::{mnemonic, secret_key, wait_until_confirmed},
    };

    let (app, _, _) = setup().await?;
    wait_until_confirmed(&app, 2_000).await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
    let response = app.send_xch(send("@alice", vec![], false)).await?;

    // The vault can still sign the payment after adding and removing a recovery key.
    app.add_vault_key(sage_api::AddVaultKey {
        key: mnemonic(2).to_string(),
    })
    .await?;
    app.delete_key(delete(secret_key(2).public_key().get_fingerprint()))
        .await?;
    check_moved_handle(&app, response).await
}

async fn check_moved_handle(app: &TestApp, response: TransactionResponse) -> Result<()> {
    // The handle changes hands between the transaction being reviewed and approved.
    store_handle(app, "alice", puzzle_hash(2), |row| {
        row.previous_resolved_launcher_id = Some(Bytes32::default());
        row.previous_resolved_puzzle_hash = Some(puzzle_hash(1));
    })
    .await?;

    let sign = || sign_draft(&response, true);

    assert_changed_handle_rejected("alice", app.sign_coin_spends(sign()).await);
    // Retrying must check the very same transaction again.
    assert_changed_handle_rejected("alice", app.sign_coin_spends(sign()).await);

    assert_eq!(
        stored_handle(app, "alice").await?.last_sent_puzzle_hash,
        None
    );

    Ok(())
}

#[tokio::test]
async fn test_old_handle_draft_is_rechecked_after_64_more_payments() -> Result<()> {
    let app = funded_app().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
    let first = app.send_xch(send("@alice", vec![], false)).await?;

    for amount in 101..=164 {
        let mut payment = send("@alice", vec![], false);
        payment.amount = Amount::u64(amount);
        app.send_xch(payment).await?;
    }

    store_handle(&app, "alice", puzzle_hash(2), |_| {}).await?;
    let submitted = app.sign_coin_spends(sign_draft(&first, true)).await;
    assert_changed_handle_rejected("alice", submitted);
    Ok(())
}

#[tokio::test]
async fn test_handle_draft_is_rechecked_after_wallet_switch() -> Result<()> {
    let (mut app, first, other) = two_wallets().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
    let draft = app.send_xch(send("@alice", vec![], false)).await?;

    let signed = app.sign_coin_spends(sign_draft(&draft, false)).await?;

    assert_eq!(
        pending_handle_count(&wallet_pool(&app, other).await?).await?,
        0
    );
    switch_away_and_back(&mut app, first, other).await?;
    store_handle(&app, "alice", puzzle_hash(2), |_| {}).await?;
    let submitted = app
        .submit_transaction(SubmitTransaction {
            spend_bundle: signed.spend_bundle,
        })
        .await;
    assert_changed_handle_rejected("alice", submitted);
    assert_eq!(
        pending_handle_count(&wallet_pool(&app, first).await?).await?,
        1
    );
    Ok(())
}

fn assert_changed_handle_rejected<T>(handle: &str, submitted: Result<T>) {
    let Err(error) = submitted else {
        panic!("Sage accepted a handle payment to the previously resolved address");
    };
    let (status, body) = error_body(&error);
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(recipient_kinds(&body), ["changed"]);
    assert_eq!(body["recipients"][0]["handle"], handle);
    assert_eq!(body["recipients"][0]["previous_address"], address(1));
    assert_eq!(body["recipients"][0]["address"], address(2));
    let reason = body["recipients"][0]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("Create the transaction again"), "{reason}");
}

/// Independent builds have different version remarks even with expiry disabled.
/// Replay another review of the exact spends already registered by the endpoint.
pub(super) async fn review_same_draft(app: &TestApp, recipients: &[(&str, Bytes32)]) -> Result<()> {
    let wallet = app.sage.read().await.wallet()?;
    let pool = wallet_pool(app, wallet.fingerprint).await?;
    let keys: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT DISTINCT spend_key FROM pending_handle_sends")
            .fetch_all(&pool)
            .await?;
    assert_eq!(keys.len(), 1);
    let key = Bytes32::try_from(keys[0].as_slice())?;
    wallet.db.save_pending_handle_sends(key, recipients).await?;
    Ok(())
}

#[tokio::test]
async fn test_identical_handle_drafts_preserve_the_change_warning() -> Result<()> {
    check_matching_drafts(&[("bob", puzzle_hash(1))]).await
}

#[tokio::test]
async fn test_address_draft_matching_a_handle_preserves_the_warning() -> Result<()> {
    check_matching_drafts(&[]).await
}

async fn check_matching_drafts(recipients: &[(&str, Bytes32)]) -> Result<()> {
    let (mut app, fingerprint, other) = two_wallets().await?;
    let changed = |row: &mut XchandleRow| {
        row.previous_resolved_launcher_id = Some(Bytes32::default());
        row.previous_resolved_puzzle_hash = Some(puzzle_hash(3));
    };
    store_handle(&app, "alice", puzzle_hash(1), changed).await?;
    store_handle(&app, "bob", puzzle_hash(1), |_| {}).await?;
    let first = app
        .send_xch(send("@alice", vec![confirm("alice", address(1))], false))
        .await?;
    switch_away_and_back(&mut app, fingerprint, other).await?;
    review_same_draft(&app, recipients).await?;

    // The first draft must still be checked, even though we cannot tell
    // which of these two payments the user meant to approve.
    store_handle(&app, "alice", puzzle_hash(2), |_| {}).await?;
    assert_changed_handle_rejected(
        "alice",
        app.sign_coin_spends(sign_draft(&first, true)).await,
    );
    store_handle(&app, "alice", puzzle_hash(1), changed).await?;
    if !recipients.is_empty() {
        store_handle(&app, "bob", puzzle_hash(2), |_| {}).await?;
        assert_changed_handle_rejected("bob", app.sign_coin_spends(sign_draft(&first, true)).await);
        store_handle(&app, "bob", puzzle_hash(1), |_| {}).await?;
    }
    app.sign_coin_spends(sign_draft(&first, true)).await?;
    let alice = stored_handle(&app, "alice").await?;
    assert_eq!(alice.last_sent_puzzle_hash, None);
    assert_eq!(alice.previous_resolved_puzzle_hash, Some(puzzle_hash(3)));
    assert_eq!(
        stored_handle(&app, "bob").await?.last_sent_puzzle_hash,
        None
    );
    let pool = wallet_pool(&app, fingerprint).await?;
    assert_eq!(pending_handle_count(&pool).await?, 0);
    Ok(())
}

#[tokio::test]
async fn test_auto_submit_keeps_an_independently_versioned_draft() -> Result<()> {
    let app = funded_app().await?;
    app.set_transaction_expiration(SetTransactionExpiration { seconds: 0 })
        .await?;
    store_handle(&app, "alice", puzzle_hash(1), |row| {
        row.previous_resolved_launcher_id = Some(Bytes32::default());
        row.previous_resolved_puzzle_hash = Some(puzzle_hash(3));
    })
    .await?;
    let draft = app
        .send_xch(send("@alice", vec![confirm("alice", address(1))], false))
        .await?;
    let queued = app.send_xch(send(&address(1), vec![], true)).await?;
    assert_ne!(
        serde_json::to_value(&draft.coin_spends)?,
        serde_json::to_value(&queued.coin_spends)?
    );
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let pool = wallet_pool(&app, fingerprint).await?;
    assert_eq!(pending_handle_count(&pool).await?, 1);
    let alice = stored_handle(&app, "alice").await?;
    assert_eq!(alice.last_sent_puzzle_hash, None);
    assert_eq!(alice.previous_resolved_puzzle_hash, Some(puzzle_hash(3)));
    Ok(())
}

#[tokio::test]
async fn test_cleanup_failure_does_not_fail_a_queued_payment() -> Result<()> {
    let mut app = funded_app().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
    let draft = app.send_xch(send("@alice", vec![], false)).await?;
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let pool = wallet_pool(&app, fingerprint).await?;
    sqlx::query(
        "CREATE TRIGGER reject_cleanup BEFORE DELETE ON pending_handle_sends
         BEGIN SELECT RAISE(ABORT, 'test cleanup failure'); END",
    )
    .execute(&pool)
    .await?;
    let height = app.sim.lock().await.height();
    app.sign_coin_spends(sign_draft(&draft, true)).await?;
    app.wait_for_coins().await;
    assert!(app.sim.lock().await.height() > height);
    assert_eq!(pending_handle_count(&pool).await?, 1);
    Ok(())
}

async fn signed_handle_payment(app: &TestApp) -> Result<SendTransactionImmediately> {
    store_handle(app, "alice", puzzle_hash(1), |_| {}).await?;
    let draft = app.send_xch(send("@alice", vec![], false)).await?;
    let signed = app.sign_coin_spends(sign_draft(&draft, false)).await?;
    Ok(SendTransactionImmediately {
        spend_bundle: serde_json::from_value(serde_json::to_value(signed.spend_bundle)?)?,
    })
}

#[tokio::test]
async fn test_expired_handle_payment_skips_lookup_before_immediate_submission() -> Result<()> {
    let app = funded_app().await?;
    let wallet = app.sage.read().await.wallet()?;
    wallet.set_transaction_expiration(1);
    let request = signed_handle_payment(&app).await?;
    let requests = app.xchandles.request_count();
    assert!(requests > 0);
    super::wait_until(now() + 1).await?;
    let response = app
        .sage
        .read()
        .await
        .send_transaction_immediately(request)
        .await?;
    assert_eq!(app.xchandles.request_count(), requests);
    assert_eq!(response.status, 3);
    assert_eq!(
        pending_handle_count(&wallet_pool(&app, wallet.fingerprint).await?).await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn test_immediate_submission_rechecks_a_signed_handle_payment() -> Result<()> {
    let app = funded_app().await?;
    check_immediate_handle_payment(&app).await
}

#[tokio::test]
async fn test_immediate_vault_submission_rechecks_before_queueing_or_broadcast() -> Result<()> {
    let (app, _, _) = super::vault_transactions::setup().await?;
    super::vaults::wait_until_confirmed(&app, 2_000).await?;
    check_immediate_handle_payment(&app).await
}

async fn check_immediate_handle_payment(app: &TestApp) -> Result<()> {
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let pool = wallet_pool(app, fingerprint).await?;
    let request = signed_handle_payment(app).await?;
    assert_eq!(pending_handle_count(&pool).await?, 1);
    store_handle(app, "alice", puzzle_hash(2), |_| {}).await?;
    let height = app.sim.lock().await.height();
    let response = app
        .sage
        .read()
        .await
        .send_transaction_immediately(request.clone())
        .await?;
    assert_eq!(
        app.sim.lock().await.height(),
        height,
        "sent to a peer before checking the recipient"
    );
    assert_eq!(response.status, 3);
    assert!(
        app.get_pending_transactions(sage_api::GetPendingTransactions {})
            .await?
            .transactions
            .is_empty()
    );
    assert_eq!(pending_handle_count(&pool).await?, 1);
    assert_eq!(
        response.error.as_deref(),
        Some("Could not verify transaction recipients")
    );
    store_handle(app, "alice", puzzle_hash(1), |_| {}).await?;
    let retry = app
        .sage
        .read()
        .await
        .send_transaction_immediately(request)
        .await?;
    assert_eq!(retry.status, 1);
    assert_eq!(pending_handle_count(&pool).await?, 0);
    assert_eq!(
        stored_handle(app, "alice").await?.last_sent_puzzle_hash,
        Some(puzzle_hash(1))
    );
    Ok(())
}

#[tokio::test]
async fn test_submission_failure_keeps_the_recipient_check() -> Result<()> {
    let app = funded_app().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
    let draft = app.send_xch(send("@alice", vec![], false)).await?;
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let pool = wallet_pool(&app, fingerprint).await?;
    sqlx::query(
        "CREATE TRIGGER reject_submission BEFORE INSERT ON mempool_items
         BEGIN SELECT RAISE(ABORT, 'test queue failure'); END",
    )
    .execute(&pool)
    .await?;
    let sign = || sign_draft(&draft, true);
    let error = app.sign_coin_spends(sign()).await.unwrap_err();
    assert!(error.to_string().contains("test queue failure"), "{error}");
    sqlx::query("DROP TRIGGER reject_submission")
        .execute(&pool)
        .await?;
    store_handle(&app, "alice", puzzle_hash(2), |_| {}).await?;
    assert_changed_handle_rejected("alice", app.sign_coin_spends(sign()).await);
    Ok(())
}

#[tokio::test]
async fn test_save_handle_recipients_is_atomic() -> Result<()> {
    let app = funded_app().await?;
    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;
    store_handle(&app, "bob", puzzle_hash(2), |_| {}).await?;
    let fingerprint = app.sage.read().await.wallet()?.fingerprint;
    let pool = wallet_pool(&app, fingerprint).await?;
    sqlx::query(
        "CREATE TRIGGER reject_second BEFORE INSERT ON pending_handle_sends
         WHEN EXISTS (SELECT 1 FROM pending_handle_sends)
         BEGIN SELECT RAISE(ABORT, 'test draft failure'); END",
    )
    .execute(&pool)
    .await?;
    let error = app
        .bulk_send_xch(BulkSendXch {
            addresses: vec!["@alice".to_string(), "@bob".to_string()],
            amount: Amount::u64(100),
            fee: Amount::u64(0),
            memos: vec![],
            auto_submit: false,
            confirmed_handles: vec![],
            fee_per_cost: None,
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("test draft failure"), "{error}");
    assert_eq!(pending_handle_count(&pool).await?, 0);
    Ok(())
}

#[tokio::test]
async fn test_bulk_send_reports_each_recipient() -> Result<()> {
    let app = funded_app().await?;

    store_handle(&app, "alice", puzzle_hash(1), |_| {}).await?;

    // Mappings which can't be used offline.
    store_handle(&app, "stale", puzzle_hash(2), |row| {
        row.status = XchandleStatus::Stale;
    })
    .await?;
    store_handle(&app, "old", puzzle_hash(3), |row| {
        row.last_verified_at = now() - 2 * 24 * 60 * 60;
    })
    .await?;

    app.xchandles.respond(
        "/handle/nobody",
        StatusCode::NOT_FOUND,
        r#"{"code":"handle_not_found","message":"Handle not found"}"#,
    );

    let mainnet_address = Address::new(puzzle_hash(5), "xch".to_string()).encode()?;

    let bulk = |addresses: Vec<String>| BulkSendXch {
        addresses,
        amount: Amount::u64(10),
        fee: Amount::u64(0),
        memos: vec![],
        auto_submit: false,
        confirmed_handles: vec![],
        fee_per_cost: None,
    };

    let error = app
        .bulk_send_xch(bulk(vec![
            "@alice".to_string(),
            "@nobody".to_string(),
            "@uncached".to_string(),
            "@Al".to_string(),
            mainnet_address.clone(),
            "@stale".to_string(),
            "@old".to_string(),
            address(6),
        ]))
        .await
        .unwrap_err();

    let (status, body) = error_body(&error);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        recipient_kinds(&body),
        [
            "not_registered",
            "unavailable",
            "invalid",
            "invalid",
            "unavailable",
            "unavailable",
        ]
    );
    let recipients = body["recipients"].as_array().expect("missing recipients");
    assert_eq!(recipients[0]["recipient"], "@nobody");
    assert_eq!(recipients[3]["recipient"], mainnet_address);

    // Handles and addresses can be mixed.
    let response = app
        .bulk_send_xch(bulk(vec!["@alice".to_string(), address(6)]))
        .await?;
    assert_eq!(response.summary.handles.len(), 1);
    assert!(pays(&response, &address(1)));
    assert!(pays(&response, &address(6)));

    Ok(())
}

#[tokio::test]
async fn test_raw_address_errors_are_unchanged() -> Result<()> {
    let app = funded_app().await?;

    let mainnet_address = Address::new(puzzle_hash(5), "xch".to_string()).encode()?;
    let error = app
        .send_xch(send(&mainnet_address, vec![], false))
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("status 400"), "{error}");
    assert!(error.contains("Wrong address prefix"), "{error}");
    assert!(!error.contains("recipients"), "{error}");

    let response = app.send_xch(send(&address(1), vec![], false)).await?;
    assert!(response.summary.handles.is_empty());
    assert!(pays(&response, &address(1)));

    Ok(())
}

#[tokio::test]
async fn test_handle_recipients_on_unsupported_networks() -> Result<()> {
    let app = funded_app().await?;

    for network in &mut app.sage.write().await.network_list.networks {
        network.inherit = None;
        network.xchandles = None;
    }

    let error = app
        .send_xch(send("@alice", vec![], false))
        .await
        .unwrap_err();
    let (status, body) = error_body(&error);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(recipient_kinds(&body), ["unsupported_network"]);

    Ok(())
}

#[tokio::test]
async fn test_offer_with_pending_handle_transfer() -> Result<()> {
    let mut app = funded_app().await?;

    // The NFT's display name claims it's the handle NFT for @alice.
    let nft_id = mint_mutable_nft(&mut app).await?;
    let launcher_id = Address::decode(&nft_id)?.puzzle_hash;

    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            requested_assets: vec![OfferAmount {
                asset_id: None,
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            offered_assets: vec![OfferAmount {
                asset_id: Some(nft_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            confirmed_handles: vec![],
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?
        .offer;

    let status = async |app: &TestApp| -> Result<OfferHandleStatus> {
        let handle_nfts = app
            .view_offer(ViewOffer {
                offer: offer.clone(),
            })
            .await?
            .handle_nfts;
        assert_eq!(handle_nfts.len(), 1);
        assert_eq!(handle_nfts[0].nft_id, nft_id);
        assert_eq!(handle_nfts[0].handle, "alice");
        Ok(handle_nfts[0].status)
    };

    let take = || TakeOffer {
        amount: None,
        offer: offer.clone(),
        fee: Amount::u64(0),
        auto_submit: false,
        fee_per_cost: None,
    };

    // The handle can't be checked, so the offer can't be taken.
    assert_eq!(status(&app).await?, OfferHandleStatus::Unavailable);
    let error = app.take_offer(take()).await.unwrap_err().to_string();
    assert!(error.contains("can't be taken"), "{error}");

    // The registry says the handle is owned by a different NFT, so the display name lied.
    store_handle(&app, "alice", puzzle_hash(1), |row| {
        row.owner_launcher_id = puzzle_hash(9);
    })
    .await?;
    assert_eq!(status(&app).await?, OfferHandleStatus::NotAssociated);

    // The NFT owns the handle, and no update is pending.
    store_handle(&app, "alice", puzzle_hash(1), |row| {
        row.owner_launcher_id = launcher_id;
    })
    .await?;
    app.xchandles
        .respond("/handle/alice/pending-transfer", StatusCode::NO_CONTENT, "");
    assert_eq!(status(&app).await?, OfferHandleStatus::Verified);

    // An update is pending, which would let the seller take the handle back.
    app.xchandles.respond(
        "/handle/alice/pending-transfer",
        StatusCode::OK,
        &serde_json::json!({
            "new_owner_launcher_id": hex::encode(puzzle_hash(7)),
            "new_resolved_launcher_id": hex::encode(puzzle_hash(7)),
            "update_confirmation_height": 100,
            "minimum_execution_height": 132,
            "initiator_coin_id": hex::encode(puzzle_hash(3)),
            "executor_coin_id": hex::encode(puzzle_hash(4)),
        })
        .to_string(),
    );
    assert_eq!(status(&app).await?, OfferHandleStatus::PendingTransfer);

    let error = app.take_offer(take()).await.unwrap_err().to_string();
    assert!(error.contains("can't be taken"), "{error}");
    assert!(error.contains("pending"), "{error}");

    Ok(())
}

#[tokio::test]
async fn test_offer_nft_named_like_a_handle_is_not_a_claim() -> Result<()> {
    let mut app = funded_app().await?;

    // Only names written as `@handle` claim to be a handle, so an NFT which happens to be
    // named like one doesn't block the offer while handles can't be checked.
    let nft_id = mint_mutable_nft_named(&mut app, "alice").await?;

    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            requested_assets: vec![OfferAmount {
                asset_id: None,
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            offered_assets: vec![OfferAmount {
                asset_id: Some(nft_id),
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            confirmed_handles: vec![],
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?
        .offer;

    let handle_nfts = app
        .view_offer(ViewOffer {
            offer: offer.clone(),
        })
        .await?
        .handle_nfts;
    assert!(handle_nfts.is_empty());

    app.take_offer(TakeOffer {
        amount: None,
        offer,
        fee: Amount::u64(0),
        auto_submit: false,
        fee_per_cost: None,
    })
    .await?;

    Ok(())
}
