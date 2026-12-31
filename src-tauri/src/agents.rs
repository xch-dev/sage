use std::{
    collections::BTreeSet,
    fmt,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use anyhow::Context;
use sage_api::ErrorKind;
use sage_auth::{CallerId, Capability, Gate, WalletScope, validate_grant};
use sage_mcp::{
    Agent, AgentBroker, AgentCapabilityView, AgentEdit, AgentServerHandle, AgentServerSettings,
    AgentStore, AgentToken, ApprovalHost, CloseReason, DEFAULT_AGENT_SERVER_PORT, Decision,
    LauncherEndpoint, PendingAgentApproval, ResolveError, UpdatedAgent, grantable_capabilities,
    start_agent_server, unix_timestamp_ms,
};
use sage_wallet_methods::WalletApprovalResponse;
use serde::{Deserialize, Serialize};
use specta::{Type, specta};
use tauri::{AppHandle, Emitter, Manager, State, Window, command};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{Mutex, mpsc, oneshot};
use tracing::error;
use uuid::Uuid;

#[cfg(target_os = "linux")]
use crate::AppImage;
use crate::{
    AgentLauncherCommand, Installation,
    app_state::AppState,
    desktop_extension::desktop_extension,
    error::{Error, Result},
};

const MAX_AGENT_NAME_LEN: usize = 64;
const MIN_AGENT_SERVER_PORT: u16 = 1024;
const AGENT_APPROVALS_EVENT: &str = "agent-approvals-changed";

type ServerStart = Pin<Box<dyn Future<Output = anyhow::Result<AgentServerHandle>> + Send>>;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentServerStatus {
    /// The port the server is listening on, while it runs.
    pub running_port: Option<u16>,
    pub run_on_startup: bool,
    /// The saved port, which the server uses the next time it starts.
    pub port: u16,
    /// Why the server last failed to start, or can't.
    pub error: Option<String>,
    /// Whether the agents database is open. Nothing here works without it.
    pub available: bool,
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CreatedAgent {
    pub agent: Agent,
    pub token: String,
}

impl fmt::Debug for CreatedAgent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedAgent")
            .field("agent", &self.agent)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// An agent's request, as its dialog shows it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentApprovalView {
    #[serde(flatten)]
    pub approval: PendingAgentApproval,
    pub wallet_name: Option<String>,
}

#[derive(Debug, Default)]
struct AgentServerState {
    handle: Option<AgentServerHandle>,
    /// Why the server last failed to start.
    error: Option<String>,
}

impl AgentServerState {
    /// Starts the server when Sage does, if the user wants that.
    async fn start_on_startup<F, Fut>(&mut self, store: &AgentStore, start: F) -> anyhow::Result<()>
    where
        F: FnOnce(u16) -> Fut,
        Fut: Future<Output = anyhow::Result<AgentServerHandle>>,
    {
        if store.get_server_settings().await?.run_on_startup {
            self.start(store, start).await?;
        }
        Ok(())
    }

    /// Starts the server on the saved port, unless it's already running.
    async fn start<F, Fut>(&mut self, store: &AgentStore, start: F) -> anyhow::Result<()>
    where
        F: FnOnce(u16) -> Fut,
        Fut: Future<Output = anyhow::Result<AgentServerHandle>>,
    {
        if self.handle.is_some() {
            return Ok(());
        }

        let port = store.get_server_settings().await?.port;
        match start(port).await {
            Ok(handle) => {
                self.handle = Some(handle);
                self.error = None;
                Ok(())
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                Err(err)
            }
        }
    }

    async fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.stop().await;
        }
        self.error = None;
    }

    fn status(&self, settings: AgentServerSettings) -> AgentServerStatus {
        AgentServerStatus {
            running_port: self.handle.as_ref().map(AgentServerHandle::port),
            run_on_startup: settings.run_on_startup,
            port: settings.port,
            error: self.error.clone(),
            available: true,
        }
    }
}

/// Shows agents' requests in the main window.
pub struct MainWindow(pub AppHandle);

impl ApprovalHost for MainWindow {
    fn approvals_changed(&self, _arrived: bool) {
        if let Err(err) = self.0.emit_to("main", AGENT_APPROVALS_EVENT, ()) {
            error!("failed to tell the main window about an agent's request: {err}");
        }
    }
}

/// The agent store and server, managed on desktop only.
#[derive(Debug)]
pub struct AgentsState {
    broker: Option<AgentBroker>,
    store: Option<AgentStore>,
    open_error: Option<String>,
    /// Sage's data directory, where launchers find the server.
    root: PathBuf,
    server: Mutex<AgentServerState>,
}

impl AgentsState {
    /// Opens the store in `path`, keeping the error instead if it can't be opened.
    pub async fn open(path: &Path, gate: Gate, host: Arc<dyn ApprovalHost>) -> Self {
        let (store, open_error) = match AgentStore::open(path).await {
            Ok(store) => (Some(store), None),
            Err(err) => {
                error!("failed to open the agents database: {err:#}");
                (None, Some(format!("{err:#}")))
            }
        };

        Self {
            broker: store
                .clone()
                .map(|store| AgentBroker::new(gate, store, host)),
            store,
            open_error,
            root: path.to_path_buf(),
            server: Mutex::default(),
        }
    }

    fn store(&self) -> Result<&AgentStore> {
        self.store.as_ref().ok_or_else(|| self.unavailable())
    }

    fn broker(&self) -> Result<&AgentBroker> {
        self.broker.as_ref().ok_or_else(|| self.unavailable())
    }

    fn unavailable(&self) -> Error {
        error(
            ErrorKind::Internal,
            format!(
                "The agents database couldn't be opened: {}",
                self.open_error.as_deref().unwrap_or_default()
            ),
        )
    }
}

fn validate_agent_name(name: &str) -> std::result::Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Agent name can't be empty".to_string());
    }
    if name.chars().count() > MAX_AGENT_NAME_LEN {
        return Err(format!(
            "Agent name can't be longer than {MAX_AGENT_NAME_LEN} characters"
        ));
    }
    Ok(())
}

/// Checks that agents may have these capabilities.
fn validate_capabilities(
    agent_id: &str,
    capabilities: &BTreeSet<Capability>,
) -> std::result::Result<(), String> {
    let grantable = grantable_capabilities();
    if let Some(capability) = capabilities.iter().find(|c| !grantable.contains(c)) {
        return Err(format!(
            "Capability {} can't be granted to agents",
            capability.key()
        ));
    }

    validate_grant(&CallerId::Agent(agent_id.to_string()), capabilities)
        .map_err(|err| err.to_string())
}

/// Checks what the user entered, and trims the name.
async fn validate_edit(app_state: &AppState, id: &str, mut edit: AgentEdit) -> Result<AgentEdit> {
    validate_agent_name(&edit.name).map_err(bad_request)?;
    validate_capabilities(id, &edit.capabilities).map_err(bad_request)?;
    validate_wallet_scope(&edit.wallet_scope, &wallet_fingerprints(app_state).await)
        .map_err(bad_request)?;
    edit.name = edit.name.trim().to_string();
    Ok(edit)
}

fn validate_wallet_scope(
    wallet_scope: &WalletScope,
    existing: &[u32],
) -> std::result::Result<(), String> {
    let WalletScope::SelectedWallets { fingerprints } = wallet_scope else {
        return Ok(());
    };

    match fingerprints.iter().find(|f| !existing.contains(f)) {
        Some(fingerprint) => Err(format!("Wallet {fingerprint} doesn't exist")),
        None => Ok(()),
    }
}

async fn wallet_fingerprints(app_state: &AppState) -> Vec<u32> {
    let sage = app_state.read().await;
    sage.wallet_config
        .wallets
        .iter()
        .map(|wallet| wallet.fingerprint)
        .collect()
}

fn error(kind: ErrorKind, reason: impl Into<String>) -> Error {
    Error {
        kind,
        reason: reason.into(),
        handle_error_code: None,
        recipients: None,
    }
}

fn bad_request(reason: impl Into<String>) -> Error {
    error(ErrorKind::Api, reason)
}

fn not_found(id: &str) -> Error {
    error(ErrorKind::NotFound, format!("Agent {id} not found"))
}

#[allow(clippy::needless_pass_by_value)] // Used with `map_err`
fn internal(err: anyhow::Error) -> Error {
    error(ErrorKind::Internal, format!("{err:#}"))
}

/// The status while the store couldn't be opened, which reports why.
fn status_without_store(reason: String) -> AgentServerStatus {
    AgentServerStatus {
        running_port: None,
        run_on_startup: false,
        port: DEFAULT_AGENT_SERVER_PORT,
        error: Some(reason),
        available: false,
    }
}

fn server_starter(
    app_handle: &AppHandle,
    broker: &AgentBroker,
    root: &Path,
) -> impl FnOnce(u16) -> ServerStart + use<> {
    let (broker, root) = (broker.clone(), root.to_path_buf());
    let version = app_handle.package_info().version.to_string();
    move |port| Box::pin(async move { start_agent_server(broker, version, port, &root).await })
}

/// Drops deleted wallets from agent scopes, now and whenever one is deleted. Importing a wallet
/// again mustn't give an agent its access back.
async fn forget_deleted_wallets(app_state: &AppState, store: &AgentStore) {
    let (sender, mut deleted) = mpsc::unbounded_channel();
    app_state.write().await.deleted_wallets = Some(sender);

    let wallets = wallet_fingerprints(app_state).await;
    if let Err(err) = store.retain_agent_wallets(&wallets).await {
        error!("failed to drop deleted wallets from agent scopes: {err:#}");
    }

    let store = store.clone();
    tokio::spawn(async move {
        while let Some(fingerprint) = deleted.recv().await {
            if let Err(err) = store.forget_wallet(fingerprint).await {
                error!("failed to drop wallet {fingerprint} from agent scopes: {err:#}");
            }
        }
    });
}

pub async fn start_agent_server_on_startup(app_handle: AppHandle) {
    let state = app_handle.state::<AgentsState>();
    let (Some(store), Some(broker)) = (&state.store, &state.broker) else {
        return;
    };

    forget_deleted_wallets(&app_handle.state::<AppState>(), store).await;

    let start = server_starter(&app_handle, broker, &state.root);
    let mut server = state.server.lock().await;
    if let Err(err) = server.start_on_startup(store, start).await {
        error!("failed to start agent server: {err:#}");
    }
}

#[command]
#[specta]
pub async fn agents_get_server_status(state: State<'_, AgentsState>) -> Result<AgentServerStatus> {
    let store = match state.store() {
        Ok(store) => store,
        Err(err) => return Ok(status_without_store(err.reason)),
    };

    let server = state.server.lock().await;
    let settings = store.get_server_settings().await.map_err(internal)?;
    Ok(server.status(settings))
}

/// How a client that starts its MCP servers as programs, such as Claude Desktop, starts Sage's.
#[command]
#[specta]
#[allow(clippy::needless_pass_by_value)] // Required by Tauri
pub fn agents_get_launcher_command(
    app_handle: AppHandle,
    state: State<'_, AgentsState>,
) -> Result<AgentLauncherCommand> {
    launcher_command(&app_handle, &state.root)
}

/// Asks where to save the Claude Desktop extension. Returns false if the user cancels.
#[command]
#[specta]
pub async fn agents_save_desktop_extension(
    // Not a `WebviewWindow`, which Tauri refuses while a Sage App is open in the window.
    window: Window,
    state: State<'_, AgentsState>,
) -> Result<bool> {
    let launcher = launcher_command(window.app_handle(), &state.root)?;
    let extension = desktop_extension(&launcher).map_err(internal)?;

    let (sender, chosen) = oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_file_name("Sage.mcpb")
        .add_filter("Claude Desktop", &["mcpb"])
        .save_file(|path| drop(sender.send(path)));
    let Some(path) = chosen.await.ok().flatten() else {
        return Ok(false);
    };

    let path = path.into_path().map_err(|err| internal(err.into()))?;
    let saved = tokio::fs::write(&path, extension).await;
    saved
        .with_context(|| format!("Sage couldn't save {}", path.display()))
        .map_err(internal)?;
    Ok(true)
}

fn launcher_command(app_handle: &AppHandle, root: &Path) -> Result<AgentLauncherCommand> {
    if let Some(problem) = LauncherEndpoint::new(root).problem() {
        return Err(error(ErrorKind::Internal, problem));
    }

    #[cfg(target_os = "linux")]
    let appimage = {
        let env = app_handle.env();
        let (file, unpacked) = (env.appimage, env.appdir);
        file.zip(unpacked).map(|(file, unpacked)| AppImage {
            file: file.into(),
            unpacked: unpacked.into(),
        })
    };
    #[cfg(not(target_os = "linux"))]
    let (appimage, _) = (None, app_handle);

    let launcher = Installation::current(appimage).and_then(Installation::launcher);
    launcher.map_err(internal)
}

/// Starts the server until it's stopped or Sage closes.
#[command]
#[specta]
pub async fn agents_start_server(
    app_handle: AppHandle,
    state: State<'_, AgentsState>,
) -> Result<()> {
    let broker = state.broker()?;
    let start = server_starter(&app_handle, broker, &state.root);
    let mut server = state.server.lock().await;
    server.start(broker.store(), start).await.map_err(internal)
}

#[command]
#[specta]
pub async fn agents_stop_server(state: State<'_, AgentsState>) -> Result<()> {
    state.server.lock().await.stop().await;
    Ok(())
}

#[command]
#[specta]
pub async fn agents_set_run_on_startup(
    state: State<'_, AgentsState>,
    run_on_startup: bool,
) -> Result<()> {
    let saved = state.store()?.set_run_on_startup(run_on_startup).await;
    saved.map_err(internal)
}

/// Saves the port for the next time the server starts.
#[command]
#[specta]
pub async fn agents_set_server_port(state: State<'_, AgentsState>, port: u16) -> Result<()> {
    let store = state.store()?;
    if port < MIN_AGENT_SERVER_PORT {
        return Err(bad_request(format!(
            "The port must be between {MIN_AGENT_SERVER_PORT} and 65535"
        )));
    }

    // Held so that a start that follows right away uses the new port.
    let _server = state.server.lock().await;
    store.set_server_port(port).await.map_err(internal)
}

#[command]
#[specta]
pub async fn agents_list_agents(
    app_state: State<'_, AppState>,
    state: State<'_, AgentsState>,
) -> Result<Vec<Agent>> {
    let store = state.store()?;
    let wallets = wallet_fingerprints(&app_state).await;
    store.retain_agent_wallets(&wallets).await.map_err(internal)
}

#[command]
#[specta]
pub async fn agents_list_capabilities(
    state: State<'_, AgentsState>,
) -> Result<Vec<AgentCapabilityView>> {
    state.store()?;
    Ok(grantable_capabilities()
        .into_iter()
        .map(Into::into)
        .collect())
}

#[command]
#[specta]
pub async fn agents_create_agent(
    app_state: State<'_, AppState>,
    state: State<'_, AgentsState>,
    edit: AgentEdit,
) -> Result<CreatedAgent> {
    let store = state.store()?;
    let id = Uuid::new_v4().to_string();
    let edit = validate_edit(&app_state, &id, edit).await?;

    let now = unix_timestamp_ms();
    let agent = Agent {
        id,
        name: edit.name,
        capabilities: edit.capabilities,
        wallet_scope: edit.wallet_scope,
        can_request_permissions: edit.can_request_permissions,
        paused: false,
        created_at_ms: now,
        updated_at_ms: now,
        last_used_at_ms: None,
    };
    let token = AgentToken::generate();

    store
        .insert_agent(&agent, &token.hash())
        .await
        .map_err(internal)?;

    Ok(CreatedAgent {
        agent,
        token: token.expose().to_string(),
    })
}

#[command]
#[specta]
pub async fn agents_update_agent(
    app_state: State<'_, AppState>,
    state: State<'_, AgentsState>,
    id: String,
    edit: AgentEdit,
    expected_updated_at_ms: i64,
) -> Result<Agent> {
    let store = state.store()?;
    let edit = validate_edit(&app_state, &id, edit).await?;

    let updated = store.update_agent(&id, &edit, expected_updated_at_ms).await;
    match updated.map_err(internal)? {
        UpdatedAgent::Saved(agent) => Ok(agent),
        UpdatedAgent::NotFound => Err(not_found(&id)),
        UpdatedAgent::Changed => Err(bad_request(
            "This agent changed while you were editing it. Close it and open it again.",
        )),
    }
}

/// Stops an agent and rejects what it's asking for, or lets it go on.
#[command]
#[specta]
pub async fn agents_set_paused(
    state: State<'_, AgentsState>,
    id: String,
    paused: bool,
) -> Result<Agent> {
    let agent = state.store()?.set_agent_paused(&id, paused).await;
    let agent = agent.map_err(internal)?.ok_or_else(|| not_found(&id))?;
    if paused {
        state.broker()?.close_agent(&id, CloseReason::Paused);
    }
    Ok(agent)
}

#[command]
#[specta]
pub async fn agents_rotate_agent_token(
    state: State<'_, AgentsState>,
    id: String,
) -> Result<String> {
    let store = state.store()?;
    let token = AgentToken::generate();

    if !store
        .set_agent_token_hash(&id, &token.hash())
        .await
        .map_err(internal)?
    {
        return Err(not_found(&id));
    }

    state.broker()?.close_agent(&id, CloseReason::TokenRotated);
    Ok(token.expose().to_string())
}

#[command]
#[specta]
pub async fn agents_revoke_agent(state: State<'_, AgentsState>, id: String) -> Result<()> {
    let store = state.store()?;
    if !store.delete_agent(&id).await.map_err(internal)? {
        return Err(not_found(&id));
    }
    state.broker()?.close_agent(&id, CloseReason::Revoked);
    Ok(())
}

/// Agents' requests that wait for the user, oldest first.
#[command]
#[specta]
pub async fn agents_list_approvals(
    app_state: State<'_, AppState>,
    state: State<'_, AgentsState>,
) -> Result<Vec<AgentApprovalView>> {
    // Agents can't connect without their database, so nothing is waiting.
    let Some(broker) = &state.broker else {
        return Ok(Vec::new());
    };

    let approvals = broker.pending().await.map_err(internal)?;
    let sage = app_state.read().await;
    Ok(approvals
        .into_iter()
        .map(|approval| {
            let mut wallets = sage.wallet_config.wallets.iter();
            AgentApprovalView {
                wallet_name: wallets
                    .find(|wallet| wallet.fingerprint == approval.fingerprint)
                    .map(|wallet| wallet.name.clone()),
                approval,
            }
        })
        .collect())
}

/// Tells an agent what the user decided. `response` is what they chose in the dialog.
#[command]
#[specta]
pub async fn agents_resolve_approval(
    state: State<'_, AgentsState>,
    id: String,
    approved: bool,
    response: Option<WalletApprovalResponse>,
    handle_change_acknowledged: bool,
) -> Result<()> {
    let decision = if approved {
        Decision::Approve {
            response,
            handle_change_acknowledged,
        }
    } else {
        Decision::Reject
    };
    state
        .broker()?
        .resolve(&id, decision)
        .map_err(|err| match err {
            ResolveError::NotWaiting => error(ErrorKind::NotFound, err.to_string()),
            ResolveError::Invalid(_) => bad_request(err.to_string()),
        })
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, time::Duration};

    use rustls::crypto::aws_lc_rs::default_provider;
    use sage::Sage;
    use sage_api::{DeleteWallet, ImportWallet};
    use tempfile::tempdir;
    use tokio::{
        sync::RwLock,
        time::{sleep, timeout},
    };

    use super::*;

    #[tokio::test]
    async fn an_imported_wallet_is_not_given_back_to_agents() {
        let _ = default_provider().install_default();
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let mut sage = Sage::new(dir.path(), true);
        sage.config.network.discover_peers = false;
        let _events = sage.initialize().await.unwrap();
        let import = || ImportWallet {
            name: "Test".to_string(),
            key: format!("{}about", "abandon ".repeat(11)),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: false,
            emoji: None,
        };
        let fingerprint = sage.import_wallet(import()).await.unwrap().fingerprint;
        let app_state: AppState = Arc::new(RwLock::new(sage));

        let agent = Agent {
            id: "a".to_string(),
            name: "agent".to_string(),
            capabilities: BTreeSet::new(),
            wallet_scope: WalletScope::SelectedWallets {
                fingerprints: vec![fingerprint],
            },
            can_request_permissions: false,
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_used_at_ms: None,
        };
        store.insert_agent(&agent, "hash").await.unwrap();
        forget_deleted_wallets(&app_state, &store).await;
        let scope = async || store.get_agent("a").await.unwrap().unwrap().wallet_scope;
        assert_eq!(scope().await, agent.wallet_scope);

        // Imported again under the same lock, so only the deletion itself can drop it.
        let mut sage = app_state.write().await;
        sage.delete_wallet(DeleteWallet {
            fingerprint,
            delete_keys: true,
        })
        .await
        .unwrap();
        sage.import_wallet(import()).await.unwrap();
        drop(sage);

        let none = WalletScope::SelectedWallets {
            fingerprints: Vec::new(),
        };
        timeout(Duration::from_secs(5), async {
            while scope().await != none {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    /// Starts servers for a wallet that no test uses.
    fn starter(broker: &AgentBroker) -> impl FnOnce(u16) -> ServerStart + use<> {
        let broker = broker.clone();
        move |port| {
            Box::pin(async move {
                let root = tempdir()?;
                start_agent_server(broker, "test".to_string(), port, root.path()).await
            })
        }
    }

    struct NoHost;

    impl ApprovalHost for NoHost {
        fn approvals_changed(&self, _arrived: bool) {}
    }

    fn broker(store: &AgentStore) -> AgentBroker {
        let gate = Gate::new(Arc::new(RwLock::new(Sage::new(Path::new("unused"), true))));
        AgentBroker::new(gate, store.clone(), Arc::new(NoHost))
    }

    /// Listens on a port of its own, so that nothing else can.
    fn occupy_port() -> (std::net::TcpListener, u16) {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    #[tokio::test]
    async fn starting_and_stopping_keep_the_saved_settings() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let broker = broker(&store);
        let mut server = AgentServerState::default();
        store.set_server_port(0).await.unwrap();

        for run_on_startup in [false, true] {
            store.set_run_on_startup(run_on_startup).await.unwrap();
            let settings = store.get_server_settings().await.unwrap();

            server.start(&store, starter(&broker)).await.unwrap();
            let status = server.status(settings);
            let port = status.running_port.unwrap();
            // The saved port, not the one it's on.
            assert_eq!(status.port, 0);
            assert_eq!(status.run_on_startup, run_on_startup);

            server.stop().await;
            assert_eq!(server.status(settings).running_port, None);
            std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("port freed");
            assert_eq!(store.get_server_settings().await.unwrap(), settings);
        }
    }

    #[tokio::test]
    async fn a_failed_start_is_reported_until_it_works() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let broker = broker(&store);
        let (occupied, port) = occupy_port();
        store.set_server_port(port).await.unwrap();
        // Reported whether or not it runs on startup.
        let settings = store.get_server_settings().await.unwrap();
        assert!(!settings.run_on_startup);
        let mut server = AgentServerState::default();

        assert!(server.start(&store, starter(&broker)).await.is_err());
        let status = server.status(settings);
        assert_eq!(status.running_port, None);
        assert!(status.available);
        assert!(status.error.unwrap().contains(&port.to_string()));
        assert_eq!(store.get_server_settings().await.unwrap(), settings);

        drop(occupied);
        server.start(&store, starter(&broker)).await.unwrap();
        let status = server.status(settings);
        assert_eq!(status.running_port, Some(port));
        assert_eq!(status.error, None);
        server.stop().await;
    }

    #[tokio::test]
    async fn starts_with_sage_only_if_the_user_wants_that() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let broker = broker(&store);
        let mut server = AgentServerState::default();
        let (occupied, port) = occupy_port();
        store.set_server_port(port).await.unwrap();

        // Off for a new user. Trying to start would fail, since the port is taken.
        let startup = server.start_on_startup(&store, starter(&broker)).await;
        assert!(startup.is_ok() && server.handle.is_none());

        store.set_run_on_startup(true).await.unwrap();
        let settings = store.get_server_settings().await.unwrap();
        let startup = server.start_on_startup(&store, starter(&broker)).await;
        assert!(startup.is_err() && server.error.is_some());
        assert_eq!(store.get_server_settings().await.unwrap(), settings);

        drop(occupied);
        let startup = server.start_on_startup(&store, starter(&broker)).await;
        assert!(startup.is_ok());
        assert_eq!(server.status(settings).running_port, Some(port));
        server.stop().await;
    }

    #[tokio::test]
    async fn starting_again_keeps_the_running_server() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let broker = broker(&store);
        let mut server = AgentServerState::default();
        store.set_server_port(0).await.unwrap();
        server.start(&store, starter(&broker)).await.unwrap();
        let port = server.handle.as_ref().map(AgentServerHandle::port);

        let (_occupied, busy_port) = occupy_port();
        store.set_server_port(busy_port).await.unwrap();
        server.start(&store, starter(&broker)).await.unwrap();
        assert_eq!(server.handle.as_ref().map(AgentServerHandle::port), port);
        server.stop().await;
    }

    #[test]
    fn scope_naming_a_missing_wallet_is_rejected() {
        let scope = |fingerprints: &[u32]| WalletScope::SelectedWallets {
            fingerprints: fingerprints.to_vec(),
        };

        assert!(validate_wallet_scope(&WalletScope::AllWallets, &[]).is_ok());
        assert!(validate_wallet_scope(&scope(&[7]), &[7, 8]).is_ok());
        assert!(validate_wallet_scope(&scope(&[7, 9]), &[7, 8]).is_err());
    }

    #[tokio::test]
    async fn status_reports_why_the_store_did_not_open() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let gate = Gate::new(Arc::new(RwLock::new(Sage::new(Path::new("unused"), true))));
        let state = AgentsState::open(&file, gate, Arc::new(NoHost)).await;

        let status = status_without_store(state.store().unwrap_err().reason);
        assert!(!status.available && !status.run_on_startup);
        assert_eq!((status.running_port, status.port), (None, 9258));
        let error = status.error.unwrap();
        assert!(error.starts_with("The agents database couldn't be opened: "));
    }

    #[test]
    fn created_agent_debug_redacts_token() {
        let created = CreatedAgent {
            agent: Agent {
                id: "a".to_string(),
                name: "agent".to_string(),
                capabilities: BTreeSet::new(),
                wallet_scope: WalletScope::AllWallets,
                can_request_permissions: false,
                paused: false,
                created_at_ms: 1,
                updated_at_ms: 1,
                last_used_at_ms: None,
            },
            token: "sage_agent_secret".to_string(),
        };
        assert!(!format!("{created:?}").contains("sage_agent_secret"));
    }

    #[test]
    fn validate_rejects_blank_name() {
        assert!(validate_agent_name("   ").is_err());
        assert!(validate_agent_name("").is_err());
        assert!(validate_agent_name(&"x".repeat(65)).is_err());
    }

    #[test]
    fn validate_accepts_a_name() {
        assert!(validate_agent_name("Claude").is_ok());
        assert!(validate_agent_name(&"x".repeat(64)).is_ok());
    }

    #[test]
    fn agents_are_only_granted_capabilities_with_a_tool() {
        let grantable = grantable_capabilities().into_iter().collect();
        assert_eq!(validate_capabilities("a", &grantable), Ok(()));
        assert_eq!(validate_capabilities("a", &BTreeSet::new()), Ok(()));
        for capability in [
            Capability::WalletSendXchAutoSubmit,
            Capability::WalletGetSecretKey,
            Capability::WalletGetNfts,
        ] {
            let asked = [Capability::WalletGetVersion, capability].into();
            assert!(
                validate_capabilities("a", &asked).is_err(),
                "{capability:?}"
            );
        }
    }
}
