mod agent_send;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{Result, bail};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use chia_wallet_sdk::{prelude::*, test::PeerSimulator};
use futures_util::StreamExt;
use sage_wallet::SyncEvent;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc},
    time::{sleep, timeout},
};
use tower::ServiceExt;

use crate::{WalletInfo, forward_events, start_bridge};

const MOJOS_PER_XCH: u64 = 1_000_000_000_000;

struct TestBridge {
    router: Router,
    wallets: Vec<WalletInfo>,
    _sim: Arc<PeerSimulator>,
    _dir: TempDir,
}

impl TestBridge {
    async fn start() -> Result<Self> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        let dir = TempDir::new()?;
        let sim = Arc::new(PeerSimulator::new().await?);

        // Serve the bridge for real, as `main` does, so that the wallets reach its XCHandles
        // stand-in. Tests still call the router directly.
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let (router, wallets) = start_bridge(dir.path(), &sim, &listener).await?;

        tokio::spawn(axum::serve(listener, router.clone()).into_future());

        Ok(Self {
            router,
            wallets,
            _sim: sim,
            _dir: dir,
        })
    }

    fn wallet(&self, name: &str) -> &WalletInfo {
        self.wallets
            .iter()
            .find(|wallet| wallet.name == name)
            .expect("unknown test wallet")
    }

    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("invalid request");

        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router failed");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("unreadable body");
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("response isn't JSON")
        };

        (status, body)
    }

    async fn invoke(&self, wallet: &str, command: &str, args: Value) -> (StatusCode, Value) {
        self.request("POST", &format!("/{wallet}/invoke/{command}"), Some(args))
            .await
    }

    async fn send_xch(&self, from: &str, to: &str, xch: u64) -> (StatusCode, Value) {
        self.invoke(
            from,
            "send_xch",
            json!({
                "req": {
                    "address": to,
                    "amount": (xch * MOJOS_PER_XCH).to_string(),
                    "fee": "0",
                    "auto_submit": true,
                }
            }),
        )
        .await
    }

    async fn wait_for_balance(&self, wallet: &str, xch: u64) -> Result<()> {
        timeout(Duration::from_secs(10), async {
            while self.balance(wallet).await != xch * MOJOS_PER_XCH {
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await?;

        Ok(())
    }

    async fn balance(&self, wallet: &str) -> u64 {
        let (status, body) = self
            .invoke(wallet, "get_sync_status", json!({ "req": {} }))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["selectable_balance"]
            .as_u64()
            .expect("balance isn't a number")
    }

    async fn invoke_ok(&self, wallet: &str, command: &str, req: Value) -> Value {
        let (status, body) = self.invoke(wallet, command, json!({ "req": req })).await;
        assert_eq!(status, StatusCode::OK, "{command}: {body}");
        body
    }

    /// Waits until the open vault is what the test expects.
    async fn wait_for_vault(&self, is_done: impl Fn(&Value) -> bool) -> Result<Value> {
        for _ in 0..300 {
            let mut response = self.invoke_ok("alice", "get_vault", json!({})).await;
            let vault = response["vault"].take();
            if is_done(&vault) {
                return Ok(vault);
            }
            sleep(Duration::from_millis(100)).await;
        }

        let vault = self.invoke_ok("alice", "get_vault", json!({})).await;
        bail!("the vault didn't change: {vault}")
    }

    async fn pass_time(&self, time: Value) -> (StatusCode, Value) {
        self.request("POST", "/time", Some(time)).await
    }

    /// The rate of each fee tier that `get_fee_rate` returns, fastest first.
    async fn fee_tier_rates(&self, wallet: &str) -> Vec<f64> {
        let (status, body) = self
            .invoke(wallet, "get_fee_rate", json!({ "req": {} }))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        body["tiers"]
            .as_array()
            .expect("missing tiers")
            .iter()
            .map(|tier| tier["fee_per_cost"].as_f64().expect("rate isn't a number"))
            .collect()
    }
}

#[tokio::test]
async fn test_wallets_start_funded_with_fixed_keys() -> Result<()> {
    let bridge = TestBridge::start().await?;

    let (status, body) = bridge.request("GET", "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["name"], "alice");
    assert_eq!(body[1]["name"], "bob");

    // The mnemonics are fixed so that fingerprints and addresses are the same on every run.
    assert_eq!(bridge.wallet("alice").fingerprint, 2_635_807_873);
    assert_eq!(bridge.wallet("bob").fingerprint, 1_364_469_178);

    assert_eq!(bridge.balance("alice").await, 100 * MOJOS_PER_XCH);
    assert_eq!(bridge.balance("bob").await, 100 * MOJOS_PER_XCH);

    Ok(())
}

#[tokio::test]
async fn test_send_between_wallets() -> Result<()> {
    let bridge = TestBridge::start().await?;
    let alice = bridge.wallet("alice").address.clone();

    let (status, body) = bridge.send_xch("bob", &alice, 5).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Alice can see the payment before Bob syncs the change from his 10 XCH coin.
    bridge.wait_for_balance("alice", 105).await?;
    bridge.wait_for_balance("bob", 95).await?;

    Ok(())
}

#[tokio::test]
async fn test_hand_written_commands() -> Result<()> {
    let bridge = TestBridge::start().await?;
    let alice = bridge.wallet("alice");

    let (status, body) = bridge.invoke("alice", "initialize", json!({})).await;
    assert_eq!((status, body), (StatusCode::OK, Value::Null));

    // A testnet address is valid on the sandbox's network, and a mainnet one isn't.
    let (_, body) = bridge
        .invoke(
            "alice",
            "validate_address",
            json!({ "address": alice.address }),
        )
        .await;
    assert_eq!(body, Value::Bool(true));

    let mainnet = Address::new(Bytes32::default(), "xch".to_string()).encode()?;
    let (_, body) = bridge
        .invoke("alice", "validate_address", json!({ "address": mainnet }))
        .await;
    assert_eq!(body, Value::Bool(false));

    let (status, body) = bridge
        .invoke(
            "alice",
            "wallet_config",
            json!({ "fingerprint": alice.fingerprint }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Alice");

    let (_, body) = bridge.invoke("alice", "network_config", json!({})).await;
    assert_eq!(body["default_network"], "testnet11");

    let (_, body) = bridge
        .invoke("alice", "wallet_config", json!({ "fingerprint": 1 }))
        .await;
    assert_eq!(body, Value::Null);

    let (status, body) = bridge
        .invoke("alice", "default_wallet_config", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.is_object(), "{body}");

    let (_, body) = bridge
        .invoke("alice", "get_rpc_run_on_startup", json!({}))
        .await;
    assert_eq!(body, Value::Bool(false));

    let (_, body) = bridge.invoke("alice", "get_rpc_status", json!({})).await;
    assert_eq!(body, json!({ "running": false, "error": null }));

    let (_, body) = bridge.invoke("alice", "get_logs", json!({})).await;
    assert_eq!(body, json!([]));

    let (status, _) = bridge
        .invoke("alice", "set_rpc_port", json!({ "port": 9300 }))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = bridge.invoke("alice", "get_rpc_port", json!({})).await;
    assert_eq!(body, json!(9300));
    let (status, _) = bridge
        .invoke("alice", "set_rpc_port", json!({ "port": 0 }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = bridge
        .invoke("alice", "set_rpc_access", json!({ "access": "read_only" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = bridge.invoke("alice", "get_rpc_access", json!({})).await;
    assert_eq!(body, json!("read_only"));

    let (status, _) = bridge
        .invoke("alice", "set_log_level", json!({ "level": "debug" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = bridge.invoke("alice", "get_log_level", json!({})).await;
    assert_eq!(body, json!("DEBUG"));
    let (status, _) = bridge
        .invoke("alice", "set_log_level", json!({ "level": "loud" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // An index past the end moves the wallet to the end instead of failing.
    let (status, body) = bridge
        .invoke(
            "alice",
            "move_key",
            json!({ "fingerprint": alice.fingerprint, "index": 5 }),
        )
        .await;
    assert_eq!((status, body), (StatusCode::OK, Value::Null));

    let (status, _) = bridge
        .invoke("alice", "move_key", json!({ "fingerprint": 1, "index": 0 }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn test_rpc_server_reports_a_port_in_use() -> Result<()> {
    let bridge = TestBridge::start().await?;

    let taken = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = taken.local_addr()?.port();
    let (status, _) = bridge
        .invoke("alice", "set_rpc_port", json!({ "port": port }))
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = bridge.invoke("alice", "start_rpc_server", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let reason = body["reason"].as_str().expect("no reason");
    assert!(reason.contains(&port.to_string()), "{reason}");

    let (_, body) = bridge.invoke("alice", "get_rpc_status", json!({})).await;
    assert_eq!(body, json!({ "running": false, "error": reason }));

    // Once the port is free, the server starts.
    drop(taken);
    let (status, body) = bridge.invoke("alice", "start_rpc_server", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = bridge.invoke("alice", "get_rpc_status", json!({})).await;
    assert_eq!(body, json!({ "running": true, "error": null }));

    let (status, _) = bridge.invoke("alice", "stop_rpc_server", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = bridge.invoke("alice", "get_rpc_status", json!({})).await;
    assert_eq!(body, json!({ "running": false, "error": null }));

    Ok(())
}

#[tokio::test]
async fn test_wallet_keeps_syncing_after_switch_wallet() -> Result<()> {
    let bridge = TestBridge::start().await?;
    let alice = bridge.wallet("alice").address.clone();

    // The UI calls this on every page load, after `initialize`.
    let (status, body) = bridge.invoke("alice", "switch_wallet", json!({})).await;
    assert_eq!((status, body), (StatusCode::OK, Value::Null));

    let (status, body) = bridge.send_xch("bob", &alice, 3).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    bridge.wait_for_balance("alice", 103).await?;

    Ok(())
}

#[tokio::test]
async fn test_events_stream_sync_events() -> Result<()> {
    let bridge = TestBridge::start().await?;
    let alice = bridge.wallet("alice").address.clone();

    let request = Request::builder()
        .uri("/alice/events")
        .body(Body::empty())?;
    let response = bridge.router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();

    let (status, body) = bridge.send_xch("bob", &alice, 1).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The page listens with `onmessage`, which only sees unnamed events, so frames must be plain
    // `data:` lines holding the same payload Tauri would emit.
    let frame = timeout(Duration::from_secs(10), async {
        loop {
            let chunk = stream
                .next()
                .await
                .expect("stream ended")
                .expect("stream failed");
            let text = String::from_utf8(chunk.to_vec()).expect("frame isn't UTF-8");

            if text.contains("coin_state") {
                return text;
            }
        }
    })
    .await?;

    assert_eq!(frame, "data: {\"type\":\"coin_state\"}\n\n");

    let (status, _) = bridge.request("GET", "/carol/events", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    Ok(())
}

#[tokio::test]
async fn test_requests_without_a_json_body_are_rejected() -> Result<()> {
    let bridge = TestBridge::start().await?;

    for (content_type, body) in [
        // `curl -d` without a header sends a form body.
        ("application/x-www-form-urlencoded", r#"{"req":{}}"#),
        // A page on another origin can only send this without a CORS preflight.
        ("text/plain", r#"{"req":{}}"#),
        ("application/json", r#"{"req":"#),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri("/alice/invoke/get_sync_status")
            .header("content-type", content_type)
            .body(Body::from(body))?;
        let response = bridge.router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{content_type}");

        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(body["kind"], "api", "{content_type}");
    }

    Ok(())
}

#[tokio::test]
async fn test_errors_match_the_desktop_app() -> Result<()> {
    let bridge = TestBridge::start().await?;

    let (status, body) = bridge.invoke("alice", "no_such_command", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["kind"], "api");
    assert_eq!(
        body["reason"],
        "`no_such_command` isn't available in the sandbox"
    );

    // Like Tauri, parse a known command's arguments before checking the wallet kind.
    let (status, body) = bridge
        .invoke("alice", "take_back_reserved_coins", json!({ "req": {} }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["kind"], "api", "{body}");
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("Invalid request")),
        "{body}"
    );

    // Once the request deserializes, refuse the wallet before the handler parses the coin ID.
    let (status, body) = bridge
        .invoke(
            "alice",
            "take_back_reserved_coins",
            json!({ "req": { "coin_ids": ["bad"], "fee": "0" } }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["kind"], "wallet", "{body}");
    assert_eq!(body["reason"], "Wallet error: This wallet isn't a vault");

    // An error from Sage itself keeps its kind and reason.
    let (status, body) = bridge
        .invoke(
            "alice",
            "send_xch",
            json!({ "req": { "address": "txch1bad", "amount": "1", "fee": "0" } }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["kind"], "api");
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("Address")),
        "{body}"
    );

    let (status, body) = bridge
        .invoke("alice", "send_xch", json!({ "req": { "address": 1 } }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("Invalid request")),
        "{body}"
    );

    let (status, body) = bridge.invoke("carol", "get_sync_status", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["reason"], "There is no `carol` wallet");

    Ok(())
}

#[tokio::test]
async fn test_handle_lookups_reach_the_xchandles_stand_in() -> Result<()> {
    let bridge = TestBridge::start().await?;

    // The stand-in says its index is stale, so the handle can't be resolved. Reaching anything
    // else, such as the real service, would give a different reason.
    let (status, body) = bridge
        .invoke(
            "alice",
            "send_xch",
            json!({ "req": { "address": "@somehandle", "amount": "1", "fee": "0" } }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["kind"], "recipient", "{body}");

    let recipients = body["recipients"].as_array().expect("missing recipients");
    assert_eq!(recipients.len(), 1, "{body}");
    assert!(
        !body.to_string().contains("error sending request"),
        "the stand-in wasn't reached: {body}"
    );

    Ok(())
}

#[tokio::test]
async fn test_offers_are_submitted_to_the_splash_stand_in() -> Result<()> {
    let bridge = TestBridge::start().await?;

    let (status, config) = bridge.invoke("alice", "network_config", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{config}");
    let node_url = config["splash_node_url"].as_str().expect("missing URL");
    // The default address could be a real node's.
    assert!(node_url.ends_with("/splash"), "{node_url}");

    let xch = |amount: &str| json!([{ "asset_id": null, "amount": amount }]);
    let (status, offer) = bridge
        .invoke(
            "alice",
            "make_offer",
            json!({ "req": {
                "offered_assets": xch("2"),
                "requested_assets": xch("1"),
                "fee": "0",
            } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{offer}");

    let (status, body) = bridge
        .invoke(
            "alice",
            "submit_offer_to_splash",
            json!({ "req": { "offer_id": offer["offer_id"], "node_url": node_url } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    Ok(())
}

#[tokio::test]
async fn test_fee_tiers_come_from_the_fee_estimates_stand_in() -> Result<()> {
    let bridge = TestBridge::start().await?;

    // Economy's estimate is below the minimum, so it's raised to it.
    assert_eq!(bridge.fee_tier_rates("alice").await, [20.0, 10.0, 5.0]);

    let (status, body) = bridge.request("GET", "/fee-estimates", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["standard"].as_f64(), Some(10.0), "{body}");

    // New estimates reach every wallet.
    let (status, body) = bridge
        .request(
            "POST",
            "/fee-estimates",
            Some(json!({ "fast": 48.15, "standard": 12.5, "economy": 6 })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(bridge.fee_tier_rates("alice").await, [48.15, 12.5, 6.0]);
    assert_eq!(bridge.fee_tier_rates("bob").await, [48.15, 12.5, 6.0]);

    // Shown as they were set, rather than rounded up past a float's error.
    let (status, body) = bridge
        .request(
            "POST",
            "/fee-estimates",
            Some(json!({ "fast": 8.13, "standard": 5.11, "economy": 5 })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(bridge.fee_tier_rates("alice").await, [8.13, 5.11, 5.0]);

    // Without estimates, there are no tiers, as when Coinset can't be reached.
    let (status, _) = bridge
        .request("POST", "/fee-estimates", Some(Value::Null))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(bridge.fee_tier_rates("alice").await.is_empty());

    let (status, body) = bridge.request("GET", "/fee-estimates", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, Value::Null);

    Ok(())
}

#[tokio::test]
async fn test_fee_estimates_stand_in_rejects_invalid_rates() -> Result<()> {
    let bridge = TestBridge::start().await?;

    for estimates in [
        json!({ "fast": -1, "standard": 10, "economy": 5 }),
        json!({ "fast": 20, "standard": -1, "economy": 5 }),
        json!({ "fast": 20, "standard": 10, "economy": -1 }),
        json!({ "fast": 20, "standard": 10 }),
        json!({ "fast": 20, "standard": 10, "economy": 5, "slow": 1 }),
    ] {
        let (status, body) = bridge
            .request("POST", "/fee-estimates", Some(estimates.clone()))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{estimates}: {body}");
    }

    // The estimates are left as they were.
    assert_eq!(bridge.fee_tier_rates("alice").await, [20.0, 10.0, 5.0]);

    Ok(())
}

/// A vault's recovery takes hours, so it's also how `POST /time` is tested.
#[tokio::test]
async fn test_recover_vault_after_time_passes() -> Result<()> {
    let bridge = TestBridge::start().await?;
    let words = bridge
        .invoke_ok(
            "alice",
            "generate_mnemonic",
            json!({ "use_24_words": true }),
        )
        .await;

    bridge
        .invoke_ok(
            "alice",
            "create_vault",
            json!({
                "name": "Savings",
                "recovery_keys": [words["mnemonic"]],
                "recovery_threshold": 1,
                "save_recovery_keys": true,
                "fee": "0",
                "auto_submit": true,
            }),
        )
        .await;
    bridge
        .wait_for_vault(|vault| vault["state"] == "active")
        .await?;

    // Whatever else is being done to a vault has to be final first.
    let (status, body) = bridge.pass_time(json!({ "blocks": 40 })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let vault = bridge
        .wait_for_vault(|vault| vault["operation"].is_null())
        .await?;
    let wait = vault["setup"]["recovery_wait"].as_u64().expect("a number");

    bridge
        .invoke_ok(
            "alice",
            "start_vault_recovery",
            json!({ "fee": "0", "auto_submit": true }),
        )
        .await;
    bridge
        .wait_for_vault(|vault| vault["recovery"]["is_wait_over"] == false)
        .await?;

    let (_, before) = bridge.pass_time(json!({})).await;
    let (_, after) = bridge.pass_time(json!({ "seconds": wait })).await;
    let timestamp = |time: &Value| time["timestamp"].as_u64().expect("a number");
    assert!(
        timestamp(&after) >= timestamp(&before) + wait,
        "{before} {after}"
    );

    bridge
        .wait_for_vault(|vault| vault["recovery"]["is_wait_over"] == true)
        .await?;
    bridge
        .invoke_ok(
            "alice",
            "finish_vault_recovery",
            json!({ "fee": "0", "auto_submit": true }),
        )
        .await;
    bridge
        .wait_for_vault(|vault| {
            vault["state"] == "active"
                && vault["setup"]["custody"]["can_sign"] == true
                && vault["setup"]["custody"]["keys"] != json!([])
        })
        .await?;

    let (status, _) = bridge.pass_time(json!({ "seconds": u64::MAX })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    Ok(())
}

/// The debounce itself is tested in the `sage` crate. This checks that the sandbox forwards what it
/// returns, so pages get the same events as the desktop window.
#[tokio::test(start_paused = true)]
async fn test_forward_events_sends_what_the_frontend_listens_for() -> Result<()> {
    let (sender, receiver) = mpsc::channel(16);
    let (events, mut listener) = broadcast::channel(16);
    forward_events(receiver, events);

    sender.send(SyncEvent::CoinsUpdated).await?;
    sender
        .send(SyncEvent::WalletChanged { fingerprint: None })
        .await?;
    sender.send(SyncEvent::Stop).await?;

    // The one-off event goes out at once, the dropped one never does, and the refresh follows the
    // debounce.
    let first = serde_json::to_value(listener.recv().await?)?;
    assert_eq!(first, json!({ "type": "stop" }));

    let second = serde_json::to_value(listener.recv().await?)?;
    assert_eq!(second, json!({ "type": "coin_state" }));

    // The task stops with the wallet's sync manager.
    drop(sender);
    sleep(Duration::from_secs(1)).await;
    assert!(matches!(
        listener.recv().await,
        Err(broadcast::error::RecvError::Closed)
    ));

    Ok(())
}
