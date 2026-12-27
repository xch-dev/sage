//! An agent's send, from its MCP client to the simulated chain.

use std::sync::Arc;

use reqwest::Client;
use sage_api::GetSyncStatus;
use sage_auth::{Capability, Gate, WalletScope};
use sage_mcp::{
    Agent, AgentBroker, AgentServerSettings, AgentStore, AgentToken, ApprovalHost, Decision,
    start_agent_server,
};
use sage_wallet_methods::{WalletApprovalResponse, WalletSendXchApprovalResponse};

use super::*;
use crate::wallet::start_wallets;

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

async fn balance(gate: &Gate) -> u64 {
    let status = gate.owner().get_sync_status(GetSyncStatus {}).await;
    let balance = status.expect("no sync status").selectable_balance;
    balance.to_u64().expect("the balance isn't a number")
}

#[tokio::test]
async fn an_approved_send_happens_once() -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = TempDir::new()?;
    let sim = PeerSimulator::new().await?;
    let wallets = start_wallets(dir.path(), &sim, "http://127.0.0.1:1").await?;
    let [alice, bob] = &wallets[..] else {
        panic!("expected two wallets");
    };
    let (alice_gate, bob_gate) = (Gate::new(alice.sage.clone()), Gate::new(bob.sage.clone()));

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
        capabilities: [Capability::WalletSendXch].into(),
        wallet_scope: WalletScope::AllWallets,
        can_request_permissions: false,
        paused: false,
        created_at_ms: 1,
        updated_at_ms: 1,
        last_used_at_ms: None,
    };
    let token = AgentToken::generate();
    store.insert_agent(&agent, &token.hash()).await?;
    let broker = AgentBroker::new(bob_gate.clone(), store, Arc::new(NoHost));
    let server = start_agent_server(broker.clone(), "1".to_string(), 0).await?;
    let (port, token) = (server.port(), token.expose().to_string());

    let send = json!({
        "address": alice.info.address,
        "amount": (5 * MOJOS_PER_XCH).to_string(),
        "fee": "0",
    });

    // The connection drops while the user decides.
    let dropped = Mcp::connect(port, &token).await?;
    let first = send.clone();
    let dropped = tokio::spawn(async move { dropped.call("send_xch", &first).await });
    let request = timeout(Duration::from_secs(10), async {
        loop {
            if let Some(request) = broker.pending().await?.pop() {
                return anyhow::Ok(request);
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    dropped.abort();
    let _ = dropped.await;

    let approve = Decision::Approve {
        response: Some(WalletApprovalResponse::SendXch(
            WalletSendXchApprovalResponse {
                selected_fee: "0".to_string(),
                confirmed_address: None,
            },
        )),
        handle_change_acknowledged: false,
    };
    broker.resolve(&request.id, approve.clone())?;
    assert!(broker.resolve(&request.id, approve).is_err());

    // Two sessions that try again get the result, and nothing more is sent.
    let (one, two) = (
        Mcp::connect(port, &token).await?,
        Mcp::connect(port, &token).await?,
    );
    let id = json!({ "requestId": request.id });
    let sent = one.call("get_request_result", &id).await?;
    assert_eq!(sent["status"], Value::Null, "{sent}");
    let (first, second) = tokio::join!(one.call("send_xch", &send), two.call("send_xch", &send));
    for repeated in [first?, second?] {
        assert_eq!(repeated["repeated"], true, "{repeated}");
        assert_eq!(repeated["requestId"], json!(request.id));
        assert_eq!(repeated["result"], sent);
    }
    assert!(broker.pending().await?.is_empty());

    timeout(Duration::from_secs(10), async {
        while balance(&alice_gate).await != 105 * MOJOS_PER_XCH {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    // Long enough for a second send to arrive.
    sleep(Duration::from_millis(500)).await;
    assert_eq!(balance(&alice_gate).await, 105 * MOJOS_PER_XCH);
    assert_eq!(balance(&bob_gate).await, 95 * MOJOS_PER_XCH);

    server.stop().await;
    Ok(())
}
