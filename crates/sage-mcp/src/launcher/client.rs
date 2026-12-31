use std::{future, path::Path, time::Duration};

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ListToolsResult,
        PaginatedRequestParams, ServerConfig,
    },
    service::RequestContext,
    transport::stdio_pipes,
};
use tokio::time::timeout;

use crate::{
    AgentToken, ClientStream, HandshakeError, LauncherAnswer, LauncherEndpoint, ToolError,
    authenticate_to_sage, list_agent_tools, read_message, server_config, tool_error, write_message,
};

/// The variable the launcher reads its agent's token from.
pub const AGENT_TOKEN_ENV: &str = "SAGE_AGENT_TOKEN";

/// Why the launcher can't be used with a data directory.
pub const LAUNCHER_PATH_TOO_LONG: &str = "The path of Sage's data directory is too long for \
    clients that start Sage. Set SAGE_ROOT to a shorter one, or use a client that connects over \
    HTTP.";

const NEW_SETUP: &str = "Ask the user to edit this agent in Sage under Settings, Connected Apps, \
    choose Rotate token, copy the new setup into this app, and restart the app.";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs until the MCP client closes stdin. Nothing else may write to stdout meanwhile.
pub async fn run_agent_launcher(
    root: &Path,
    token: Option<&str>,
    version: String,
) -> anyhow::Result<()> {
    let launcher = AgentLauncher {
        endpoint: LauncherEndpoint::new(root),
        token: token.and_then(|token| AgentToken::parse(token.trim())),
        version,
    };
    launcher.serve(stdio_pipes()).await?.waiting().await?;
    Ok(())
}

/// Answers what it can by itself, so that a client can start before Sage does.
#[derive(Clone)]
struct AgentLauncher {
    endpoint: LauncherEndpoint,
    token: Option<AgentToken>,
    version: String,
}

impl AgentLauncher {
    async fn connect(&self) -> Result<ClientStream, ToolError> {
        let Some(token) = &self.token else {
            return Err(ToolError::new(
                "invalid_token",
                format!("{AGENT_TOKEN_ENV} isn't set to an agent token. {NEW_SETUP}"),
            ));
        };
        if !self.endpoint.is_supported() {
            return Err(ToolError::new("sage_unavailable", LAUNCHER_PATH_TOO_LONG));
        }

        let connect = async {
            let mut stream = self.endpoint.connect().await.map_err(|_| unavailable())?;
            let authenticated = authenticate_to_sage(&mut stream, token).await;
            authenticated.map_err(handshake_error)?;
            Ok(stream)
        };
        timeout(CONNECT_TIMEOUT, connect)
            .await
            .unwrap_or_else(|_| Err(unavailable()))
    }

    async fn call(&self, request: &CallToolRequestParams) -> Result<LauncherAnswer, ToolError> {
        let mut stream = self.connect().await?;
        let exchange = async {
            write_message(&mut stream, request).await?;
            read_message(&mut stream).await
        };
        exchange.await.map_err(|_| {
            ToolError::new(
                "connection_lost",
                "The connection to Sage ended before it answered. If this call acts on the \
                 wallet, it may still have gone through, so check before you try again.",
            )
        })
    }
}

fn unavailable() -> ToolError {
    ToolError::new(
        "sage_unavailable",
        "Couldn't reach Sage. Ask the user to open Sage, and to start the agent server under \
         Settings, Connected Apps.",
    )
}

fn handshake_error(err: HandshakeError) -> ToolError {
    match err {
        HandshakeError::UnknownToken => ToolError::new(
            "invalid_token",
            format!(
                "Sage doesn't know this agent's token. It was rotated, or the agent was revoked. \
                 If the agent is still listed: {NEW_SETUP}"
            ),
        ),
        HandshakeError::OtherVersion => ToolError::new(
            "sage_unavailable",
            "Sage was updated while it or this app was open. Ask the user to restart both.",
        ),
        HandshakeError::Unavailable => unavailable(),
        HandshakeError::Impostor => ToolError::new(
            "sage_unavailable",
            "What answered couldn't prove that it's Sage, so nothing was sent to it.",
        ),
    }
}

impl ServerHandler for AgentLauncher {
    fn get_info(&self) -> ServerConfig {
        server_config(self.version.clone())
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + Send + '_ {
        future::ready(Ok(list_agent_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result: CallToolResult = match self.call(&request).await {
            Ok(LauncherAnswer::Result(result)) => result,
            Ok(LauncherAnswer::Error(err)) => return Err(err),
            Err(err) => tool_error(&err),
        };
        Ok(result.into())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sage::Sage;
    use sage_auth::{Capability, Gate, WalletScope};
    use serde_json::{Value, json};
    use tempfile::{TempDir, tempdir};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex, split},
        sync::RwLock,
        time::sleep,
    };

    use super::*;
    use crate::{
        AgentBroker, AgentServerHandle, AgentStore, LauncherListener, NoHost, agent, agent_tools,
        login, open_store, start_agent_server, two_wallets,
    };

    struct Fixture {
        dir: TempDir,
        store: AgentStore,
        broker: AgentBroker,
        launcher: AgentLauncher,
    }

    impl Fixture {
        async fn start(&self) -> AgentServerHandle {
            start_agent_server(self.broker.clone(), "test".to_string(), 0, self.dir.path())
                .await
                .unwrap()
        }

        /// The text of the tool's result, and whether it's an error.
        async fn call(&self, name: &'static str) -> (bool, String) {
            text(self.launcher.call(&CallToolRequestParams::new(name)).await)
        }
    }

    fn text(answer: Result<LauncherAnswer, ToolError>) -> (bool, String) {
        let result = match answer {
            Ok(LauncherAnswer::Result(result)) => result,
            Ok(LauncherAnswer::Error(err)) => panic!("{err:?}"),
            Err(err) => tool_error(&err),
        };
        let text = result.content[0].as_text().unwrap().text.clone();
        (result.is_error == Some(true), text)
    }

    async fn fixture(sage: Sage, dir: TempDir, capabilities: &[Capability]) -> Fixture {
        fixture_with(Arc::new(RwLock::new(sage)), dir, capabilities).await
    }

    async fn fixture_with(
        sage: Arc<RwLock<Sage>>,
        dir: TempDir,
        capabilities: &[Capability],
    ) -> Fixture {
        let store = open_store(dir.path()).await;
        let token = AgentToken::generate();
        store
            .insert_agent(&agent(capabilities, WalletScope::AllWallets), &token.hash())
            .await
            .unwrap();
        Fixture {
            broker: AgentBroker::new(Gate::new(sage), store.clone(), Arc::new(NoHost)),
            store,
            launcher: AgentLauncher {
                endpoint: LauncherEndpoint::new(dir.path()),
                token: Some(token),
                version: "test".to_string(),
            },
            dir,
        }
    }

    async fn empty(capabilities: &[Capability]) -> Fixture {
        let dir = tempdir().unwrap();
        fixture(Sage::new(dir.path(), true), dir, capabilities).await
    }

    #[tokio::test]
    async fn a_call_reaches_the_wallet_and_records_the_use() {
        let (sage, a, _, dir) = two_wallets().await;
        login(&sage, a).await;
        let f = fixture_with(sage, dir, &[Capability::WalletGetWallet]).await;
        let server = f.start().await;

        let (error, text) = f.call("get_wallet").await;
        assert!(!error, "{text}");
        assert!(text.contains(&a.to_string()), "{text}");
        let agent = f.store.get_agent("agent-1").await.unwrap().unwrap();
        assert!(agent.last_used_at_ms.is_some());
        server.stop().await;
    }

    #[tokio::test]
    async fn a_launcher_outlives_the_server() {
        let f = empty(&[]).await;
        let (error, text) = f.call("get_permissions").await;
        assert!(error);
        assert!(text.starts_with("sage_unavailable"), "{text}");

        for _ in 0..2 {
            let server = f.start().await;
            let (error, text) = f.call("get_permissions").await;
            assert!(!error, "{text}");
            server.stop().await;

            let (error, text) = f.call("get_permissions").await;
            assert!(error);
            assert!(text.starts_with("sage_unavailable"), "{text}");
        }
    }

    #[tokio::test]
    async fn permissions_and_pausing_apply_on_the_next_call() {
        let f = empty(&[]).await;
        let server = f.start().await;
        let (error, text) = f.call("get_coins").await;
        assert!(error);
        assert!(text.starts_with("permission_denied"), "{text}");

        f.store.set_agent_paused("agent-1", true).await.unwrap();
        let (error, text) = f.call("get_permissions").await;
        assert!(error);
        assert!(text.contains("paused"), "{text}");
        server.stop().await;
    }

    #[tokio::test]
    async fn a_rotated_or_revoked_token_is_refused() {
        let mut f = empty(&[]).await;
        let server = f.start().await;

        let new = AgentToken::generate();
        f.store
            .set_agent_token_hash("agent-1", &new.hash())
            .await
            .unwrap();
        let (error, text) = f.call("get_permissions").await;
        assert!(error);
        assert!(text.starts_with("invalid_token"), "{text}");

        f.launcher.token = Some(new);
        assert!(!f.call("get_permissions").await.0);
        f.store.delete_agent("agent-1").await.unwrap();
        assert!(
            f.call("get_permissions")
                .await
                .1
                .starts_with("invalid_token")
        );
        server.stop().await;
    }

    #[tokio::test]
    async fn an_unknown_tool_is_a_protocol_error() {
        let f = empty(&[]).await;
        let server = f.start().await;
        let answer = f.launcher.call(&CallToolRequestParams::new("nope")).await;
        let Ok(LauncherAnswer::Error(err)) = answer else {
            panic!("{answer:?}");
        };
        assert!(err.message.contains("unknown tool"));
        server.stop().await;
    }

    #[tokio::test]
    async fn a_missing_token_is_explained() {
        let mut f = empty(&[]).await;
        f.launcher.token = None;
        let (error, text) = f.call("get_permissions").await;
        assert!(error);
        assert!(text.contains(AGENT_TOKEN_ENV), "{text}");
    }

    /// Something else at Sage's address that hangs up after the first message.
    #[tokio::test]
    async fn an_answer_that_never_comes_may_have_gone_through() {
        let f = empty(&[]).await;
        let mut listener = LauncherListener::bind(&f.launcher.endpoint).unwrap();
        let server = async {
            let mut stream = listener.accept().await.unwrap();
            crate::authenticate_launcher(&mut stream, &f.store)
                .await
                .unwrap();
            let _: CallToolRequestParams = read_message(&mut stream).await.unwrap();
        };
        let ((error, text), ()) = tokio::join!(f.call("send_xch"), server);
        assert!(error);
        assert!(text.starts_with("connection_lost"), "{text}");
        assert!(text.contains("may still have gone through"), "{text}");
    }

    #[tokio::test]
    async fn tools_are_listed_while_sage_is_closed() {
        let f = empty(&[]).await;
        let (client, server) = duplex(1 << 20);
        let running = tokio::spawn(async move {
            f.launcher.serve(split(server)).await?.waiting().await?;
            anyhow::Ok(())
        });
        let (read, mut write) = split(client);
        let mut lines = BufReader::new(read).lines();
        let mut send = async move |message: Value| {
            write
                .write_all(format!("{message}\n").as_bytes())
                .await
                .unwrap();
        };

        send(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "test", "version": "1" }
            }}),
        )
        .await;
        let answer: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(answer["result"]["serverInfo"]["name"], "sage");

        send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
        send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
        let answer: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let tools = answer["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), agent_tools().len());

        // The client hanging up ends it.
        drop((send, lines));
        timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    /// A launcher whose call waits for the user.
    async fn asking() -> (Fixture, AgentServerHandle, CallToolRequestParams) {
        let (sage, a, _, dir) = two_wallets().await;
        login(&sage, a).await;
        let f = fixture_with(sage, dir, &[]).await;
        let agent = f.store.get_agent("agent-1").await.unwrap().unwrap();
        let mut edit = agent.edit();
        edit.can_request_permissions = true;
        f.store
            .update_agent("agent-1", &edit, agent.updated_at_ms)
            .await
            .unwrap();
        let server = f.start().await;
        let Value::Object(arguments) = json!({ "capabilities": ["wallet.get_coins"] }) else {
            unreachable!()
        };
        let request = CallToolRequestParams::new("request_permissions").with_arguments(arguments);
        (f, server, request)
    }

    async fn wait_until_asked(broker: &AgentBroker) -> String {
        timeout(Duration::from_secs(10), async {
            loop {
                if let Some(pending) = broker.pending().await.unwrap().pop() {
                    return pending.id;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn stopping_the_server_tells_a_waiting_launcher() {
        let (f, server, request) = asking().await;
        let stop = async {
            wait_until_asked(&f.broker).await;
            server.stop().await;
        };
        let (answer, ()) = tokio::join!(f.launcher.call(&request), stop);
        let (error, text) = text(answer);
        assert!(error);
        assert!(text.contains("stopped the agent server"), "{text}");
    }

    #[tokio::test]
    async fn a_request_outlives_the_launcher_that_made_it() {
        let (f, server, request) = asking().await;
        let id = tokio::select! {
            answer = f.launcher.call(&request) => panic!("{answer:?}"),
            id = wait_until_asked(&f.broker) => id,
        };
        // Long enough for Sage to notice that the launcher hung up.
        sleep(Duration::from_millis(200)).await;
        assert_eq!(wait_until_asked(&f.broker).await, id);
        server.stop().await;
    }
}
