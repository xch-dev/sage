//! An agent's sends and partial offers, from its MCP client to the simulated chain.

use std::sync::Arc;

use reqwest::Client;
use sage::Sage;
use sage_api::{Amount, GetOffers, GetSyncStatus, OfferRecord, OfferRecordStatus, ViewOffer};
use sage_auth::{Capability, Gate, WalletScope};
use sage_mcp::{
    Agent, AgentBroker, AgentServerHandle, AgentServerSettings, AgentStore, AgentToken,
    ApprovalHost, Decision, PendingAgentApproval, start_agent_server,
};
use sage_wallet_methods::{WalletApprovalResponse, WalletSendXchApprovalResponse};
use tokio::sync::RwLock;

use super::*;
use crate::wallet::{SandboxWallet, start_wallets};

struct NoHost;

impl ApprovalHost for NoHost {
    fn approvals_changed(&self, _arrived: bool) {}
}

/// One MCP client with its own session.
struct Mcp {
    http: Client,
    url: String,
    token: String,
    session: String,
}

impl Mcp {
    async fn connect(port: u16, token: &str) -> Result<Self> {
        let mut mcp = Self {
            http: Client::new(),
            url: format!("http://127.0.0.1:{port}/mcp"),
            token: token.to_string(),
            session: String::new(),
        };
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" },
        });
        let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params });
        let response = mcp.post(&hello).await?;
        mcp.session = response.headers()["mcp-session-id"].to_str()?.to_string();
        mcp.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(mcp)
    }

    async fn post(&self, body: &Value) -> Result<reqwest::Response> {
        let mut request = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("accept", "application/json, text/event-stream")
            .json(body);
        if !self.session.is_empty() {
            request = request.header("mcp-session-id", &self.session);
        }
        Ok(request.send().await?.error_for_status()?)
    }

    async fn call(&self, tool: &str, arguments: &Value) -> Result<Value> {
        let params = json!({ "name": tool, "arguments": arguments });
        let call = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": params });
        let text = self.post(&call).await?.text().await?;
        let answer = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
            .find(|message| message["id"] == 2);
        let result = answer.expect("no answer")["result"].clone();
        let text = result["content"][0]["text"].as_str().expect("no text");
        assert_ne!(result["isError"], true, "{text}");
        Ok(serde_json::from_str(text)?)
    }
}

async fn balance(sage: &RwLock<Sage>) -> u64 {
    let status = sage.read().await.get_sync_status(GetSyncStatus {}).await;
    let balance = status.expect("no sync status").selectable_balance;
    balance.to_u64().expect("the balance isn't a number")
}

/// Bob's wallet, and the server of an agent that may use it with one capability.
struct BobsAgent {
    alice: SandboxWallet,
    bob: SandboxWallet,
    broker: AgentBroker,
    server: AgentServerHandle,
    token: String,
    _sim: PeerSimulator,
    _dir: TempDir,
}

impl BobsAgent {
    async fn start(capability: Capability) -> Result<Self> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let dir = TempDir::new()?;
        let sim = PeerSimulator::new().await?;
        let wallets = start_wallets(dir.path(), &sim, "http://127.0.0.1:1").await?;
        let [alice, bob] = <[_; 2]>::try_from(wallets).expect("expected two wallets");

        let store = AgentStore::open(dir.path()).await?;
        let enabled = AgentServerSettings {
            enabled: true,
            ..Default::default()
        };
        store.set_server_settings(enabled).await?;
        let agent = Agent {
            id: "agent".to_string(),
            name: "Agent".to_string(),
            level: None,
            capabilities: [capability].into(),
            wallet_scope: WalletScope::AllWallets,
            can_request_permissions: false,
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_used_at_ms: None,
        };
        let token = AgentToken::generate();
        store.insert_agent(&agent, &token.hash()).await?;
        let broker = AgentBroker::new(Gate::new(bob.sage.clone()), store, Arc::new(NoHost));
        let server = start_agent_server(broker.clone(), "1".to_string(), 0).await?;
        Ok(Self {
            alice,
            bob,
            broker,
            server,
            token: token.expose().to_string(),
            _sim: sim,
            _dir: dir,
        })
    }

    async fn connect(&self) -> Result<Mcp> {
        Mcp::connect(self.server.port(), &self.token).await
    }

    /// Makes a call whose connection drops while the user decides.
    async fn ask(&self, tool: &'static str, arguments: &Value) -> Result<PendingAgentApproval> {
        let dropped = self.connect().await?;
        let arguments = arguments.clone();
        let dropped = tokio::spawn(async move { dropped.call(tool, &arguments).await });
        let request = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(request) = self.broker.pending().await?.pop() {
                    return anyhow::Ok(request);
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        dropped.abort();
        let _ = dropped.await;
        Ok(request)
    }

    /// Two sessions that try again at once get the result, and the user isn't asked.
    async fn retry(&self, tool: &str, arguments: &Value, id: &str, result: &Value) -> Result<()> {
        let (one, two) = (self.connect().await?, self.connect().await?);
        let (one, two) = tokio::join!(one.call(tool, arguments), two.call(tool, arguments));
        for repeated in [one?, two?] {
            assert_eq!(repeated["repeated"], true, "{repeated}");
            assert_eq!(repeated["requestId"], json!(id));
            assert_eq!(repeated["result"], *result);
        }
        assert!(self.broker.pending().await?.is_empty());
        Ok(())
    }

    async fn result(&self, id: &str) -> Result<Value> {
        let id = json!({ "requestId": id });
        let result = self
            .connect()
            .await?
            .call("get_request_result", &id)
            .await?;
        assert_eq!(result["status"], Value::Null, "{result}");
        Ok(result)
    }

    async fn offers(&self) -> Result<Vec<OfferRecord>> {
        let sage = self.bob.sage.read().await;
        Ok(sage.get_offers(GetOffers::default()).await?.offers)
    }
}

async fn wait_for_balance(sage: &RwLock<Sage>, mojos: u64) -> Result<()> {
    let reached = timeout(Duration::from_secs(10), async {
        while balance(sage).await != mojos {
            sleep(Duration::from_millis(50)).await;
        }
    });
    if reached.await.is_err() {
        assert_eq!(balance(sage).await, mojos);
    }
    Ok(())
}

#[tokio::test]
async fn an_approved_send_happens_once() -> Result<()> {
    let agent = BobsAgent::start(Capability::WalletSendXch).await?;
    let send = json!({
        "address": agent.alice.info.address,
        "amount": (5 * MOJOS_PER_XCH).to_string(),
        "fee": "0",
    });
    let request = agent.ask("send_xch", &send).await?;

    let approve = Decision::Approve {
        response: Some(WalletApprovalResponse::SendXch(
            WalletSendXchApprovalResponse {
                selected_fee: "0".to_string(),
                confirmed_address: None,
            },
        )),
        handle_change_acknowledged: false,
    };
    agent.broker.resolve(&request.id, approve.clone())?;
    assert!(agent.broker.resolve(&request.id, approve).is_err());

    let sent = agent.result(&request.id).await?;
    agent.retry("send_xch", &send, &request.id, &sent).await?;

    wait_for_balance(&agent.alice.sage, 105 * MOJOS_PER_XCH).await?;
    // Long enough for a second send to arrive.
    sleep(Duration::from_millis(500)).await;
    assert_eq!(balance(&agent.alice.sage).await, 105 * MOJOS_PER_XCH);
    assert_eq!(balance(&agent.bob.sage).await, 95 * MOJOS_PER_XCH);

    agent.server.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_approved_partial_offer_is_made_once_until_asked_again() -> Result<()> {
    const TOOL: &str = "create_partial_offer";
    const FEE: u64 = 1_000_000;
    const EXPIRES: u64 = 4_000_000_000;
    let agent = BobsAgent::start(Capability::WalletCreateOffer).await?;
    let locked = 5 * MOJOS_PER_XCH + FEE;

    // A token both wallets know, so that nothing has to be looked up online.
    for sage in [&agent.alice.sage, &agent.bob.sage] {
        let wallet = sage.read().await.wallet()?;
        let mut token = wallet.db.asset([0; 32].into()).await?.expect("no XCH");
        token.hash = [0xab; 32].into();
        wallet.db.insert_asset(token).await?;
    }

    let token_id = "ab".repeat(32);
    let offer = json!({
        "offerAsset": { "amount": (5 * MOJOS_PER_XCH).to_string() },
        "requestAsset": { "assetId": token_id, "amount": "2000" },
        "minRequestAmount": "9",
        "requiredFee": "7",
        "fee": FEE.to_string(),
        "expiresAtSecond": EXPIRES,
    });
    let approve = || Decision::Approve {
        response: None,
        handle_change_acknowledged: false,
    };

    let request = agent.ask(TOOL, &offer).await?;
    let shown = serde_json::to_value(&request.body)?;
    let shown = &shown["summary"];
    assert_eq!(
        shown["offered"]["amount"],
        json!((5 * MOJOS_PER_XCH).to_string())
    );
    assert_eq!(shown["requested"]["amount"], json!("2000"));
    assert_eq!(shown["fee"], json!(FEE.to_string()));
    assert!(request.earlier.is_none());
    assert!(agent.offers().await?.is_empty());
    agent.broker.resolve(&request.id, approve())?;
    let made = agent.result(&request.id).await?;
    agent.retry(TOOL, &offer, &request.id, &made).await?;

    // Only the offered amount and the fee leave the wallet, once.
    wait_for_balance(&agent.bob.sage, 100 * MOJOS_PER_XCH - locked).await?;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(balance(&agent.bob.sage).await, 100 * MOJOS_PER_XCH - locked);

    // What the offer string itself says, as somebody else reads it.
    let saved = agent.offers().await?;
    let [saved] = &saved[..] else {
        panic!("expected one offer: {saved:?}");
    };
    assert_eq!(json!(saved.offer_id), made["id"]);
    assert!(matches!(saved.status, OfferRecordStatus::Active));
    let offer_string = made["offer"].as_str().expect("no offer").to_string();
    let alice = agent.alice.sage.read().await;
    let viewed = alice
        .view_offer(ViewOffer {
            offer: offer_string,
        })
        .await?;
    drop(alice);
    assert!(matches!(viewed.status, OfferRecordStatus::Active));
    let summary = viewed.offer;
    let ([maker], [taker]) = (&summary.maker[..], &summary.taker[..]) else {
        panic!("expected one asset on each side: {summary:?}");
    };
    assert_eq!(maker.asset.asset_id, None);
    assert_eq!(maker.amount.to_u64(), Some(5 * MOJOS_PER_XCH));
    assert_eq!(taker.asset.asset_id.as_ref(), Some(&token_id));
    assert_eq!(taker.amount.to_u64(), Some(2000));
    assert_eq!(summary.expiration_timestamp, Some(EXPIRES));
    let partial = summary.partial.expect("not a partial offer");
    let mojos = |amount: Option<Amount>| amount.and_then(|amount| amount.to_u64());
    assert_eq!(mojos(partial.min_requested_amount), Some(9));
    assert_eq!(mojos(partial.required_fee), Some(7));

    // Doing it again on purpose takes another approval, and makes another offer.
    let mut again = offer.clone();
    again["repeatOf"] = json!(request.id);
    let repeat = agent.ask(TOOL, &again).await?;
    assert_ne!(repeat.id, request.id);
    assert!(repeat.earlier.is_some());
    assert_eq!(agent.offers().await?.len(), 1);
    agent.broker.resolve(&repeat.id, approve())?;
    let second = agent.result(&repeat.id).await?;
    assert_ne!(second["id"], made["id"]);
    assert_ne!(second["transactionId"], made["transactionId"]);
    // A retry of either form gets the second offer.
    agent.retry(TOOL, &again, &repeat.id, &second).await?;
    agent.retry(TOOL, &offer, &repeat.id, &second).await?;

    wait_for_balance(&agent.bob.sage, 100 * MOJOS_PER_XCH - 2 * locked).await?;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(
        balance(&agent.bob.sage).await,
        100 * MOJOS_PER_XCH - 2 * locked
    );
    assert_eq!(agent.offers().await?.len(), 2);

    agent.server.stop().await;
    Ok(())
}
