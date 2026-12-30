//! Sends the same calls through the bridge and through the agent server, which must agree.

use std::{collections::BTreeSet, time::Duration};

use reqwest::{Client, Response};
use sage_auth::{AccessLevel, Capability, Policy, WalletScope};
use sage_mcp::{
    Agent, AgentAccess, AgentBroker, AgentEdit, AgentServerHandle, AgentServerSettings, AgentStore,
    AgentToken, ApprovalHost, Decision, PendingAgentApproval, UpdatedAgent, start_agent_server,
};
use tokio::{task::JoinHandle, time::timeout};

use super::*;
use crate::bridge::test_utils::sage_app_at_level;

/// These would use the network.
const ONLINE: [&str; 4] = [
    "wallet.getXchUsdPrice",
    "wallet.getHandle",
    "wallet.resolveHandle",
    "wallet.sendTransaction",
];

struct NoHost;

impl ApprovalHost for NoHost {
    fn approvals_changed(&self, _arrived: bool) {}
}

/// One MCP client with its own session.
#[derive(Clone)]
struct Mcp {
    http: Client,
    url: String,
    token: String,
    session: Option<String>,
}

type Outcome = Result<Value, (String, String)>;

impl Mcp {
    async fn connect(port: u16, token: &AgentToken) -> Self {
        let mut mcp = Self {
            http: Client::new(),
            url: format!("http://127.0.0.1:{port}/mcp"),
            token: token.expose().to_string(),
            session: None,
        };
        let hello = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1" },
            },
        });
        let response = mcp.post(&hello).await;
        let session = response.headers()["mcp-session-id"].to_str().unwrap();
        mcp.session = Some(session.to_string());
        mcp.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        mcp
    }

    async fn post(&self, body: &Value) -> Response {
        let mut request = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("accept", "application/json, text/event-stream")
            .json(body);
        if let Some(session) = &self.session {
            request = request.header("mcp-session-id", session);
        }
        request.send().await.unwrap().error_for_status().unwrap()
    }

    /// The result, or the error's code and message.
    async fn call(&self, tool: &str, arguments: &Value) -> Outcome {
        let call = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let text = self.post(&call).await.text().await.unwrap();
        let message: Value = text
            .lines()
            .map(|line| line.strip_prefix("data:").unwrap_or(line))
            .filter_map(|line| serde_json::from_str(line.trim()).ok())
            .find(|message: &Value| message["id"] == 2)
            .unwrap_or_else(|| panic!("{tool} got no answer: {text}"));
        let result = &message["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        if result["isError"] == true {
            let (code, message) = text.split_once(": ").unwrap();
            Err((code.to_string(), message.to_string()))
        } else {
            Ok(serde_json::from_str(text).unwrap())
        }
    }
}

/// An app and an agent that use the same wallets.
struct Both {
    bridge: Bridge,
    broker: AgentBroker,
    server: AgentServerHandle,
    token: AgentToken,
    mcp: Mcp,
}

fn method(name: &str) -> &'static dyn WalletMethod {
    let methods = wallet_methods().iter();
    *methods.into_iter().find(|m| m.name() == name).unwrap()
}

fn policy(name: &str) -> &'static Policy {
    let Some(Access::Grant(policy)) = policy_for(method(name).operation()) else {
        panic!("{name} can't be granted");
    };
    policy
}

fn tool(name: &str) -> String {
    let name = name.strip_prefix("wallet.").unwrap();
    name.chars()
        .flat_map(|c| {
            let separator = c.is_ascii_uppercase().then_some('_');
            separator.into_iter().chain([c.to_ascii_lowercase()])
        })
        .collect()
}

/// The code an agent gets where an app gets `code`, unless they're the same.
fn agent_code(code: &str, scoped: bool) -> &str {
    match code {
        "app_not_enabled_for_scope" if scoped => "wallet_not_in_scope",
        "app_not_enabled_for_scope" => "no_wallet",
        code => code,
    }
}

impl Both {
    async fn new() -> Self {
        let bridge = Bridge::new(&[]).await;
        let store = AgentStore::open(bridge.dir.path()).await.unwrap();
        let settings = AgentServerSettings {
            enabled: true,
            ..Default::default()
        };
        store.set_server_settings(settings).await.unwrap();
        let agent = Agent {
            id: "agent".to_string(),
            name: "Agent".to_string(),
            level: None,
            capabilities: BTreeSet::new(),
            wallet_scope: WalletScope::AllWallets,
            can_request_permissions: false,
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_used_at_ms: None,
        };
        let token = AgentToken::generate();
        store.insert_agent(&agent, &token.hash()).await.unwrap();
        let gate = Gate::new(bridge.state.clone());
        let broker = AgentBroker::new(gate, store, Arc::new(NoHost));
        let server = start_agent_server(broker.clone(), "1".to_string(), 0).await;
        let server = server.unwrap();
        let mcp = Mcp::connect(server.port(), &token).await;
        Self {
            bridge,
            broker,
            server,
            token,
            mcp,
        }
    }

    async fn grant_agent(&self, capabilities: BTreeSet<Capability>, wallet_scope: WalletScope) {
        let access = AgentAccess::Custom {
            capabilities,
            can_request_permissions: false,
        };
        self.set_agent_access(access, wallet_scope).await;
    }

    async fn set_agent_access(&self, access: AgentAccess, wallet_scope: WalletScope) {
        let store = self.broker.store();
        let agent = store.get_agent("agent").await.unwrap().unwrap();
        let edit = AgentEdit {
            name: agent.name,
            access,
            wallet_scope,
        };
        let updated = store.update_agent("agent", &edit, agent.updated_at_ms);
        assert!(matches!(updated.await, Ok(UpdatedAgent::Saved(_))));
    }

    /// Grants both only what the method needs, for every wallet or only for `wallet`.
    async fn grant(&self, name: &str, wallet: Option<u32>) {
        let (app, agent) = match wallet {
            None => (SageAppWalletScope::AllWallets, WalletScope::AllWallets),
            Some(wallet) => (
                SageAppWalletScope::SelectedWallets {
                    fingerprints: vec![wallet],
                },
                WalletScope::SelectedWallets {
                    fingerprints: vec![wallet],
                },
            ),
        };
        self.bridge.grant_in(name, app);
        self.grant_agent([policy(name).capability].into(), agent)
            .await;
    }

    async fn revoke_all(&self) {
        self.bridge.app.replace_committed(sage_app(&[], &[]));
        self.grant_agent(BTreeSet::new(), WalletScope::AllWallets)
            .await;
    }

    async fn app(&self, name: &str, params: &Value) -> Outcome {
        let request = bridge_request(name, params);
        let method = method(name);
        let result = if let Some(call) = method.call_method() {
            match start_app_call(&self.bridge.gate, &self.bridge.app, call, &request).await {
                Ok(StartedAppCall::Done(result)) => result,
                Ok(StartedAppCall::NeedsApproval { .. }) => panic!("{name} asked for approval"),
                Err(err) => Err(err),
            }
        } else {
            run_app_method(&self.bridge.gate, &self.bridge.app, method, &request).await
        };
        result
            .map(|value| erased_serde::serialize(&*value, serde_json::value::Serializer).unwrap())
            .map_err(|err| (err.code.to_string(), err.message))
    }

    /// Both are refused for the same reason.
    async fn both_refuse(&self, name: &str, params: &Value, code: &str, scoped: bool) {
        let app = self.app(name, params).await.unwrap_err();
        assert_eq!(app.0, code, "{name}");
        let agent = self.mcp.call(&tool(name), params).await.unwrap_err();
        assert_eq!(agent.0, agent_code(code, scoped), "{name}: {}", agent.1);
        if code == "invalid_request" {
            assert_eq!(agent.1, app.1.replace(name, &tool(name)));
        }
    }

    /// Has the agent make a call, and waits until the user is asked.
    async fn ask(&self, name: &str, params: &Value) -> (JoinHandle<Outcome>, PendingAgentApproval) {
        let (mcp, name, params) = (self.mcp.clone(), tool(name), params.clone());
        let call = tokio::spawn(async move { mcp.call(&name, &params).await });
        let pending = async {
            loop {
                let mut pending = self.broker.pending().await.unwrap();
                if !pending.is_empty() {
                    return pending.remove(0);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let pending = timeout(Duration::from_secs(20), pending).await;
        (call, pending.expect("the user is asked"))
    }
}

const NOT_FOR_AGENTS: [&str; 1] = ["wallet.getSecretKey"];

fn agent_requests() -> Vec<(&'static str, Value)> {
    direct_requests()
        .into_iter()
        .chain(requests())
        .filter(|(name, _)| !NOT_FOR_AGENTS.contains(name))
        .collect()
}

#[tokio::test]
async fn apps_and_agents_are_refused_alike() {
    let both = Both::new().await;
    let requests = agent_requests();
    assert_eq!(
        requests.len(),
        wallet_methods().len() - NOT_FOR_AGENTS.len()
    );
    let malformed = json!({ "address": 1, "handle": 1, "offset": "x", "coinSpends": 1 });

    login(&both.bridge.state, both.bridge.first).await;
    both.revoke_all().await;
    for (name, params) in &requests {
        both.both_refuse(name, params, "permission_denied", false)
            .await;
        // The grant is checked before the parameters.
        both.both_refuse(name, &malformed, "permission_denied", false)
            .await;
    }

    for (name, params) in &requests {
        if matches!(policy(name).wallet, WalletRule::None) {
            continue;
        }
        both.grant(name, Some(both.bridge.second)).await;
        both.both_refuse(name, params, "app_not_enabled_for_scope", true)
            .await;
    }

    let mut logged_out = both.bridge.state.write().await;
    logged_out.logout(Logout {}).await.unwrap();
    drop(logged_out);
    for (name, params) in &requests {
        if matches!(policy(name).wallet, WalletRule::None) {
            continue;
        }
        both.grant(name, None).await;
        both.both_refuse(name, params, "app_not_enabled_for_scope", false)
            .await;
    }

    both.bridge.login_watch_wallet().await;
    for (name, params) in &requests {
        if policy(name).signs {
            both.grant(name, None).await;
            both.both_refuse(name, params, "watch_only", false).await;
        }
    }
}

#[tokio::test]
async fn a_level_allows_exactly_its_own_methods() {
    let both = Both::new().await;
    login(&both.bridge.state, both.bridge.first).await;
    // Enough to pass the grant check, but not to ask the user.
    let malformed = json!({ "address": 1, "handle": 1, "offset": "x", "coinSpends": 1 });
    let denied =
        |outcome: Outcome| matches!(outcome, Err((code, _)) if code == "permission_denied");

    let methods: Vec<_> = wallet_methods().iter().map(|m| m.name()).collect();
    let mut all = BTreeSet::new();
    for name in &methods {
        let key = policy(name).capability.key();
        all.insert(serde_json::from_value(json!(key)).unwrap());
    }
    // Apps get this one by requiring it, since the user can't grant it.
    let price = UserBridgeCapability::WalletGetXchUsdPrice;
    assert!(all.remove(&price));
    // An app can't hold this together with sending, and no level has it.
    assert!(all.remove(&UserBridgeCapability::WalletGetSecretKey));
    let all: Vec<UserBridgeCapability> = all.into_iter().collect();

    for level in AccessLevel::ALL {
        let app = sage_app_at_level(*level, &[price], &all);
        both.bridge.app.replace_committed(app);
        both.set_agent_access(
            AgentAccess::Level { level: *level },
            WalletScope::AllWallets,
        )
        .await;

        for name in &methods {
            let allowed = level.capabilities().contains(&policy(name).capability);
            if allowed && *name == "wallet.getXchUsdPrice" {
                continue; // Has no parameters to refuse, so it would use the network.
            }
            let app = both.app(name, &malformed).await;
            assert_eq!(denied(app), !allowed, "app {level:?} {name}");
            if !NOT_FOR_AGENTS.contains(name) {
                let agent = both.mcp.call(&tool(name), &malformed).await;
                assert_eq!(denied(agent), !allowed, "agent {level:?} {name}");
            }
        }
    }
}

#[tokio::test]
async fn apps_and_agents_get_the_same_results() {
    let both = Both::new().await;
    login(&both.bridge.state, both.bridge.first).await;
    for (name, params) in direct_requests() {
        if ONLINE.contains(&name) || NOT_FOR_AGENTS.contains(&name) {
            continue;
        }
        both.grant(name, None).await;
        let app = both.app(name, &params).await;
        assert!(app.is_ok(), "{name}: {app:?}");
        assert_eq!(both.mcp.call(&tool(name), &params).await, app, "{name}");
    }
    for (name, params) in [
        ("wallet.getTransaction", json!({ "height": "x" })),
        ("wallet.checkAddress", json!({})),
        ("wallet.sendXch", send_to("nonsense")),
        (
            "wallet.signMessage",
            json!({ "message": "hi", "publicKey": "x" }),
        ),
        (
            "wallet.createOffer",
            json!({ "offerAssets": [], "requestAssets": [] }),
        ),
    ] {
        both.grant(name, None).await;
        both.both_refuse(name, &params, "invalid_request", false)
            .await;
    }
}

#[tokio::test]
async fn apps_and_agents_ask_the_user_the_same() {
    let both = Both::new().await;
    login(&both.bridge.state, both.bridge.first).await;
    let key = both.bridge.public_key().await;
    for (name, mut params) in requests() {
        if NOT_FOR_AGENTS.contains(&name) {
            continue;
        }
        if name == "wallet.signMessage" {
            params["publicKey"] = json!(key);
        }
        both.grant(name, None).await;
        let fee = (name == "wallet.sendXch").then(|| fee("7"));

        let app = both.bridge.ask(name, &params).await;
        let (call, agent) = both.ask(name, &params).await;
        assert_eq!(
            serde_json::to_value(&agent.body).unwrap(),
            serde_json::to_value(&app.data.approval.body).unwrap(),
            "{name}"
        );
        let request = app.request().unwrap();
        assert_eq!(Some(agent.fingerprint), request.fingerprint);
        assert_eq!(agent.network, request.network);

        let approve = Decision::Approve {
            response: fee.clone(),
            handle_change_acknowledged: false,
        };
        both.broker.resolve(&agent.id, approve).unwrap();
        let agent = call.await.unwrap().map_err(|(code, _)| code);
        let app = both.bridge.approve(app, fee.as_ref()).await;
        let app = app.map_err(|err| err.code.to_string());
        assert_eq!(agent, app, "{name}");
        // The wallet has no coins to spend, but it can sign.
        assert_eq!(app.is_ok(), name.starts_with("wallet.sign"), "{name}");
    }
}

/// Agents get the checks that apps got with partial offers.
#[tokio::test]
async fn an_agents_partial_offer_stays_bound_to_what_the_user_saw() -> anyhow::Result<()> {
    const NAME: &str = "wallet.createPartialOffer";
    let both = Both::new().await;
    login(&both.bridge.state, both.bridge.first).await;
    both.grant(NAME, None).await;
    let wallet = both.bridge.state.read().await.wallet()?;
    let mut cat = wallet.db.asset([0; 32].into()).await?.unwrap();
    cat.hash = [0xab; 32].into();
    let id = cat.hash;
    let approve = || Decision::Approve {
        response: None,
        handle_change_acknowledged: false,
    };
    let code = async |call: JoinHandle<Outcome>| call.await.unwrap().unwrap_err().0;

    // Reopening the same wallet starts a new session. Nothing is awaited between that and the
    // approval, because the broker closes the request as soon as it looks.
    let (call, asked) = both.ask(NAME, &partial_request()).await;
    let body = serde_json::to_value(&asked.body)?;
    assert_eq!(body["summary"]["smallestFill"], "4");
    let mut sage = both.bridge.state.write().await;
    sage.logout(Logout {}).await?;
    let fingerprint = both.bridge.first;
    sage.login(Login { fingerprint }).await?;
    drop(sage);
    both.broker.resolve(&asked.id, approve())?;
    assert_eq!(code(call).await, "wallet_changed");
    let wallet = both.bridge.state.read().await.wallet()?;

    // Found to be revocable after the user was asked.
    let (call, asked) = both.ask(NAME, &partial_request()).await;
    cat.hidden_puzzle_hash = Some([7; 32].into());
    wallet.db.insert_asset(cat).await?;
    both.broker.resolve(&asked.id, approve())?;
    assert_eq!(code(call).await, "invalid_request");

    // Known to be revocable, so it can only be rejected, even if that's forgotten meanwhile.
    let mut other = partial_request();
    other["requestAsset"]["amount"] = json!(11);
    let (call, asked) = both.ask(NAME, &other).await;
    let mut tx = wallet.db.tx().await?;
    tx.update_hidden_puzzle_hash(id, None).await?;
    tx.commit().await?;
    let refused = both.broker.resolve(&asked.id, approve()).unwrap_err();
    assert!(refused.to_string().contains("revocable"), "{refused}");
    both.broker.resolve(&asked.id, Decision::Reject)?;
    assert_eq!(code(call).await, "user_denied");
    Ok(())
}

#[tokio::test]
async fn holding_everything_does_not_skip_the_user() {
    let both = Both::new().await;
    login(&both.bridge.state, both.bridge.first).await;
    let everything = AgentAccess::Custom {
        capabilities: sage_mcp::grantable_capabilities().into_iter().collect(),
        can_request_permissions: false,
    };
    let level = AgentAccess::Level {
        level: AccessLevel::Transact,
    };
    for access in [level, everything] {
        both.set_agent_access(access, WalletScope::AllWallets).await;
        for (name, params) in requests() {
            if NOT_FOR_AGENTS.contains(&name) {
                continue;
            }
            let (call, pending) = both.ask(name, &params).await;
            both.broker.resolve(&pending.id, Decision::Reject).unwrap();
            assert_eq!(call.await.unwrap().unwrap_err().0, "user_denied", "{name}");
        }
    }

    // An app may ignore some of these, but an agent would take silence for agreement.
    for field in [
        "auto_submit",
        "autoSubmit",
        "coin_ids",
        "confirmed_handles",
        "fee_per_cost",
        "repeat_of",
    ] {
        for (name, mut params) in requests() {
            if NOT_FOR_AGENTS.contains(&name) {
                continue;
            }
            params[field] = json!(true);
            let refused = both.mcp.call(&tool(name), &params).await.unwrap_err();
            assert_eq!(refused.0, "invalid_request", "{name} {field}");
            assert!(refused.1.contains(field), "{name}: {}", refused.1);
        }
    }
    assert!(both.broker.pending().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_request_survives_a_port_change() {
    let both = Both::new().await;
    login(&both.bridge.state, both.bridge.first).await;
    both.grant("wallet.signMessage", None).await;
    let params = json!({ "message": "hi", "publicKey": both.bridge.public_key().await });
    let (call, pending) = both.ask("wallet.signMessage", &params).await;

    let server = start_agent_server(both.broker.clone(), "1".to_string(), 0);
    let server = server.await.unwrap();
    call.abort();
    both.server.stop().await;

    let approve = Decision::Approve {
        response: None,
        handle_change_acknowledged: false,
    };
    both.broker.resolve(&pending.id, approve).unwrap();
    let mcp = Mcp::connect(server.port(), &both.token).await;
    let id = json!({ "requestId": pending.id });
    assert!(
        mcp.call("get_request_result", &id)
            .await
            .unwrap()
            .is_string()
    );
    server.stop().await;
}
