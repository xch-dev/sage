use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Mutex as SyncMutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use sage_auth::{APPROVAL_TIMEOUT_MS, ApprovalQueue, ApprovalRequest, CallerId, Pendable, Pending};
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Manager, State};
use tokio::sync::{Mutex, Notify, oneshot};

use crate::{
    AppsHostState, BridgeRegistryKind, PendingAppApproval, PendingBridgeApprovalView,
    RustBridgeResponse, answer_pending_approval, comms_debug, emit_bridge_approvals_changed,
    sync_bridge_approval_runtime, unix_timestamp_ms,
};

/// How long an approval waits when the app hasn't subscribed, so its answer is returned from the
/// request itself. sage-app-sdk 0.13 gives up on a request after 3 minutes, counted from just
/// before it's sent, so the approval expires early enough for an approved request to run and
/// answer within that time.
const UNSUBSCRIBED_APPROVAL_TIMEOUT_MS: u64 = APPROVAL_TIMEOUT_MS - 15_000;

/// Where the answer to an approval goes when its app hasn't subscribed: the request itself, which
/// is still waiting to return.
pub(crate) type WaitingRequest = oneshot::Sender<RustBridgeResponse>;

#[derive(Debug, Default)]
pub struct BridgeState {
    network_generation: AtomicU64,
    /// How many pages each app has loaded or closed.
    page_generations: SyncMutex<HashMap<String, u64>>,
    approval_runtime: Mutex<()>,
    pending_approvals: Mutex<ApprovalQueue<PendingAppApproval>>,
    approval_expiry_task: Mutex<Option<JoinHandle<()>>>,
    /// The callback each app webview's SDK registered, keyed by webview label and bridge.
    subscriptions: SyncMutex<HashMap<(String, BridgeRegistryKind), u32>>,
    /// Wakes the expiry loop when an approval is written, since it may expire sooner than the one
    /// the loop is sleeping until.
    approval_written: Notify,
}

/// The network and the page that an app made a request on. Its approval is only good while both
/// last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RequestGeneration {
    network: u64,
    page: u64,
}

impl BridgeState {
    pub(crate) fn generation(&self, app_id: &str) -> RequestGeneration {
        RequestGeneration {
            network: self.network_generation.load(Ordering::Relaxed),
            page: self
                .page_generations
                .lock()
                .expect("page generations lock poisoned")
                .get(app_id)
                .copied()
                .unwrap_or_default(),
        }
    }

    /// Whether the page that asked is still open.
    pub(crate) fn page_is_open(&self, pending: &PendingAppApproval) -> bool {
        self.generation(&pending.app_id).page == pending.generation.page
    }

    /// Makes an app's requests so far unapprovable, since their page is gone.
    fn end_page(&self, app_id: &str) {
        *self
            .page_generations
            .lock()
            .expect("page generations lock poisoned")
            .entry(app_id.to_string())
            .or_default() += 1;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum QueueError {
    NetworkChanged,
    PageClosed,
    TooManyPending,
}

pub(crate) fn subscribe_bridge(
    bridge: &BridgeState,
    webview_label: String,
    registry_kind: BridgeRegistryKind,
    callback: u32,
) {
    bridge
        .subscriptions
        .lock()
        .expect("bridge subscriptions lock poisoned")
        .insert((webview_label, registry_kind), callback);
}

pub(crate) fn bridge_subscription(
    bridge: &BridgeState,
    webview_label: &str,
    registry_kind: BridgeRegistryKind,
) -> Option<u32> {
    bridge
        .subscriptions
        .lock()
        .expect("bridge subscriptions lock poisoned")
        .get(&(webview_label.to_string(), registry_kind))
        .copied()
}

pub(crate) fn remove_bridge_subscriptions(bridge: &BridgeState, webview_label: &str) {
    bridge
        .subscriptions
        .lock()
        .expect("bridge subscriptions lock poisoned")
        .retain(|(label, _), _| label != webview_label);
}

/// Stores an approval for the user to decide on. `needed` is what the gate asked for, if it's for
/// the wallet. If the request itself waits for the answer, the approval expires sooner (see
/// [`UNSUBSCRIBED_APPROVAL_TIMEOUT_MS`]).
pub(crate) async fn write_pending_approval(
    bridge: &BridgeState,
    needed: Option<ApprovalRequest>,
    data: PendingAppApproval,
) -> Result<String, QueueError> {
    let subject = match needed {
        Some(needed) => Pendable::Operation(needed),
        None => Pendable::Other(CallerId::App(data.app_id.clone())),
    };
    let timeout_ms = if data.waiting_request.is_some() {
        UNSUBSCRIBED_APPROVAL_TIMEOUT_MS
    } else {
        APPROVAL_TIMEOUT_MS
    };

    // Check under the same lock as the drain, including requests still preparing a dialog.
    let mut queue = bridge.pending_approvals.lock().await;
    if bridge.generation(&data.app_id).network != data.generation.network {
        return Err(QueueError::NetworkChanged);
    }
    if !bridge.page_is_open(&data) {
        return Err(QueueError::PageClosed);
    }
    let approval_id = queue
        .insert(subject, data, unix_timestamp_ms() as u64, timeout_ms)
        .map_err(|_| QueueError::TooManyPending)?;
    bridge.approval_written.notify_one();

    Ok(approval_id)
}

/// Oldest first.
pub(crate) async fn list_pending_approvals(
    apps_state: &State<'_, AppsHostState>,
) -> Vec<PendingBridgeApprovalView> {
    let pending = apps_state.bridge.pending_approvals.lock().await;

    pending.iter().map(Into::into).collect()
}

/// Removes an approval. Whoever gets it answers it, so the user's decision and the expiry can't
/// both answer one. One whose page is gone stays for [`cancel_closed_pages`] to remove.
pub(crate) async fn take_pending_approval(
    bridge: &BridgeState,
    approval_id: &str,
) -> Option<Pending<PendingAppApproval>> {
    let mut queue = bridge.pending_approvals.lock().await;
    let pending = queue.iter().find(|pending| pending.id() == approval_id)?;
    if !bridge.page_is_open(&pending.data) {
        return None;
    }
    queue.take(approval_id)
}

async fn drain_for_network_change(bridge: &BridgeState) -> Vec<Pending<PendingAppApproval>> {
    let mut queue = bridge.pending_approvals.lock().await;
    bridge.network_generation.fetch_add(1, Ordering::Relaxed);
    std::mem::take(&mut *queue).into_pending()
}

fn network_changed_response(pending: &PendingAppApproval) -> RustBridgeResponse {
    RustBridgeResponse::error(
        &pending.request.id,
        "wallet_changed",
        "The network changed since the approval was requested",
    )
}

/// Closes every approval dialog, since the pages that asked are reloaded when the network changes.
pub(crate) async fn cancel_approvals_on_network_change(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) {
    let cancelled = drain_for_network_change(&apps_state.bridge).await;
    if cancelled.is_empty() {
        return;
    }

    tracing::info!(
        "Network changed, cancelling {} waiting app request(s)",
        cancelled.len()
    );

    for pending in cancelled {
        let id = pending.id().to_string();
        let response = network_changed_response(&pending.data);
        if let Err(err) =
            answer_pending_approval(app_handle, apps_state, pending.data, &response).await
        {
            comms_debug!("approval_cancel:answer_failed id={id} error={err}");
        }
    }

    refresh_approval_window(app_handle, apps_state).await;
}

/// Shows the approvals that are left, after Sage removed some itself.
async fn refresh_approval_window(app_handle: &AppHandle, apps_state: &State<'_, AppsHostState>) {
    if let Err(err) = sync_bridge_approval_runtime(app_handle, apps_state).await {
        comms_debug!("approval_window:sync_failed error={err}");
    }
    emit_bridge_approvals_changed(app_handle, apps_state).await;
}

async fn drain_closed_pages(
    bridge: &BridgeState,
    app_id: &str,
) -> Vec<Pending<PendingAppApproval>> {
    let mut queue = bridge.pending_approvals.lock().await;
    let ids: Vec<_> = queue
        .iter()
        .filter(|pending| pending.data.app_id == app_id && !bridge.page_is_open(&pending.data))
        .map(|pending| pending.id().to_string())
        .collect();
    ids.iter().filter_map(|id| queue.take(id)).collect()
}

/// Cancels what an app's page was waiting for, since the app is closing. Boxed because closing
/// the approval window ends up here too.
pub(crate) fn cancel_approvals_on_close<'a>(
    app_handle: &'a AppHandle,
    apps_state: &'a State<'_, AppsHostState>,
    app_id: &'a str,
) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    apps_state.bridge.end_page(app_id);
    Box::pin(cancel_closed_pages(app_handle, apps_state, app_id))
}

/// Cancels what an app's last page was waiting for. Call it when a new page starts to load, before
/// it can ask for anything.
pub(crate) fn cancel_approvals_on_page_load(app_handle: &AppHandle, app_id: &str) {
    app_handle.state::<AppsHostState>().bridge.end_page(app_id);

    let app_handle = app_handle.clone();
    let app_id = app_id.to_string();
    tauri::async_runtime::spawn(async move {
        cancel_closed_pages(&app_handle, &app_handle.state(), &app_id).await;
    });
}

async fn cancel_closed_pages(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
) {
    // Dropping them answers any request that still waits. The page that asked can't hear more.
    let cancelled = drain_closed_pages(&apps_state.bridge, app_id).await.len();
    // The approval window closes while its sync holds a lock, so it must not sync again.
    if cancelled == 0 {
        return;
    }

    tracing::info!(
        "App {app_id} was closed or reloaded, cancelling {cancelled} waiting request(s)"
    );

    refresh_approval_window(app_handle, apps_state).await;
}

/// Hold the guard until the runtime matches this snapshot. A later cancellation or
/// insertion can still update the queue, but will apply its own snapshot after this one.
pub(crate) async fn approval_runtime_targets(
    bridge: &BridgeState,
) -> (tokio::sync::MutexGuard<'_, ()>, Vec<String>) {
    use std::collections::BTreeSet;

    let guard = bridge.approval_runtime.lock().await;
    let targets = bridge
        .pending_approvals
        .lock()
        .await
        .iter()
        .map(|approval| approval.data.app_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    (guard, targets)
}

pub async fn ensure_approval_expiry_loop(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) {
    let mut guard = apps_state.bridge.approval_expiry_task.lock().await;

    if guard.is_some() {
        return;
    }

    let handle = {
        let app_handle = app_handle.clone();

        tauri::async_runtime::spawn(async move {
            approval_expiry_loop(app_handle).await;
        })
    };

    *guard = Some(handle);
}

async fn approval_expiry_loop(app_handle: AppHandle) {
    comms_debug!("approval_expiry:loop_started");

    loop {
        let apps_state: State<'_, AppsHostState> = app_handle.state();

        // The user may have decided on one meanwhile, in which case it isn't here any more.
        let expired = apps_state
            .bridge
            .pending_approvals
            .lock()
            .await
            .take_expired(unix_timestamp_ms() as u64);
        let any_expired = !expired.is_empty();

        for pending in expired {
            let id = pending.id().to_string();
            comms_debug!(
                "approval_expiry:expired id={id} app={}",
                pending.data.app_id
            );

            let response = RustBridgeResponse::error(
                &pending.data.request.id,
                "approval_timeout",
                "Approval request timed out",
            );
            if let Err(err) =
                answer_pending_approval(&app_handle, &apps_state, pending.data, &response).await
            {
                comms_debug!("approval_expiry:timeout_emit_failed id={id} error={err}");
            }
        }

        if any_expired {
            refresh_approval_window(&app_handle, &apps_state).await;
        }

        let next_expiry = {
            // Held while checking, so that an approval written now starts a new loop.
            let mut task = apps_state.bridge.approval_expiry_task.lock().await;
            let next_expiry = apps_state
                .bridge
                .pending_approvals
                .lock()
                .await
                .next_expiry();
            let Some(next_expiry) = next_expiry else {
                comms_debug!("approval_expiry:empty_stop");
                *task = None;
                return;
            };
            next_expiry
        };

        let sleep_ms = next_expiry.saturating_sub(unix_timestamp_ms() as u64);
        comms_debug!("approval_expiry:sleep ms={}", sleep_ms);
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
            () = apps_state.bridge.approval_written.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use sage_auth::{MAX_PENDING_PER_CALLER, Refusal};
    use serde_json::json;

    use crate::{RustBridgeApprovalBody, RustBridgeApprovalRequest, bridge_request};

    fn approval(
        bridge: &BridgeState,
        app_id: &str,
        waiting_request: Option<WaitingRequest>,
    ) -> PendingAppApproval {
        PendingAppApproval {
            app_id: app_id.to_string(),
            generation: bridge.generation(app_id),
            registry_kind: BridgeRegistryKind::User,
            approval: RustBridgeApprovalRequest {
                body: RustBridgeApprovalBody::OpenExternalUrl {
                    url: "https://example.com".to_string(),
                },
            },
            request: bridge_request("environment.openExternalUrl", &json!({})),
            call: None,
            waiting_request,
        }
    }

    /// Asks for approval of a wallet operation.
    async fn ask_wallet(bridge: &BridgeState, app_id: &str) -> Result<String, QueueError> {
        let needed = ApprovalRequest {
            handle_wallet: None,
            caller: CallerId::App(app_id.to_string()),
            operation: "get_secret_key",
            request: json!({ "fingerprint": 1 }),
            fingerprint: Some(1),
            network: "testnet11".to_string(),
        };
        write_pending_approval(bridge, Some(needed), approval(bridge, app_id, None)).await
    }

    async fn ask_other(bridge: &BridgeState, app_id: &str) -> Result<String, QueueError> {
        write_pending_approval(bridge, None, approval(bridge, app_id, None)).await
    }

    #[tokio::test]
    async fn app_only_approvals_count_towards_the_limit() {
        assert_eq!(MAX_PENDING_PER_CALLER, 3);
        let bridge = BridgeState::default();

        let first = ask_wallet(&bridge, "flooder").await.unwrap();
        ask_wallet(&bridge, "flooder").await.unwrap();
        ask_other(&bridge, "flooder").await.unwrap();
        assert_eq!(
            ask_wallet(&bridge, "flooder").await,
            Err(QueueError::TooManyPending)
        );
        assert_eq!(
            ask_other(&bridge, "flooder").await,
            Err(QueueError::TooManyPending)
        );

        // Other apps have their own allowance.
        ask_wallet(&bridge, "other").await.unwrap();

        // Resolving one makes room for another.
        take_pending_approval(&bridge, &first).await.unwrap();
        ask_other(&bridge, "flooder").await.unwrap();
    }

    #[tokio::test]
    async fn a_waiting_request_gets_the_answer_once_and_expires_sooner() {
        let bridge = BridgeState::default();
        let (sender, receiver) = oneshot::channel();
        let waiting = approval(&bridge, "old-sdk", Some(sender));
        let waiting_id = write_pending_approval(&bridge, None, waiting)
            .await
            .unwrap();
        let subscribed_id = ask_other(&bridge, "new-sdk").await.unwrap();

        let subscribed = take_pending_approval(&bridge, &subscribed_id)
            .await
            .unwrap();
        assert_eq!(
            subscribed.expires_at_ms() - subscribed.created_at_ms(),
            APPROVAL_TIMEOUT_MS
        );
        assert!(subscribed.data.waiting_request.is_none());

        let waiting = take_pending_approval(&bridge, &waiting_id).await.unwrap();
        assert_eq!(
            waiting.expires_at_ms() - waiting.created_at_ms(),
            UNSUBSCRIBED_APPROVAL_TIMEOUT_MS
        );
        assert!(take_pending_approval(&bridge, &waiting_id).await.is_none());

        let sender = waiting.data.waiting_request.unwrap();
        sender
            .send(RustBridgeResponse::error("sage-1", "user_denied", "no"))
            .unwrap();
        let RustBridgeResponse::Error(response) = receiver.await.unwrap() else {
            panic!("the waiting request got the wrong answer");
        };
        assert_eq!(response.error.code, "user_denied");
    }

    #[tokio::test]
    async fn an_approval_is_answered_once() {
        for user_first in [true, false] {
            let bridge = BridgeState::default();
            let id = ask_wallet(&bridge, "app").await.unwrap();
            let mut queue = bridge.pending_approvals.lock().await;
            let expiry = queue.next_expiry().unwrap();

            if user_first {
                let pending = queue.take(&id).unwrap();
                assert!(queue.take_expired(expiry).is_empty());
                let refused = pending.approve(None, expiry).unwrap_err();
                assert_eq!(refused.0, Refusal::ApprovalExpired);
            } else {
                assert_eq!(queue.take_expired(expiry).len(), 1);
                assert!(queue.take(&id).is_none());
            }
        }
    }

    #[test]
    fn subscriptions_are_per_webview_and_bridge() {
        let bridge = BridgeState::default();

        subscribe_bridge(&bridge, "app-a".to_string(), BridgeRegistryKind::User, 1);
        subscribe_bridge(
            &bridge,
            "system-app-b".to_string(),
            BridgeRegistryKind::User,
            2,
        );
        subscribe_bridge(
            &bridge,
            "system-app-b".to_string(),
            BridgeRegistryKind::System,
            3,
        );

        assert_eq!(
            bridge_subscription(&bridge, "app-a", BridgeRegistryKind::User),
            Some(1)
        );
        assert_eq!(
            bridge_subscription(&bridge, "app-a", BridgeRegistryKind::System),
            None
        );
        assert_eq!(
            bridge_subscription(&bridge, "app-c", BridgeRegistryKind::User),
            None
        );

        // A reloaded page subscribes again with a new callback.
        subscribe_bridge(&bridge, "app-a".to_string(), BridgeRegistryKind::User, 4);
        assert_eq!(
            bridge_subscription(&bridge, "app-a", BridgeRegistryKind::User),
            Some(4)
        );

        remove_bridge_subscriptions(&bridge, "system-app-b");
        assert_eq!(
            bridge_subscription(&bridge, "system-app-b", BridgeRegistryKind::User),
            None
        );
        assert_eq!(
            bridge_subscription(&bridge, "system-app-b", BridgeRegistryKind::System),
            None
        );
        assert_eq!(
            bridge_subscription(&bridge, "app-a", BridgeRegistryKind::User),
            Some(4)
        );
    }

    #[tokio::test]
    async fn delayed_runtime_sync_only_shows_live_approvals() {
        let bridge = BridgeState::default();
        ask_wallet(&bridge, "old").await.unwrap();
        let (guard, targets) = approval_runtime_targets(&bridge).await;
        assert_eq!(targets, ["old"]);
        assert!(bridge.approval_runtime.try_lock().is_err());
        drain_for_network_change(&bridge).await;
        drop(guard);
        assert!(approval_runtime_targets(&bridge).await.1.is_empty());
        ask_other(&bridge, "fresh").await.unwrap();
        assert_eq!(approval_runtime_targets(&bridge).await.1, ["fresh"]);
    }

    #[tokio::test]
    async fn reloading_keeps_new_approvals_and_refuses_late_ones_from_the_old_network() {
        let bridge = BridgeState::default();
        let late = approval(&bridge, "app", None);
        let old = ask_wallet(&bridge, "app").await.unwrap();
        let cancelled = drain_for_network_change(&bridge).await;
        let fresh = ask_wallet(&bridge, "app").await.unwrap();
        let late = write_pending_approval(&bridge, None, late).await;
        assert_eq!(late, Err(QueueError::NetworkChanged));
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].id(), old);
        assert!(take_pending_approval(&bridge, &fresh).await.is_some());
    }

    #[tokio::test]
    async fn changing_network_takes_every_approval_and_answers_with_wallet_changed() {
        let bridge = BridgeState::default();
        ask_wallet(&bridge, "wallet").await.unwrap();
        let (sender, receiver) = oneshot::channel();
        let waiting = approval(&bridge, "old-sdk", Some(sender));
        write_pending_approval(&bridge, None, waiting)
            .await
            .unwrap();

        let taken = drain_for_network_change(&bridge).await;
        let apps: Vec<_> = taken.iter().map(|p| p.data.app_id.as_str()).collect();
        assert_eq!(apps, ["wallet", "old-sdk"]);
        assert!(drain_for_network_change(&bridge).await.is_empty());

        for pending in taken {
            let response = network_changed_response(&pending.data);
            if let Some(sender) = pending.data.waiting_request {
                sender.send(response).unwrap();
            }
        }
        let RustBridgeResponse::Error(response) = receiver.await.unwrap() else {
            panic!("a cancelled approval was answered as a success");
        };
        assert_eq!(response.error.code, "wallet_changed");
    }

    async fn waiting_apps(bridge: &BridgeState) -> Vec<String> {
        let queue = bridge.pending_approvals.lock().await;
        queue.iter().map(|p| p.data.app_id.clone()).collect()
    }

    #[tokio::test]
    async fn closing_or_reloading_an_app_cancels_only_what_its_old_page_asked() {
        let bridge = BridgeState::default();
        let (sender, receiver) = oneshot::channel();
        ask_wallet(&bridge, "app").await.unwrap();
        let waiting = approval(&bridge, "app", Some(sender));
        write_pending_approval(&bridge, None, waiting)
            .await
            .unwrap();
        ask_wallet(&bridge, "other").await.unwrap();

        // The new page can ask before the old page's approvals are drained.
        bridge.end_page("app");
        let fresh = ask_wallet(&bridge, "app").await.unwrap();

        assert_eq!(drain_closed_pages(&bridge, "app").await.len(), 2);
        assert!(receiver.await.is_err());
        assert_eq!(waiting_apps(&bridge).await, ["other", "app"]);
        assert!(drain_closed_pages(&bridge, "app").await.is_empty());
        assert!(take_pending_approval(&bridge, &fresh).await.is_some());
    }

    #[tokio::test]
    async fn an_old_page_cannot_ask_late_or_be_approved_before_the_drain() {
        let bridge = BridgeState::default();
        let old = ask_wallet(&bridge, "app").await.unwrap();
        let late = approval(&bridge, "app", None);

        bridge.end_page("app");
        assert_eq!(
            write_pending_approval(&bridge, None, late).await,
            Err(QueueError::PageClosed)
        );
        assert!(take_pending_approval(&bridge, &old).await.is_none());
        assert_eq!(drain_closed_pages(&bridge, "app").await[0].id(), old);
    }
}
