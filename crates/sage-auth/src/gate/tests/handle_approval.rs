use std::{
    pin::pin,
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{test::PeerSimulator, utils::Address};
use futures_util::poll;
use rustls::crypto::aws_lc_rs::default_provider;
use sage_api::ImportWallet;
use sage_database::{XchandleRow, XchandleStatus};
use sage_wallet::{Handle, SyncCommand};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
    time::{sleep, timeout},
};

use super::*;

type AppState = Arc<RwLock<Sage>>;

fn payment() -> SendXch {
    SendXch {
        address: "@alice".to_string(),
        ..send_xch()
    }
}

async fn handle_approval(state: &AppState) -> Result<ResolveHandleResponse, GateError> {
    let needed = approval_request(
        session(state, caller(&[Capability::WalletSendXch]))
            .send_xch(payment())
            .await,
    );
    Gate::new(state.clone())
        .lookups()
        .resolve_handle(
            &needed,
            ResolveHandle {
                handle: "@alice".to_string(),
            },
        )
        .await
}

async fn test_wallet() -> (TempDir, AppState) {
    let _ = default_provider().install_default();
    let dir = TempDir::new().unwrap();
    let mut sage = Sage::new(dir.path(), true);
    sage.config.network.discover_peers = false;
    sage.config.network.target_peers = 0;
    let _events = sage.initialize().await.unwrap();
    sage.import_wallet(ImportWallet {
        name: "Test".to_string(),
        key: format!("{}about", "abandon ".repeat(11)),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets: false,
        login: true,
        emoji: None,
    })
    .await
    .unwrap();
    (dir, Arc::new(RwLock::new(sage)))
}

async fn local_api(state: &AppState) -> TcpListener {
    let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut sage = state.write().await;
    let mut config = sage.network().xchandles().unwrap();
    config.api_url = format!("http://{}", api.local_addr().unwrap());
    let current = sage.network().name.clone();
    sage.network_list
        .networks
        .iter_mut()
        .find(|n| n.name == current)
        .unwrap()
        .xchandles = Some(config);
    api
}

async fn connect_peer(state: &AppState) -> PeerSimulator {
    let sim = PeerSimulator::new().await.unwrap();
    let (peer, receiver) = sim.connect_raw().await.unwrap();
    let sage = state.read().await;
    let peers = sage.peer_state.clone();
    assert_eq!(peers.lock().await.peer_count(), 0);
    sage.command_sender
        .send(SyncCommand::AddPeer { peer, receiver })
        .await
        .unwrap();
    drop(sage);
    timeout(Duration::from_secs(5), async {
        while peers.lock().await.peer_count() == 0 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    sim
}

#[tokio::test]
async fn wallet_can_reopen_while_waiting_for_the_handle_api() {
    let (_dir, state) = test_wallet().await;
    let api = local_api(&state).await;
    let _sim = connect_peer(&state).await;
    let mut lookup = pin!(handle_approval(&state));
    let request = async {
        let mut connection = BufReader::new(api.accept().await.unwrap().0);
        let mut line = String::new();
        connection.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("GET /handle/alice?"));
        connection.into_inner()
    };
    let mut connection = tokio::select! {
        result = &mut lookup => panic!("lookup ended before the API request: {result:?}"),
        request = timeout(Duration::from_secs(5), request) => request.unwrap(),
    };

    // Keep the response pending until the same wallet has reopened on the same network.
    assert!(poll!(&mut lookup).is_pending());
    let mut sage = state
        .try_write()
        .expect("writer blocked during HTTP lookup");
    reopen_wallet(&mut sage).await;
    let db = sage.wallet().unwrap().shared_db.clone();
    let mapping = cache_verified_mapping(&sage).await;
    drop(sage);

    // A late rejection from the old session must not invalidate a newer mapping.
    let body = r#"{"code":"handle_not_found","message":"Handle not found"}"#;
    let response = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    connection.write_all(response.as_bytes()).await.unwrap();
    let result = lookup.await;
    let stored = db
        .xchandle(mapping.registry_launcher_id, &mapping.handle)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, XchandleStatus::Verified);
    assert_eq!(refusal(result), Refusal::WalletChanged);
}

async fn reopen_wallet(sage: &mut Sage) {
    let wallet = sage.wallet().unwrap();
    let original = Arc::downgrade(&wallet);
    let fingerprint = wallet.fingerprint;
    let genesis = wallet.genesis_challenge;
    drop(wallet);
    sage.switch_wallet().await.unwrap();
    let reopened = sage.wallet().unwrap();
    assert!(!original.ptr_eq(&Arc::downgrade(&reopened)));
    assert_eq!(fingerprint, reopened.fingerprint);
    assert_eq!(genesis, reopened.genesis_challenge);
}

async fn cache_verified_mapping(sage: &Sage) -> XchandleRow {
    let wallet = sage.wallet().unwrap();
    let registry = sage.network().xchandles().unwrap().registry_launcher_id;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let hash = wallet.genesis_challenge;
    let mapping = XchandleRow {
        registry_launcher_id: registry,
        handle: "alice".into(),
        handle_hash: Handle::parse("alice").unwrap().hash(),
        owner_launcher_id: hash,
        resolved_launcher_id: hash,
        resolved_puzzle_hash: hash,
        expiration: now + 3600,
        slot_coin_id: hash,
        slot_counter: 0,
        slot_left_handle_hash: hash,
        slot_right_handle_hash: hash,
        slot_parent_id: hash,
        slot_parent_parent_id: hash,
        slot_parent_inner_puzzle_hash: hash,
        slot_confirmation_height: 1,
        resolved_coin_id: hash,
        resolved_confirmation_height: 1,
        indexed_height: 1,
        verified_height: 1,
        verified_timestamp: now,
        last_verified_at: now,
        status: XchandleStatus::Verified,
        status_reason: None,
        previous_resolved_launcher_id: None,
        previous_resolved_puzzle_hash: None,
        last_sent_puzzle_hash: None,
    };
    wallet.shared_db.upsert_xchandle(&mapping).await.unwrap();
    mapping
}

#[tokio::test]
async fn logout_during_handle_lookup_does_not_rebind_the_approval() {
    let (_dir, state) = test_wallet().await;
    let peers = state.read().await.peer_state.clone();
    let paused = peers.lock().await;
    let mut lookup = pin!(handle_approval(&state));
    assert!(poll!(&mut lookup).is_pending());
    let mut sage = state.try_write().unwrap();
    sage.logout(Logout {}).await.unwrap();
    drop(sage);
    drop(paused);

    assert_eq!(refusal(lookup.await), Refusal::WalletChanged);
}

#[tokio::test]
async fn same_wallet_reopened_after_preview_cannot_use_the_approval() {
    for_each_kind(async |make_id| {
        let (state, fingerprint, _, _dir) = two_wallets().await;
        login(&state, fingerprint).await;
        let caller = grantee(make_id, &[Capability::WalletSendXch]);
        let request = approval_request(session(&state, caller.clone()).send_xch(payment()).await);
        let gate = Gate::new(state.clone());
        let mapping = cache_verified_mapping(&*state.read().await).await;
        let preview = gate
            .lookups()
            .resolve_handle(
                &request,
                ResolveHandle {
                    handle: "@alice".to_string(),
                },
            )
            .await
            .unwrap();
        assert!(preview.handle.cached);
        assert_eq!(preview.handle.handle, mapping.handle);
        assert_eq!(
            preview.handle.address,
            Address::new(mapping.resolved_puzzle_hash, "txch".to_string())
                .encode()
                .unwrap()
        );
        gate.lookups()
            .check_approval_wallet(&request)
            .await
            .unwrap();
        reopen_wallet(&mut *state.write().await).await;
        assert_eq!(
            gate.lookups().check_approval_wallet(&request).await,
            Err(Refusal::WalletChanged)
        );
        let result = session(&state, caller)
            .with_approval(approve(request, None))
            .send_xch(payment())
            .await;
        assert_eq!(refusal(result), Refusal::WalletChanged);
    })
    .await;
}

#[tokio::test]
async fn failed_switch_invalidates_the_preview_even_if_the_wallet_is_retained() {
    let (state, fingerprint, _, _dir) = two_wallets().await;
    login(&state, fingerprint).await;
    let needed = approval_request(
        session(&state, caller(&[Capability::WalletSendXch]))
            .send_xch(payment())
            .await,
    );
    let wallet = state.read().await.wallet().unwrap();
    fail_to_switch_network(&state, fingerprint).await;
    assert!(Arc::ptr_eq(&wallet, &state.read().await.wallet().unwrap()));
    assert_eq!(
        Gate::new(state)
            .lookups()
            .check_approval_wallet(&needed)
            .await,
        Err(Refusal::WalletChanged)
    );
}

#[tokio::test]
async fn stale_peer_selection_never_contacts_the_handle_api() {
    let (_dir, state) = test_wallet().await;
    let api = local_api(&state).await;
    let _sim = connect_peer(&state).await;
    let peers = state.read().await.peer_state.clone();
    let paused = peers.lock().await;
    assert_eq!(paused.peer_count(), 1);
    let mut lookup = pin!(handle_approval(&state));
    assert!(poll!(&mut lookup).is_pending());
    {
        // Fail before sync resets the peer set, leaving a usable peer for
        // the stale lookup. The check before verification must stop it.
        let mut sage = state
            .try_write()
            .expect("writer blocked during peer selection");
        sage.command_sender = mpsc::channel(1).0;
        assert!(
            sage.set_network(SetNetwork {
                name: "testnet11".to_string()
            })
            .await
            .is_err()
        );
        assert_ne!(
            sage.wallet().unwrap().genesis_challenge,
            sage.network().genesis_challenge
        );
    }
    drop(paused);
    tokio::select! {
        _ = api.accept() => panic!("stale approval contacted the handle API"),
        result = timeout(Duration::from_secs(5), lookup) => assert_eq!(refusal(result.unwrap()), Refusal::WalletChanged),
    }
}
