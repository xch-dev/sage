use std::{collections::BTreeSet, fmt, future::Future, path::Path, pin::Pin, sync::Arc};

use sage_api::ErrorKind;
use sage_auth::{CallerId, Capability, Gate, WalletScope, validate_grant};
use sage_mcp::{
    Agent, AgentBroker, AgentCapabilityGroup, AgentServerHandle, AgentServerSettings, AgentStore,
    AgentToken, ApprovalHost, CloseReason, DEFAULT_AGENT_SERVER_PORT, Decision,
    PendingAgentApproval, ResolveError, capability_group, grantable_capabilities,
    is_default_capability, start_agent_server, unix_timestamp_ms,
};
use sage_wallet_methods::WalletApprovalResponse;
use serde::{Deserialize, Serialize};
use specta::{Type, specta};
use tauri::{AppHandle, Emitter, Manager, State, command};
use tokio::sync::{Mutex, mpsc};
use tracing::error;
use uuid::Uuid;

use crate::{
    app_state::AppState,
    error::{Error, Result},
};

const MAX_AGENT_NAME_LEN: usize = 64;
const MIN_AGENT_SERVER_PORT: u16 = 1024;
const AGENT_APPROVALS_EVENT: &str = "agent-approvals-changed";

type ServerStart = Pin<Box<dyn Future<Output = anyhow::Result<AgentServerHandle>> + Send>>;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentServerStatus {
    pub running: bool,
    pub enabled: bool,
    pub port: u16,
    /// Why the server failed to start with Sage, while it is still stopped.
    pub start_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilityView {
    pub key: String,
    pub label: String,
    pub description: String,
    pub externally_observable: bool,
    pub reveals_secrets: bool,
    pub group: AgentCapabilityGroup,
    /// Whether it's ticked for a new agent.
    pub granted_by_default: bool,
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
    start_error: Option<String>,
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

/// Checks that agents may have these capabilities, and returns them without duplicates.
fn validate_capabilities(
    agent_id: &str,
    capabilities: Vec<Capability>,
) -> std::result::Result<BTreeSet<Capability>, String> {
    let grantable = grantable_capabilities();
    if let Some(capability) = capabilities.iter().find(|c| !grantable.contains(c)) {
        return Err(format!(
            "Capability {} can't be granted to agents",
            capability.key()
        ));
    }

    let capabilities = capabilities.into_iter().collect();
    validate_grant(&CallerId::Agent(agent_id.to_string()), &capabilities)
        .map_err(|err| err.to_string())?;
    Ok(capabilities)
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

fn server_status(settings: AgentServerSettings, server: &AgentServerState) -> AgentServerStatus {
    let running_port = server.handle.as_ref().map(AgentServerHandle::port);
    AgentServerStatus {
        running: running_port.is_some(),
        enabled: settings.enabled,
        port: running_port.unwrap_or(settings.port),
        start_error: match running_port {
            Some(_) => None,
            None => server.start_error.clone().filter(|_| settings.enabled),
        },
    }
}

/// The status while the store couldn't be opened, which reports why.
fn status_without_store(open_error: impl Into<String>) -> AgentServerStatus {
    AgentServerStatus {
        running: false,
        enabled: false,
        port: DEFAULT_AGENT_SERVER_PORT,
        start_error: Some(open_error.into()),
    }
}

fn capability_views() -> Vec<AgentCapabilityView> {
    grantable_capabilities()
        .into_iter()
        .map(|capability| AgentCapabilityView {
            key: capability.key().to_string(),
            label: capability.label().to_string(),
            description: capability.description().to_string(),
            externally_observable: capability.externally_observable(),
            reveals_secrets: capability.reveals_secrets(),
            group: capability_group(capability),
            granted_by_default: is_default_capability(capability),
        })
        .collect()
}

/// Moves the server to `enabled`/`port`, leaving the old one running if the new bind fails.
async fn change_server<F, Fut>(
    server: &mut Option<AgentServerHandle>,
    enabled: bool,
    port: u16,
    start: F,
) -> anyhow::Result<()>
where
    F: FnOnce(u16) -> Fut,
    Fut: Future<Output = anyhow::Result<AgentServerHandle>>,
{
    if !enabled {
        if let Some(handle) = server.take() {
            handle.stop().await;
        }
        return Ok(());
    }

    if server.as_ref().is_some_and(|handle| handle.port() == port) {
        return Ok(());
    }

    let handle = start(port).await?;
    if let Some(old) = server.replace(handle) {
        old.stop().await;
    }
    Ok(())
}

/// Stores `next` and moves the server to it, restoring the stored settings if either step fails.
async fn apply_server_settings<F, Fut>(
    broker: &AgentBroker,
    server: &mut Option<AgentServerHandle>,
    next: AgentServerSettings,
    start: F,
) -> anyhow::Result<()>
where
    F: FnOnce(u16) -> Fut,
    Fut: Future<Output = anyhow::Result<AgentServerHandle>>,
{
    let store = broker.store();
    let previous = store.get_server_settings().await?;

    let result = match store.set_server_settings(next).await {
        Ok(_) => {
            // The setting already stops new calls. This ends those that were let in before.
            if !next.enabled {
                broker.close_all(CloseReason::ServerOff);
            }
            change_server(server, next.enabled, next.port, start).await
        }
        Err(err) => Err(err),
    };

    if result.is_err()
        && let Err(err) = store.set_server_settings(previous).await
    {
        error!("failed to restore agent server settings: {err}");
    }
    result
}

fn server_starter(app_handle: &AppHandle, broker: &AgentBroker) -> impl FnOnce(u16) -> ServerStart {
    let broker = broker.clone();
    let version = app_handle.package_info().version.to_string();
    move |port| Box::pin(start_agent_server(broker, version, port))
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

pub async fn start_agent_server_if_enabled(app_handle: AppHandle) {
    let state = app_handle.state::<AgentsState>();
    let (Some(store), Some(broker)) = (&state.store, &state.broker) else {
        return;
    };

    forget_deleted_wallets(&app_handle.state::<AppState>(), store).await;

    let settings = match store.get_server_settings().await {
        Ok(settings) => settings,
        Err(err) => {
            error!("failed to read agent server settings: {err}");
            return;
        }
    };

    if !settings.enabled {
        return;
    }

    let mut server = state.server.lock().await;
    let start = server_starter(&app_handle, broker);
    if let Err(err) = change_server(&mut server.handle, true, settings.port, start).await {
        error!("failed to start agent server: {err}");
        server.start_error = Some(err.to_string());
    }
}

#[command]
#[specta]
pub async fn agents_get_server_status(state: State<'_, AgentsState>) -> Result<AgentServerStatus> {
    let Some(store) = &state.store else {
        return Ok(status_without_store(
            state.open_error.clone().unwrap_or_default(),
        ));
    };

    let server = state.server.lock().await;
    let settings = store.get_server_settings().await.map_err(internal)?;
    Ok(server_status(settings, &server))
}

#[command]
#[specta]
pub async fn agents_set_server_settings(
    app_handle: AppHandle,
    state: State<'_, AgentsState>,
    enabled: bool,
    port: u16,
) -> Result<AgentServerStatus> {
    let broker = state.broker()?;

    if port < MIN_AGENT_SERVER_PORT {
        return Err(bad_request(format!(
            "Port must be between {MIN_AGENT_SERVER_PORT} and 65535"
        )));
    }

    let mut server = state.server.lock().await;
    let settings = AgentServerSettings { enabled, port };
    let start = server_starter(&app_handle, broker);
    apply_server_settings(broker, &mut server.handle, settings, start)
        .await
        .map_err(internal)?;
    server.start_error = None;
    Ok(server_status(settings, &server))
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
    Ok(capability_views())
}

#[command]
#[specta]
pub async fn agents_create_agent(
    app_state: State<'_, AppState>,
    state: State<'_, AgentsState>,
    name: String,
    capabilities: Vec<Capability>,
    wallet_scope: WalletScope,
) -> Result<CreatedAgent> {
    let store = state.store()?;
    let id = Uuid::new_v4().to_string();
    validate_agent_name(&name).map_err(bad_request)?;
    let capabilities = validate_capabilities(&id, capabilities).map_err(bad_request)?;
    validate_wallet_scope(&wallet_scope, &wallet_fingerprints(&app_state).await)
        .map_err(bad_request)?;

    let now = unix_timestamp_ms();
    let agent = Agent {
        id,
        name: name.trim().to_string(),
        capabilities,
        wallet_scope,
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
    name: String,
    capabilities: Vec<Capability>,
    wallet_scope: WalletScope,
) -> Result<Agent> {
    let store = state.store()?;
    validate_agent_name(&name).map_err(bad_request)?;
    let capabilities = validate_capabilities(&id, capabilities).map_err(bad_request)?;
    validate_wallet_scope(&wallet_scope, &wallet_fingerprints(&app_state).await)
        .map_err(bad_request)?;

    if !store
        .update_agent(&id, name.trim(), &capabilities, &wallet_scope)
        .await
        .map_err(internal)?
    {
        return Err(not_found(&id));
    }

    store
        .get_agent(&id)
        .await
        .map_err(internal)?
        .ok_or_else(|| not_found(&id))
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
        move |port| Box::pin(start_agent_server(broker, "test".to_string(), port))
    }

    struct NoHost;

    impl ApprovalHost for NoHost {
        fn approvals_changed(&self, _arrived: bool) {}
    }

    fn broker(store: &AgentStore) -> AgentBroker {
        let gate = Gate::new(Arc::new(RwLock::new(Sage::new(Path::new("unused"), true))));
        AgentBroker::new(gate, store.clone(), Arc::new(NoHost))
    }

    #[tokio::test]
    async fn failed_start_keeps_stored_settings() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let before = store.get_server_settings().await.unwrap();

        let occupied = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        let next = AgentServerSettings {
            enabled: true,
            port: busy_port,
        };

        let mut server = None;
        assert!(
            apply_server_settings(&broker(&store), &mut server, next, starter(&broker(&store)))
                .await
                .is_err()
        );
        assert!(server.is_none());
        assert_eq!(store.get_server_settings().await.unwrap(), before);
    }

    #[tokio::test]
    async fn failed_port_change_keeps_old_server() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let mut server = None;
        change_server(&mut server, true, 0, starter(&broker(&store)))
            .await
            .unwrap();
        let old_port = server.as_ref().unwrap().port();

        let occupied = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        assert!(
            change_server(&mut server, true, busy_port, starter(&broker(&store)))
                .await
                .is_err()
        );
        assert_eq!(server.as_ref().map(AgentServerHandle::port), Some(old_port));

        let settings = AgentServerSettings {
            enabled: true,
            port: busy_port,
        };
        let mut state = AgentServerState {
            handle: server,
            start_error: Some("stale".to_string()),
        };
        let status = server_status(settings, &state);
        assert_eq!(status.port, old_port);
        assert_eq!(status.start_error, None);
        state.handle.take().unwrap().stop().await;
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

    #[test]
    fn start_error_is_reported_only_while_enabled_and_stopped() {
        let state = AgentServerState {
            handle: None,
            start_error: Some("address in use".to_string()),
        };
        let enabled = AgentServerSettings {
            enabled: true,
            port: 9258,
        };
        let disabled = AgentServerSettings {
            enabled: false,
            port: 9258,
        };

        assert_eq!(
            server_status(enabled, &state).start_error.as_deref(),
            Some("address in use")
        );
        assert_eq!(server_status(disabled, &state).start_error, None);
    }

    #[test]
    fn status_reports_the_open_error_even_when_disabled() {
        let status = status_without_store("disk full");
        assert!(!status.running && !status.enabled);
        assert_eq!(status.port, 9258);
        assert_eq!(status.start_error.as_deref(), Some("disk full"));
    }

    #[tokio::test]
    async fn port_change_replaces_server_and_disable_stops_it() {
        let dir = tempdir().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let mut server = None;
        change_server(&mut server, true, 0, starter(&broker(&store)))
            .await
            .unwrap();
        let old_port = server.as_ref().unwrap().port();

        let free = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let new_port = free.local_addr().unwrap().port();
        drop(free);
        change_server(&mut server, true, new_port, starter(&broker(&store)))
            .await
            .unwrap();
        assert_eq!(server.as_ref().map(AgentServerHandle::port), Some(new_port));
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, old_port)).expect("old port freed");

        change_server(&mut server, false, new_port, starter(&broker(&store)))
            .await
            .unwrap();
        assert!(server.is_none());
    }

    #[test]
    fn created_agent_debug_redacts_token() {
        let created = CreatedAgent {
            agent: Agent {
                id: "a".to_string(),
                name: "agent".to_string(),
                capabilities: BTreeSet::new(),
                wallet_scope: WalletScope::AllWallets,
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
        let grantable = grantable_capabilities();
        assert_eq!(
            validate_capabilities("a", grantable.clone()),
            Ok(grantable.into_iter().collect())
        );
        assert_eq!(validate_capabilities("a", Vec::new()), Ok(BTreeSet::new()));
        for capability in [
            Capability::WalletSendXchAutoSubmit,
            Capability::WalletGetSecretKey,
            Capability::WalletGetNfts,
        ] {
            let asked = vec![Capability::WalletGetVersion, capability];
            assert!(validate_capabilities("a", asked).is_err(), "{capability:?}");
        }
    }
}
