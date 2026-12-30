mod record;

pub use record::{
    AgentApprovalBody, AgentGrantBody, CloseReason, Decision, EarlierAgentRequest,
    PendingAgentApproval, ResolveError,
};

pub(crate) use record::{AgentRef, CallOutcome};

use std::{
    collections::BTreeSet,
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sage_api::{GetNetwork, GetWallet};
use sage_auth::{
    APPROVAL_TIMEOUT_MS, AccessLevel, ApprovalQueue, CallerId, CallerSource, Capability, Gate,
    MAX_PENDING_PER_CALLER, Pendable, Refusal, TooManyPending, validate_grant,
};
use sage_wallet_methods::{
    CallError, MethodError, MethodParams, Started, WalletApprovalBody, WalletCall,
    finish_wallet_call, prepare_wallet_call, start_prepared_call,
};
use serde_json::Value;
use tokio::{
    sync::watch,
    time::{Instant, sleep, timeout_at},
};
use uuid::Uuid;

use crate::{
    AddedCapabilities, Agent, AgentCallerSource, AgentPermissions, AgentStore, AgentTool,
    ToolError, grantable_capabilities, unix_timestamp_ms,
};
use record::{ApprovedSource, Ask, Identity, Progress, Record, Work};

/// How long a finished request's result can still be collected or repeated.
const RESULT_LIFETIME_MS: u64 = 600_000;
/// Requests that never ran are only kept so that their error can be collected.
const MAX_FAILED_RECORDS: usize = 20;
const STALE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const MAY_HAVE_BEEN_SENT: &str = "The transaction may still have been sent. Look in \
     get_transactions as well as get_pending_transactions. An empty pending list proves nothing, \
     because confirmed and failed transactions leave it. If you can't tell, ask the user.";

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Shows the user the requests that wait for them.
pub trait ApprovalHost: Send + Sync {
    /// The waiting requests changed. `arrived` is set if one was added.
    fn approvals_changed(&self, arrived: bool);
}

/// Holds agents' requests while the user decides, runs the approved ones, and keeps their results.
/// It belongs to the app rather than to a server, so changing the port loses nothing.
#[derive(Clone)]
pub struct AgentBroker(Arc<Inner>);

struct Inner {
    gate: Gate,
    store: AgentStore,
    host: Arc<dyn ApprovalHost>,
    clock: Clock,
    requests: Mutex<Requests>,
}

#[derive(Default)]
struct Requests {
    /// Oldest first.
    records: Vec<Record>,
    queue: ApprovalQueue<Ask>,
    watching: bool,
}

/// Where a call ended up.
struct Placed {
    id: String,
    new: bool,
    /// Whether it's the result of an earlier request.
    repeated: bool,
}

impl fmt::Debug for AgentBroker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentBroker").finish_non_exhaustive()
    }
}

impl Requests {
    fn record(&mut self, id: &str) -> Option<&mut Record> {
        self.records.iter_mut().find(|record| record.id == id)
    }

    fn finish(&mut self, id: &str, outcome: Result<Value, ToolError>, ran: bool, now_ms: u64) {
        if let Some(record) = self.record(id) {
            record.finish(outcome, ran, now_ms);
        }
    }

    fn forget_old(&mut self, now_ms: u64) {
        self.records.retain(|record| match record.progress {
            Progress::Finished { at_ms, .. } => now_ms < at_ms.saturating_add(RESULT_LIFETIME_MS),
            _ => true,
        });
    }

    /// Joins a request that is the same, or reserves a place for a new one.
    fn place(
        &mut self,
        agent_id: &str,
        identity: Identity,
        capability: Option<Capability>,
        repeat_of: Option<String>,
        now_ms: u64,
    ) -> Result<Placed, ToolError> {
        self.forget_old(now_ms);
        let same = |record: &&Record| record.agent_id == agent_id && record.identity == identity;
        // Newest first, without requests that never ran.
        let mut counts = self
            .records
            .iter()
            .rev()
            .filter(same)
            .filter(|record| !record.is_finished() || record.ran());
        let joined = if let Some(repeat_of) = &repeat_of {
            let already = counts
                .clone()
                .find(|record| record.repeat_of.as_ref() == Some(repeat_of));
            let latest_ran = counts.find(|record| record.ran());
            if already.is_none() && latest_ran.is_none_or(|record| record.id != *repeat_of) {
                return Err(ToolError::new(
                    "invalid_request",
                    "repeatOf must be the requestId of this agent's latest identical request that \
                     ran",
                ));
            }
            already
        } else {
            counts
                .clone()
                .find(|record| !record.is_finished())
                .or_else(|| counts.next())
        };
        if let Some(record) = joined {
            return Ok(Placed {
                id: record.id.clone(),
                new: false,
                repeated: record.is_finished(),
            });
        }

        let own = |record: &&Record| record.agent_id == agent_id;
        let undecided = self.records.iter().filter(own);
        if undecided.filter(|record| record.is_undecided()).count() >= MAX_PENDING_PER_CALLER {
            return Err(too_many_pending());
        }
        self.forget_failed(agent_id);

        let earlier = repeat_of.as_deref().and_then(|earlier| {
            let record = self.records.iter().find(|record| record.id == earlier)?;
            match &record.progress {
                Progress::Finished { at_ms, outcome, .. } => Some(EarlierAgentRequest {
                    finished_at_ms: *at_ms,
                    error: outcome.as_ref().err().map(|err| err.message.clone()),
                    may_have_been_sent: outcome
                        .as_ref()
                        .is_err_and(|err| may_have_been_sent(record.identity.tool, err)),
                }),
                _ => None,
            }
        });
        let similar_approved_at_ms = self.approved_at_ms(agent_id, identity.tool);
        let id = Uuid::new_v4().to_string();
        self.records.push(Record {
            id: id.clone(),
            agent_id: agent_id.to_string(),
            identity,
            capability,
            repeat_of,
            earlier,
            similar_approved_at_ms,
            expires_at_ms: now_ms.saturating_add(APPROVAL_TIMEOUT_MS),
            approved_at_ms: None,
            progress: Progress::Preparing,
            changed: watch::Sender::new(()),
        });
        Ok(Placed {
            id,
            new: true,
            repeated: false,
        })
    }

    /// When the user last approved a request of this kind from the agent.
    fn approved_at_ms(&self, agent_id: &str, tool: &str) -> Option<u64> {
        let similar =
            |record: &&Record| record.agent_id == agent_id && record.identity.tool == tool;
        let similar = self.records.iter().filter(similar);
        similar.filter_map(|record| record.approved_at_ms).max()
    }

    /// Makes room for one more. Agents can make requests that fail without the user's help, so
    /// there's a limit to how many are kept.
    fn forget_failed(&mut self, agent_id: &str) {
        let failed =
            |record: &Record| record.agent_id == agent_id && record.is_finished() && !record.ran();
        let count = self.records.iter().filter(|record| failed(record)).count();
        let mut extra = (count + 1).saturating_sub(MAX_FAILED_RECORDS);
        self.records.retain(|record| {
            let forget = extra > 0 && failed(record);
            extra -= usize::from(forget);
            !forget
        });
    }

    /// Takes the queue entries whose record has finished, and says whether there were any.
    fn drop_finished_asks(&mut self) -> bool {
        let done: Vec<_> = self
            .queue
            .iter()
            .filter(|pending| {
                let id = &pending.data.record_id;
                let record = self.records.iter().find(|record| record.id == *id);
                record.is_none_or(Record::is_finished)
            })
            .map(|pending| pending.id().to_string())
            .collect();
        for id in &done {
            self.queue.take(id);
        }
        !done.is_empty()
    }

    fn approval_id(&self, record_id: &str) -> Option<String> {
        self.queue
            .iter()
            .find(|pending| pending.data.record_id == record_id)
            .map(|pending| pending.id().to_string())
    }

    fn expire(&mut self, now_ms: u64) -> bool {
        let expired = self.queue.take_expired(now_ms);
        for pending in &expired {
            let outcome = Err(refused(&Refusal::ApprovalExpired));
            self.finish(&pending.data.record_id, outcome, false, now_ms);
        }
        !expired.is_empty()
    }
}

fn too_many_pending() -> ToolError {
    ToolError::new("too_many_pending_approvals", TooManyPending.to_string())
}

fn refused(refusal: &Refusal) -> ToolError {
    ToolError::new(refusal.code(), refusal.to_string())
}

fn unknown_request() -> ToolError {
    ToolError::new(
        "unknown_request",
        "there is no such request, or its result is no longer kept",
    )
}

/// Whether running the tool can put a transaction on the network.
fn sends(tool: &str) -> bool {
    matches!(tool, "send_xch" | "create_offer" | "create_partial_offer")
}

/// Whether a call that ran may have put a transaction on the network although it failed. The other
/// codes are for failures before that.
fn may_have_been_sent(tool: &str, error: &ToolError) -> bool {
    sends(tool) && error.code == "internal_error"
}

/// The call without what the user can change in the dialog, or what makes no difference.
fn comparable(tool: &str, call: &WalletCall) -> Result<Value, ToolError> {
    let mut json = call
        .to_json()
        .map_err(|err| ToolError::new("internal_error", err.to_string()))?;
    if tool == "send_xch"
        && let Some(request) = json.as_object_mut()
    {
        request.remove("fee");
        if let Some(Value::String(address)) = request.get_mut("address") {
            *address = address.trim().to_lowercase();
        }
    }
    Ok(json)
}

/// The capabilities named in the arguments of `request_permissions`.
fn requested_capabilities(arguments: &Value) -> Result<BTreeSet<Capability>, ToolError> {
    let invalid = |message: String| ToolError::new("invalid_request", message);
    let keys = arguments["capabilities"]
        .as_array()
        .filter(|keys| !keys.is_empty())
        .ok_or_else(|| invalid("capabilities must be a list of permission keys".to_string()))?;
    let grantable = grantable_capabilities();
    keys.iter()
        .map(|key| {
            key.as_str()
                .and_then(Capability::from_key)
                .filter(|capability| grantable.contains(capability))
                .ok_or_else(|| invalid(format!("agents can't be granted {key}")))
        })
        .collect()
}

fn may_not_ask(level: Option<AccessLevel>) -> ToolError {
    let why = match level {
        Some(_) => "the user gave this agent an access level",
        None => "the user doesn't let this agent ask for more permissions",
    };
    ToolError::new(
        "permission_denied",
        format!(
            "{why}, so asking won't change what it may do. They can change its access in Sage's \
             settings, under Agents"
        ),
    )
}

/// Checks what the dialog checks too, so that a mistake there can't approve too much.
fn check_approval(
    ask: &Ask,
    response: Option<&sage_wallet_methods::WalletApprovalResponse>,
    handle_change_acknowledged: bool,
) -> Result<(), ResolveError> {
    let Work::Call { tool, call, body } = &ask.work else {
        return match response {
            None => Ok(()),
            Some(_) => Err(ResolveError::Invalid(
                "Permissions are approved as they were asked for".to_string(),
            )),
        };
    };
    if let WalletApprovalBody::SendXch {
        handle: Some(handle),
        ..
    } = body
    {
        let Some(record) = &handle.record else {
            return Err(ResolveError::Invalid(
                "The handle couldn't be verified".to_string(),
            ));
        };
        if record.changed_from.is_some() && !handle_change_acknowledged {
            return Err(ResolveError::Invalid(
                "The handle's address has changed, which has to be confirmed".to_string(),
            ));
        }
    }
    if let WalletApprovalBody::CreatePartialOffer { summary } = body
        && summary.requested_revocation_address.is_some()
    {
        return Err(ResolveError::Invalid(
            "Sage can't verify payment in a revocable token".to_string(),
        ));
    }
    call.change(tool.name, response)
        .map(|_| ())
        .map_err(|err| ResolveError::Invalid(err.message))
}

impl AgentBroker {
    pub fn new(gate: Gate, store: AgentStore, host: Arc<dyn ApprovalHost>) -> Self {
        Self::with_clock(gate, store, host, Arc::new(|| unix_timestamp_ms() as u64))
    }

    fn with_clock(
        gate: Gate,
        store: AgentStore,
        host: Arc<dyn ApprovalHost>,
        clock: Clock,
    ) -> Self {
        Self(Arc::new(Inner {
            gate,
            store,
            host,
            clock,
            requests: Mutex::default(),
        }))
    }

    pub(crate) fn gate(&self) -> &Gate {
        &self.0.gate
    }

    pub fn store(&self) -> &AgentStore {
        &self.0.store
    }

    pub(crate) fn source(&self, token_hash: &str) -> Arc<dyn CallerSource> {
        Arc::new(AgentCallerSource::new(
            self.0.store.clone(),
            token_hash.to_string(),
        ))
    }

    fn requests(&self) -> MutexGuard<'_, Requests> {
        let requests = self.0.requests.lock();
        requests.unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        (self.0.clock)()
    }

    /// Asks the user about a call, and waits for its result until `deadline`. The request goes on
    /// without the agent, so one that disconnects can still collect the result.
    pub(crate) async fn call(
        &self,
        agent: &AgentRef,
        tool: &'static AgentTool,
        mut arguments: Value,
        deadline: Instant,
    ) -> Result<CallOutcome, ToolError> {
        let (Some(method), Some(capability)) = (tool.call_method(), tool.capability()) else {
            return Err(ToolError::new(
                "internal_error",
                format!("{} can't ask for approval", tool.name),
            ));
        };
        // Not part of the call, so it's taken out before the arguments are parsed.
        let repeat_of = arguments
            .as_object_mut()
            .and_then(|arguments| arguments.remove("repeatOf"));
        let json = arguments.to_string();
        let source = self.source(&agent.token_hash);
        let params = MethodParams::new(Some(&json));
        let call = prepare_wallet_call(&self.0.gate, &source, method, params)
            .await
            .map_err(|err| ToolError::from_call(tool, method, err))?;
        tool.check_fields(&arguments)?;
        let repeat_of = match repeat_of {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id),
            Some(_) => {
                return Err(ToolError::new(
                    "invalid_request",
                    "repeatOf must be a string",
                ));
            }
        };
        // A retry must not join a dialog from a previous wallet session.
        if matches!(
            &call,
            WalletCall::SendXch(_) | WalletCall::CreatePartialOffer(_)
        ) {
            self.close_stale_sessions().await;
        }
        let (fingerprint, network) = self.open_wallet().await?;
        let identity = Identity {
            tool: tool.name,
            fingerprint: fingerprint.ok_or_else(|| refused(&Refusal::NoWallet))?,
            network,
            call: comparable(tool.name, &call)?,
        };

        let placed = {
            let now_ms = self.now();
            let mut requests = self.requests();
            requests.place(&agent.id, identity, Some(capability), repeat_of, now_ms)?
        };
        if placed.new {
            let broker = self.clone();
            let id = placed.id.clone();
            let token_hash = agent.token_hash.clone();
            self.supervise(placed.id.clone(), false, async move {
                broker.prepare(id, token_hash, tool, call).await;
            });
        }
        self.wait(agent, &placed.id, placed.repeated, deadline)
            .await
    }

    /// The agent's own record, if it may do anything now.
    pub(crate) async fn agent(&self, agent: &AgentRef) -> Result<Agent, ToolError> {
        let source = AgentCallerSource::new(self.0.store.clone(), agent.token_hash.clone());
        source.agent().await.map_err(|err| refused(&err.into()))
    }

    /// Asks the user to add to what the agent may do. Nothing here goes through the gate, so
    /// [`Self::grant`] checks again what the gate would.
    pub(crate) async fn request_permissions(
        &self,
        agent: &AgentRef,
        tool: &'static AgentTool,
        arguments: Value,
        deadline: Instant,
    ) -> Result<CallOutcome, ToolError> {
        let own = self.agent(agent).await?;
        if !own.can_request_permissions {
            return Err(may_not_ask(own.level));
        }
        tool.check_fields(&arguments)?;
        let asked = requested_capabilities(&arguments)?;
        let missing: BTreeSet<_> = asked.difference(&own.capabilities).copied().collect();
        if missing.is_empty() {
            return Ok(CallOutcome::Done(permissions_json(&own)?));
        }
        let id = CallerId::Agent(own.id.clone());
        let all = own.capabilities.union(&missing).copied().collect();
        validate_grant(&id, &all)
            .map_err(|err| ToolError::new("invalid_request", err.to_string()))?;

        let (fingerprint, network) = self.open_wallet().await?;
        let fingerprint = fingerprint.ok_or_else(|| refused(&Refusal::NoWallet))?;
        if !own.wallet_scope.allows(fingerprint) {
            return Err(refused(&Refusal::WalletNotInScope));
        }
        let keys: Vec<_> = missing.iter().map(|capability| capability.key()).collect();
        let identity = Identity {
            tool: tool.name,
            fingerprint,
            network,
            call: Value::from(keys),
        };
        let placed = {
            let now_ms = self.now();
            let mut requests = self.requests();
            requests.place(&agent.id, identity, None, None, now_ms)?
        };
        if placed.new {
            let ask = Ask {
                record_id: placed.id.clone(),
                token_hash: agent.token_hash.clone(),
                work: Work::Grant(missing),
            };
            let broker = self.clone();
            let agent = agent.clone();
            self.supervise(placed.id.clone(), false, async move {
                // Checked again now that there's a request to close, in case it was stopped before.
                match broker.agent(&agent).await {
                    Ok(_) => broker.ask(Pendable::Other(id), ask),
                    Err(err) => {
                        let now_ms = broker.now();
                        let mut requests = broker.requests();
                        requests.finish(&ask.record_id, Err(err), false, now_ms);
                    }
                }
            });
        }
        self.wait(agent, &placed.id, placed.repeated, deadline)
            .await
    }

    /// Adds permissions the user approved, if nothing that allowed asking for them has changed.
    async fn grant(
        &self,
        source: &AgentCallerSource,
        token_hash: &str,
        add: &BTreeSet<Capability>,
        wallet: (u32, String),
        cancelled: &AtomicBool,
    ) -> Result<Value, ToolError> {
        let own = source.agent().await.map_err(|err| refused(&err.into()))?;
        let (fingerprint, network) = self.open_wallet().await?;
        if (fingerprint, &network) != (Some(wallet.0), &wallet.1) {
            return Err(wallet_changed());
        }
        if !own.wallet_scope.allows(wallet.0) {
            return Err(refused(&Refusal::WalletNotInScope));
        }
        if cancelled.load(Ordering::SeqCst) {
            return Err(refused(&Refusal::CallerRevoked));
        }
        let added = self.0.store.add_capabilities(token_hash, add).await;
        let added = added.map_err(|err| {
            ToolError::new(
                "internal_error",
                format!("permissions weren't added: {err}"),
            )
        })?;
        match added {
            AddedCapabilities::Added(agent) => permissions_json(&agent),
            AddedCapabilities::Revoked => Err(refused(&Refusal::CallerRevoked)),
            AddedCapabilities::Paused => Err(refused(&Refusal::CallerPaused)),
            AddedCapabilities::MayNotAsk(level) => Err(may_not_ask(level)),
            AddedCapabilities::Invalid(err) => {
                Err(ToolError::new("invalid_request", err.to_string()))
            }
        }
    }

    /// Waits for the result of an earlier call.
    pub(crate) async fn collect(
        &self,
        agent: &AgentRef,
        request_id: &str,
        deadline: Instant,
    ) -> Result<CallOutcome, ToolError> {
        self.wait(agent, request_id, false, deadline).await
    }

    /// The wallet and network in use now.
    async fn open_wallet(&self) -> Result<(Option<u32>, String), ToolError> {
        let unreadable = |err: sage_auth::GateError| {
            ToolError::new("internal_error", format!("the wallet can't be read: {err}"))
        };
        let lookups = || self.0.gate.lookups();
        let open = lookups().get_wallet(GetWallet { fingerprint: None }).await;
        let network = lookups().get_network(GetNetwork {}).await;
        Ok((
            open.map_err(unreadable)?.wallet.map(|w| w.fingerprint),
            network.map_err(unreadable)?.network.name,
        ))
    }

    /// Runs `work` to its end whatever the agent does, and ends the request if `work` panics.
    fn supervise(&self, id: String, ran: bool, work: impl Future<Output = ()> + Send + 'static) {
        let broker = self.clone();
        tokio::spawn(async move {
            if let Err(err) = tokio::spawn(work).await {
                tracing::error!("agent request {id} failed: {err}");
                let lost = ToolError::new("internal_error", "Sage lost the result of this request");
                let now_ms = broker.now();
                broker.requests().finish(&id, Err(lost), ran, now_ms);
            }
        });
    }

    /// Builds the dialog and shows it.
    async fn prepare(
        &self,
        id: String,
        token_hash: String,
        tool: &'static AgentTool,
        call: WalletCall,
    ) {
        let Some(method) = tool.call_method() else {
            return;
        };
        let source = self.source(&token_hash);
        let (outcome, ran) = match start_prepared_call(&self.0.gate, source, method, call).await {
            Ok(Started::NeedsApproval { needed, body, call }) => {
                let ask = Ask {
                    record_id: id,
                    token_hash,
                    work: Work::Call {
                        tool,
                        call: Box::new(call),
                        body,
                    },
                };
                self.ask(Pendable::Operation(needed), ask);
                return;
            }
            Ok(Started::Done(output)) => (tool.encode(&*output), true),
            Err(err) => (Err(ToolError::from_call(tool, method, err)), false),
        };
        let now_ms = self.now();
        self.requests().finish(&id, outcome, ran, now_ms);
    }

    /// Shows the request to the user, unless it was closed or the wallet changed meanwhile.
    fn ask(&self, subject: Pendable, ask: Ask) {
        let now_ms = self.now();
        let start_watching = {
            let mut requests = self.requests();
            let id = ask.record_id.clone();
            let Some(record) = requests.record(&id) else {
                return;
            };
            // Closed while the dialog was being built.
            if !matches!(record.progress, Progress::Preparing) {
                return;
            }
            if let Pendable::Operation(needed) = &subject
                && (needed.fingerprint != Some(record.identity.fingerprint)
                    || needed.network != record.identity.network)
            {
                record.finish(Err(wallet_changed()), false, now_ms);
                return;
            }
            let inserted = requests
                .queue
                .insert(subject, ask, now_ms, APPROVAL_TIMEOUT_MS);
            if inserted.is_err() {
                requests.finish(&id, Err(too_many_pending()), false, now_ms);
                return;
            }
            if let Some(record) = requests.record(&id) {
                record.expires_at_ms = now_ms.saturating_add(APPROVAL_TIMEOUT_MS);
                record.set(Progress::Waiting);
            }
            !std::mem::replace(&mut requests.watching, true)
        };
        if start_watching {
            tokio::spawn(self.clone().watch());
        }
        self.0.host.approvals_changed(true);
    }

    /// Closes stale requests for as long as any wait. The wallet can also be switched over RPC, so
    /// it's looked at rather than relying on being told.
    async fn watch(self) {
        loop {
            sleep(STALE_CHECK_INTERVAL).await;
            self.close_stale().await;
            let mut requests = self.requests();
            if requests.queue.iter().next().is_none() {
                requests.watching = false;
                return;
            }
        }
    }

    /// Reopening the same wallet preserves its fingerprint and network, but approvals of handles
    /// and partial offers still belong to the original session.
    async fn close_stale_sessions(&self) {
        let bound: Vec<_> = self
            .requests()
            .queue
            .iter()
            .filter_map(|pending| {
                let request = pending.request()?;
                let Work::Call { call, .. } = &pending.data.work else {
                    return None;
                };
                call.needs_same_session(request).then(|| {
                    let id = pending.data.record_id.clone();
                    (id, request.clone(), call.clone())
                })
            })
            .collect();
        let mut stale = Vec::new();
        for (id, request, call) in bound {
            if call.check_wallet(&self.0.gate, &request).await.is_err() {
                stale.push(id);
            }
        }
        if stale.is_empty() {
            return;
        }
        let now_ms = self.now();
        let closed = {
            let mut requests = self.requests();
            for id in stale {
                if let Some(record) = requests.record(&id)
                    && matches!(record.progress, Progress::Waiting)
                {
                    record.finish(Err(wallet_changed()), false, now_ms);
                }
            }
            requests.drop_finished_asks()
        };
        if closed {
            self.0.host.approvals_changed(false);
        }
    }

    /// Closes requests that expired, or whose wallet or network isn't in use any more.
    async fn close_stale(&self) {
        self.close_stale_sessions().await;
        let open = self.open_wallet().await;
        let now_ms = self.now();
        let closed = {
            let mut requests = self.requests();
            let expired = requests.expire(now_ms);
            if let Ok((fingerprint, network)) = open {
                for record in &mut requests.records {
                    let changed = Some(record.identity.fingerprint) != fingerprint
                        || record.identity.network != network;
                    if changed && matches!(record.progress, Progress::Waiting) {
                        record.finish(Err(wallet_changed()), false, now_ms);
                    }
                }
            }
            requests.drop_finished_asks() || expired
        };
        if closed {
            self.0.host.approvals_changed(false);
        }
    }

    async fn wait(
        &self,
        agent: &AgentRef,
        id: &str,
        repeated: bool,
        deadline: Instant,
    ) -> Result<CallOutcome, ToolError> {
        let mut timed_out = false;
        loop {
            let mut changed = {
                let now_ms = self.now();
                let mut requests = self.requests();
                requests.forget_old(now_ms);
                let record = requests
                    .record(id)
                    .filter(|record| record.agent_id == agent.id)
                    .ok_or_else(unknown_request)?;
                if record.is_finished() {
                    break;
                }
                if timed_out {
                    return Ok(CallOutcome::Waiting {
                        request_id: id.to_string(),
                        expires_at_ms: (!matches!(record.progress, Progress::Preparing))
                            .then_some(record.expires_at_ms),
                        running: matches!(record.progress, Progress::Running { .. }),
                    });
                }
                record.changed.subscribe()
            };
            timed_out = timeout_at(deadline, changed.changed()).await.is_err();
        }
        self.hand_over(agent, id, repeated).await
    }

    /// Returns a finished request's result, if the agent may still have it.
    async fn hand_over(
        &self,
        agent: &AgentRef,
        id: &str,
        repeated: bool,
    ) -> Result<CallOutcome, ToolError> {
        let caller = self.source(&agent.token_hash).resolve().await;
        let mut requests = self.requests();
        let record = requests.record(id).ok_or_else(unknown_request)?;
        let Progress::Finished { outcome, ran, .. } = &record.progress else {
            return Err(unknown_request());
        };

        let withheld = match caller {
            Err(err) => Some(refused(&err.into())),
            Ok(caller)
                if *ran
                    && record
                        .capability
                        .is_some_and(|needed| !caller.capabilities.contains(&needed)) =>
            {
                Some(refused(&Refusal::PermissionDenied {
                    operation: record.identity.tool.to_string(),
                }))
            }
            Ok(caller) if *ran && !caller.wallet_scope.allows(record.identity.fingerprint) => {
                Some(refused(&Refusal::WalletNotInScope))
            }
            Ok(_) => None,
        };
        if let Some(mut error) = withheld {
            if *ran {
                error.add("The request ran, but its result can't be shown.");
                if sends(record.identity.tool) {
                    error.add(MAY_HAVE_BEEN_SENT);
                }
            }
            return Err(error);
        }

        match outcome.clone() {
            Ok(value) if repeated => Ok(CallOutcome::Repeated {
                request_id: id.to_string(),
                value,
            }),
            Ok(value) => Ok(CallOutcome::Done(value)),
            Err(mut error) => {
                if *ran && may_have_been_sent(record.identity.tool, &error) {
                    error.add(MAY_HAVE_BEEN_SENT);
                }
                if repeated {
                    error.add(&format!(
                        "This is the result of an identical request that already ran. To ask the \
                         user to do it again, pass repeatOf: \"{id}\"."
                    ));
                }
                Err(error)
            }
        }
    }

    /// Oldest first.
    pub async fn pending(&self) -> anyhow::Result<Vec<PendingAgentApproval>> {
        self.close_stale().await;
        let agents = self.0.store.list_agents().await?;
        let requests = self.requests();
        let record = |id: &str| requests.records.iter().find(|record| record.id == id);
        let pending = requests.queue.iter().filter_map(|pending| {
            let own = record(&pending.data.record_id)?;
            let agent = agents.iter().find(|agent| agent.id == own.agent_id)?;
            let namesakes = agents.iter().filter(|other| other.name == agent.name);
            let similar = requests.approved_at_ms(&own.agent_id, own.identity.tool);
            Some(PendingAgentApproval {
                id: own.id.clone(),
                agent_id: agent.id.clone(),
                agent_name: agent.name.clone(),
                agent_created_at_ms: agent.created_at_ms,
                agent_name_shared: namesakes.count() > 1,
                fingerprint: own.identity.fingerprint,
                network: own.identity.network.clone(),
                body: pending.data.work.body(),
                created_at_ms: pending.created_at_ms(),
                expires_at_ms: pending.expires_at_ms(),
                earlier: own.earlier.clone(),
                similar_approved_at_ms: similar.max(own.similar_approved_at_ms),
            })
        });
        Ok(pending.collect())
    }

    /// Why approving would add nothing, if the user has stopped the agent from asking meanwhile. The
    /// request keeps waiting, so the dialog can say so.
    pub async fn check_may_add(&self, id: &str) -> Result<(), ResolveError> {
        let (token_hash, asked) = {
            let requests = self.requests();
            let mut waiting = requests.queue.iter().map(|pending| &pending.data);
            match waiting.find(|ask| ask.record_id == id) {
                Some(Ask {
                    work: Work::Grant(asked),
                    token_hash,
                    ..
                }) => (token_hash.clone(), asked.clone()),
                _ => return Ok(()),
            }
        };
        // What else could have changed is up to `resolve`.
        let source = AgentCallerSource::new(self.0.store.clone(), token_hash);
        let Ok(own) = source.agent().await else {
            return Ok(());
        };
        if own.can_request_permissions {
            return Ok(());
        }
        if asked.iter().all(|c| own.capabilities.contains(c)) {
            let reason = "This agent already has what it asked for. Reject the request.";
            return Err(ResolveError::Invalid(reason.to_string()));
        }
        let why = match own.level {
            Some(_) => "You gave this agent an access level",
            None => "You stopped this agent from asking for more permissions",
        };
        Err(ResolveError::Invalid(format!(
            "{why}, so this can't be added. Reject the request. To allow it, change the agent's \
             access in Settings and let it ask again."
        )))
    }

    /// Applies what the user decided. An approved call runs in the background. A refused approval
    /// leaves the request waiting.
    pub fn resolve(&self, id: &str, decision: Decision) -> Result<(), ResolveError> {
        let resolved = self.try_resolve(id, decision);
        if !matches!(resolved, Err(ResolveError::Invalid(_))) {
            self.0.host.approvals_changed(false);
        }
        resolved
    }

    fn try_resolve(&self, id: &str, decision: Decision) -> Result<(), ResolveError> {
        let now_ms = self.now();
        let mut requests = self.requests();
        requests.expire(now_ms);
        let approval_id = requests.approval_id(id).ok_or(ResolveError::NotWaiting)?;

        let Decision::Approve {
            response,
            handle_change_acknowledged,
        } = decision
        else {
            requests.queue.take(&approval_id);
            let rejected = ToolError::new("user_denied", "the user rejected the request");
            requests.finish(id, Err(rejected), false, now_ms);
            return Ok(());
        };
        let waiting = requests.queue.iter().find(|p| p.id() == approval_id);
        let ask = &waiting.ok_or(ResolveError::NotWaiting)?.data;
        check_approval(ask, response.as_ref(), handle_change_acknowledged)?;

        let pending = requests.queue.take(&approval_id);
        let pending = pending.ok_or(ResolveError::NotWaiting)?;
        let record = requests.record(id).ok_or(ResolveError::NotWaiting)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        record.approved_at_ms = Some(now_ms);
        record.set(Progress::Running {
            cancelled: cancelled.clone(),
            closed: None,
        });
        let wallet = (record.identity.fingerprint, record.identity.network.clone());
        drop(requests);

        let broker = self.clone();
        let id = id.to_string();
        let token_hash = pending.data.token_hash.clone();
        let (tool, call) = match &pending.data.work {
            Work::Call { tool, call, .. } => (*tool, (**call).clone()),
            Work::Grant(add) => {
                let add = add.clone();
                // It never counts as having run, so asking for the same again opens a new dialog.
                self.supervise(id.clone(), false, async move {
                    let source = AgentCallerSource::new(broker.0.store.clone(), token_hash.clone());
                    let outcome = broker
                        .grant(&source, &token_hash, &add, wallet, &cancelled)
                        .await;
                    broker.finish_approved(&id, outcome, false);
                });
                return Ok(());
            }
        };
        let source = Arc::new(ApprovedSource {
            agent: self.source(&token_hash),
            cancelled,
        });
        self.supervise(id.clone(), true, async move {
            let Some(method) = tool.call_method() else {
                return;
            };
            let gate = &broker.0.gate;
            let response = response.as_ref();
            let result =
                finish_wallet_call(gate, source, method, pending, call, response, now_ms).await;
            let (outcome, ran) = match result {
                Ok(output) => (tool.encode(&*output), true),
                Err(err) => {
                    let ran = matches!(err, CallError::Method(_));
                    (Err(ToolError::from_call(tool, method, err)), ran)
                }
            };
            broker.finish_approved(&id, outcome, ran);
        });
        Ok(())
    }

    fn finish_approved(&self, id: &str, outcome: Result<Value, ToolError>, ran: bool) {
        let now_ms = self.now();
        let mut requests = self.requests();
        let Some(record) = requests.record(id) else {
            return;
        };
        let closed = match record.progress {
            Progress::Running { closed, .. } => closed,
            _ => None,
        };
        let outcome = match closed {
            Some(reason) if !ran || reason == CloseReason::Revoked => Err(reason.error()),
            _ => outcome,
        };
        record.finish(outcome, ran, now_ms);
    }

    /// Ends everything an agent is waiting for, including approved calls that haven't started.
    pub fn close_agent(&self, agent_id: &str, reason: CloseReason) {
        self.close(reason, |record| record.agent_id == agent_id);
    }

    /// Ends everything all agents are waiting for.
    pub fn close_all(&self, reason: CloseReason) {
        self.close(reason, |_| true);
    }

    fn close(&self, reason: CloseReason, matches: impl Fn(&Record) -> bool) {
        let now_ms = self.now();
        let mut requests = self.requests();
        let matching = requests.records.iter_mut().filter(|record| matches(record));
        for record in matching {
            match &mut record.progress {
                Progress::Preparing | Progress::Waiting => {
                    record.finish(Err(reason.error()), false, now_ms);
                }
                Progress::Running { cancelled, closed } => {
                    cancelled.store(true, Ordering::SeqCst);
                    *closed = Some(reason);
                }
                Progress::Finished { outcome, .. } => {
                    if reason == CloseReason::Revoked {
                        *outcome = Err(reason.error());
                    }
                }
            }
        }
        let changed = requests.drop_finished_asks();
        drop(requests);
        if changed {
            self.0.host.approvals_changed(false);
        }
    }
}

pub(crate) fn permissions_json(agent: &Agent) -> Result<Value, ToolError> {
    serde_json::to_value(AgentPermissions::of(agent))
        .map_err(|err| ToolError::new("internal_error", err.to_string()))
}

fn wallet_changed() -> ToolError {
    let error = MethodError::wallet_changed();
    ToolError::new(error.code, error.message)
}

#[cfg(test)]
mod tests;
