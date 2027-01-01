use std::{
    future, io,
    path::{Path, PathBuf},
    time::Duration,
};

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
    AgentToken, ClientStream, HandshakeError, LauncherAnswer, LauncherEndpoint, MAX_ANSWER_LEN,
    MAX_REQUEST_LEN, ToolError, authenticate_to_sage, list_agent_tools, read_message,
    server_config, tool_error, write_message,
};

/// The variable the launcher reads its agent's token from.
pub const AGENT_TOKEN_ENV: &str = "SAGE_AGENT_TOKEN";

const NEW_SETUP: &str = "Ask the user to edit this agent in Sage under Settings, Connected Apps, \
    choose Rotate token, put the new token in this app's settings for Sage, and restart the app.";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Sage answers within a minute, unless something it looks up online is slow.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs until the MCP client closes stdin. Nothing else may write to stdout meanwhile.
pub async fn run_agent_launcher(
    root: &Path,
    token: Option<&str>,
    version: String,
) -> anyhow::Result<()> {
    let launcher = AgentLauncher {
        root: root.to_path_buf(),
        token: token.and_then(|token| AgentToken::parse(token.trim())),
        version,
        answer_timeout: ANSWER_TIMEOUT,
    };
    launcher.serve(stdio_pipes()).await?.waiting().await?;
    Ok(())
}

/// Answers what it can by itself, so that a client can start before Sage does.
#[derive(Clone)]
struct AgentLauncher {
    root: PathBuf,
    token: Option<AgentToken>,
    version: String,
    answer_timeout: Duration,
}

impl AgentLauncher {
    async fn connect(&self) -> Result<ClientStream, ToolError> {
        let Some(token) = &self.token else {
            return Err(ToolError::new(
                "invalid_token",
                format!("{AGENT_TOKEN_ENV} isn't set to an agent token. {NEW_SETUP}"),
            ));
        };

        let connect = async {
            // The drive it's on may not have been there before.
            let endpoint = LauncherEndpoint::new(&self.root);
            let mut stream = endpoint.connect().await.map_err(|_| {
                let problem = endpoint.problem();
                problem.map_or_else(unavailable, |problem| {
                    ToolError::new("sage_unavailable", problem)
                })
            })?;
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
            match write_message(&mut stream, request, MAX_REQUEST_LEN).await {
                // Found out before anything was sent.
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    return Err(ToolError::new(
                        "invalid_request",
                        "The request is too large, so it wasn't sent.",
                    ));
                }
                result => result.map_err(|_| unanswered())?,
            }
            read_message(&mut stream, MAX_ANSWER_LEN)
                .await
                .map_err(|_| unanswered())
        };
        timeout(self.answer_timeout, exchange)
            .await
            .unwrap_or_else(|_| Err(unanswered()))
    }
}

fn unanswered() -> ToolError {
    ToolError::new(
        "connection_lost",
        "Sage didn't answer. If this call acts on the wallet, it may still have gone through, so \
         check before you try again.",
    )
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
    use std::{fs, sync::Arc};

    use sage::Sage;
    use sage_auth::{Capability, Gate, WalletScope};
    use serde_json::{Value, json};
    use tempfile::{TempDir, tempdir};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, duplex, split},
        sync::{RwLock, oneshot},
        time::sleep,
    };

    use super::*;
    use crate::{
        AgentBroker, AgentMcpHandler, AgentServerHandle, AgentStore, CONNECTION_LIMITS,
        LauncherListener, NoHost, agent, agent_tools, login, open_store, serve_launchers,
        start_agent_server, two_wallets,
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
                root: dir.path().to_path_buf(),
                token: Some(token),
                version: "test".to_string(),
                answer_timeout: ANSWER_TIMEOUT,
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
    async fn a_data_directory_can_appear_after_the_launcher_starts() {
        let mut f = empty(&[]).await;
        let root = f.dir.path().join("drive");
        f.launcher.root = root.clone();
        assert!(f.call("get_permissions").await.0);

        fs::create_dir(&root).unwrap();
        let server = start_agent_server(f.broker.clone(), "test".to_string(), 0, &root)
            .await
            .unwrap();
        let (error, text) = f.call("get_permissions").await;
        assert!(!error, "{text}");
        server.stop().await;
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
        let mut listener =
            LauncherListener::bind(&LauncherEndpoint::new(&f.launcher.root)).unwrap();
        let server = async {
            let mut stream = listener.accept().await.unwrap();
            crate::authenticate_launcher(&mut stream, &f.store)
                .await
                .unwrap();
            let _: CallToolRequestParams =
                read_message(&mut stream, MAX_REQUEST_LEN).await.unwrap();
        };
        let ((error, text), ()) = tokio::join!(f.call("send_xch"), server);
        assert!(error);
        assert!(text.starts_with("connection_lost"), "{text}");
        assert!(text.contains("may still have gone through"), "{text}");
    }

    #[tokio::test]
    async fn a_sage_that_hangs_is_given_up_on() {
        let mut f = empty(&[]).await;
        f.launcher.answer_timeout = Duration::from_millis(200);
        let mut listener =
            LauncherListener::bind(&LauncherEndpoint::new(&f.launcher.root)).unwrap();
        let hang = async {
            let mut stream = listener.accept().await.unwrap();
            crate::authenticate_launcher(&mut stream, &f.store)
                .await
                .unwrap();
            future::pending::<()>().await;
        };
        let (error, text) = tokio::select! {
            answer = timeout(Duration::from_secs(10), f.call("send_xch")) => answer.unwrap(),
            () = hang => unreachable!(),
        };
        assert!(error);
        assert!(text.starts_with("connection_lost"), "{text}");
    }

    #[tokio::test]
    async fn a_request_that_is_too_large_is_not_said_to_have_gone_through() {
        let f = empty(&[]).await;
        let server = f.start().await;
        let Value::Object(arguments) = json!({ "message": "a".repeat(MAX_REQUEST_LEN) }) else {
            unreachable!()
        };
        let request = CallToolRequestParams::new("sign_message").with_arguments(arguments);
        let (error, text) = text(f.launcher.call(&request).await);
        assert!(error);
        assert!(text.starts_with("invalid_request"), "{text}");
        assert!(text.contains("wasn't sent"), "{text}");
        server.stop().await;
    }

    /// Doesn't wait for the rest of it.
    #[tokio::test]
    async fn sage_hangs_up_on_a_request_that_is_too_large() {
        let f = empty(&[]).await;
        let server = f.start().await;
        let mut stream = f.launcher.connect().await.unwrap();
        let len = u32::try_from(MAX_REQUEST_LEN).unwrap() + 1;
        stream.write_u32(len).await.unwrap();

        let hung_up = timeout(Duration::from_secs(10), stream.read_u8()).await;
        hung_up.expect("it hangs up").unwrap_err();
        server.stop().await;
    }

    #[tokio::test]
    async fn a_long_data_path_is_explained() {
        let mut f = empty(&[]).await;
        f.launcher.root = f.dir.path().join("long".repeat(40));
        let (error, text) = f.call("get_permissions").await;
        assert!(error);
        if cfg!(unix) {
            assert!(text.contains("too long"), "{text}");
        }
    }

    /// Sage has to record a transaction that it has already broadcast.
    #[tokio::test]
    async fn a_running_call_is_not_cut_short_when_the_server_stops() {
        let (sage, a, _, dir) = two_wallets().await;
        login(&sage, a).await;
        let f = fixture_with(sage.clone(), dir, &[Capability::WalletGetWallet]).await;
        let idle = f.broker.holders();
        let handler = AgentMcpHandler {
            broker: f.broker.clone(),
            version: "test".to_string(),
        };
        let listener = LauncherListener::bind(&LauncherEndpoint::new(&f.launcher.root)).unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(serve_launchers(
            listener,
            handler,
            CONNECTION_LIMITS,
            stopped,
        ));

        // Keeps the call from finishing until the server is gone.
        let busy = sage.write().await;
        let stopping = async {
            sleep(Duration::from_secs(1)).await;
            stop.send(()).unwrap();
            server.await.unwrap();
        };
        let ((error, text), ()) = tokio::join!(f.call("get_wallet"), stopping);
        assert!(error);
        assert!(text.starts_with("connection_lost"), "{text}");
        assert!(f.broker.holders() > idle, "the call was cut short");

        drop(busy);
        timeout(Duration::from_secs(10), async {
            while f.broker.holders() > idle {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the call finishes");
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
