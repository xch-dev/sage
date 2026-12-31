//! Runs the real program with `--mcp`, as an MCP client does.
#![cfg(not(mobile))]

use std::{collections::BTreeSet, path::Path, process::Stdio, sync::Arc, time::Duration};

use sage::Sage;
use sage_auth::{Gate, WalletScope};
use sage_mcp::{
    AGENT_TOKEN_ENV, Agent, AgentBroker, AgentStore, AgentToken, ApprovalHost, start_agent_server,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::RwLock,
    time::timeout,
};

const PATIENCE: Duration = Duration::from_secs(30);

struct NoHost;

impl ApprovalHost for NoHost {
    fn approvals_changed(&self, _arrived: bool) {}
}

struct Client {
    process: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
}

impl Client {
    fn start(root: &Path, token: &AgentToken) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_sage-tauri"))
            .arg("--mcp")
            .env("SAGE_ROOT", root)
            .env(AGENT_TOKEN_ENV, token.expose())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            stdin: process.stdin.take().unwrap(),
            stdout: BufReader::new(process.stdout.take().unwrap()).lines(),
            process,
        }
    }

    async fn send(&mut self, message: Value) {
        let line = format!("{message}\n");
        self.stdin.write_all(line.as_bytes()).await.unwrap();
    }

    /// Fails if the program writes anything but the answer to stdout.
    async fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        let line = timeout(PATIENCE, self.stdout.next_line()).await.unwrap();
        let answer: Value = serde_json::from_str(&line.unwrap().unwrap()).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        answer["result"].clone()
    }

    async fn permissions(&mut self, id: u32) -> Value {
        self.request(id, "tools/call", json!({ "name": "get_permissions" }))
            .await
    }
}

#[tokio::test]
async fn the_program_serves_a_client_before_during_and_after_sage_runs() {
    let dir = tempdir().unwrap();
    let store = AgentStore::open(dir.path()).await.unwrap();
    let token = AgentToken::generate();
    let agent = Agent {
        id: "a".to_string(),
        name: "agent".to_string(),
        capabilities: BTreeSet::new(),
        wallet_scope: WalletScope::AllWallets,
        can_request_permissions: false,
        paused: false,
        created_at_ms: 1,
        updated_at_ms: 1,
        last_used_at_ms: None,
    };
    store.insert_agent(&agent, &token.hash()).await.unwrap();

    let mut client = Client::start(dir.path(), &token);
    let hello = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "test", "version": "1" }
    });
    let info = client.request(1, "initialize", hello).await;
    assert_eq!(info["serverInfo"]["name"], "sage");
    client
        .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await;
    let tools = client.request(2, "tools/list", json!({})).await;
    assert!(!tools["tools"].as_array().unwrap().is_empty());

    let closed = client.permissions(3).await;
    assert_eq!(closed["isError"], true, "{closed}");

    let gate = Gate::new(Arc::new(RwLock::new(Sage::new(dir.path(), true))));
    let broker = AgentBroker::new(gate, store, Arc::new(NoHost));
    let server = start_agent_server(broker, "test".to_string(), 0, dir.path())
        .await
        .unwrap();
    let open = client.permissions(4).await;
    assert_ne!(open["isError"], true, "{open}");

    server.stop().await;
    let closed = client.permissions(5).await;
    assert_eq!(closed["isError"], true, "{closed}");

    let Client {
        mut process,
        stdin,
        stdout,
    } = client;
    drop(stdin);
    let status = timeout(PATIENCE, process.wait()).await.unwrap().unwrap();
    assert!(status.success());
    let mut rest = String::new();
    stdout.into_inner().read_to_string(&mut rest).await.unwrap();
    assert_eq!(rest, "");
}
