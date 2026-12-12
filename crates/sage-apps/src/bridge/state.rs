use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex as SyncMutex;
use std::time::Duration;

use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Manager, State};
use tokio::sync::{Mutex, Notify, oneshot};
use uuid::Uuid;

use crate::{
    AppsHostState, BridgeRegistryKind, PendingBridgeApproval, RustBridgeApprovalRequest,
    RustBridgeRequest, RustBridgeResponse, comms_debug, emit_bridge_approvals_changed,
    emit_timeout_for_pending_approval, sync_bridge_approval_runtime, unix_timestamp_ms,
};

pub(crate) const BRIDGE_APPROVAL_TIMEOUT_MS: u64 = 3 * 60 * 1_000;

/// How long an approval waits when the app hasn't subscribed, so its answer is returned from the
/// request itself. sage-app-sdk 0.13 gives up on a request after 3 minutes, counted from just
/// before it's sent, so the approval expires early enough for an approved request to run and
/// answer within that time.
const UNSUBSCRIBED_APPROVAL_TIMEOUT_MS: u64 = BRIDGE_APPROVAL_TIMEOUT_MS - 15_000;

/// How many approvals one app can have waiting at once. More are refused without a prompt, so
/// an app can't flood the user with prompts in the hope that one is approved by mistake.
pub(crate) const MAX_PENDING_APPROVALS_PER_APP: usize = 3;

/// Where the answer to an approval goes when its app hasn't subscribed: the request itself, which
/// is still waiting to return.
pub(crate) type WaitingRequest = oneshot::Sender<RustBridgeResponse>;

#[derive(Debug, Default)]
pub struct BridgeState {
    pending_approvals: Mutex<BTreeMap<String, PendingBridgeApproval>>,
    approval_expiry_task: Mutex<Option<JoinHandle<()>>>,
    /// The callback each app webview's SDK registered, keyed by webview label and bridge.
    subscriptions: SyncMutex<HashMap<(String, BridgeRegistryKind), u32>>,
    /// Where to send the answer to an approval whose request is still waiting for it, keyed by
    /// approval ID. These are requests from apps that haven't subscribed.
    /// Only changed while `pending_approvals` is locked, so an approval and its waiting request
    /// are always taken together.
    waiting_requests: SyncMutex<HashMap<String, WaitingRequest>>,
    /// Wakes the expiry loop when an approval is written, since it may expire sooner than the one
    /// the loop is sleeping until.
    approval_written: Notify,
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

/// The app already has [`MAX_PENDING_APPROVALS_PER_APP`] approvals waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooManyPendingApprovals;

/// Stores an approval for the user to decide on. With `waiting_request`, the answer goes there
/// instead of to the app's subscription, and the approval expires sooner (see
/// [`UNSUBSCRIBED_APPROVAL_TIMEOUT_MS`]).
pub(crate) async fn write_pending_approval(
    bridge: &BridgeState,
    app_id: String,
    registry_kind: BridgeRegistryKind,
    approval: &RustBridgeApprovalRequest,
    request: &RustBridgeRequest,
    approved_fingerprint: Option<u32>,
    waiting_request: Option<WaitingRequest>,
) -> Result<String, TooManyPendingApprovals> {
    let approval_id = Uuid::new_v4().to_string();
    let now = unix_timestamp_ms() as u64;
    let mut pending = bridge.pending_approvals.lock().await;

    let pending_for_app = pending
        .values()
        .filter(|approval| approval.app_id == app_id)
        .count();

    if pending_for_app >= MAX_PENDING_APPROVALS_PER_APP {
        return Err(TooManyPendingApprovals);
    }

    let timeout_ms = if let Some(waiting_request) = waiting_request {
        bridge
            .waiting_requests
            .lock()
            .expect("bridge waiting requests lock poisoned")
            .insert(approval_id.clone(), waiting_request);
        UNSUBSCRIBED_APPROVAL_TIMEOUT_MS
    } else {
        BRIDGE_APPROVAL_TIMEOUT_MS
    };

    pending.insert(
        approval_id.clone(),
        PendingBridgeApproval {
            approval_id: approval_id.clone(),
            app_id,
            registry_kind,
            approval: approval.clone(),
            request: request.clone(),
            created_at_ms: now,
            expires_at_ms: now + timeout_ms,
            approved_fingerprint,
        },
    );
    bridge.approval_written.notify_one();

    Ok(approval_id)
}

pub(crate) async fn list_pending_approvals(
    apps_state: &State<'_, AppsHostState>,
) -> Vec<PendingBridgeApproval> {
    let pending = apps_state.bridge.pending_approvals.lock().await;

    pending.values().cloned().collect()
}

/// Removes an approval, with the request waiting for its answer if its app hadn't subscribed.
/// Whoever gets it answers it, so the user's decision and the expiry can't both answer one.
pub(crate) async fn take_pending_approval(
    bridge: &BridgeState,
    approval_id: &str,
) -> Option<(PendingBridgeApproval, Option<WaitingRequest>)> {
    let mut pending = bridge.pending_approvals.lock().await;
    let approval = pending.remove(approval_id)?;
    let waiting_request = bridge
        .waiting_requests
        .lock()
        .expect("bridge waiting requests lock poisoned")
        .remove(approval_id);

    Some((approval, waiting_request))
}

pub(crate) async fn pending_approval_app_ids(apps_state: &State<'_, AppsHostState>) -> Vec<String> {
    use std::collections::BTreeSet;

    list_pending_approvals(apps_state)
        .await
        .into_iter()
        .map(|approval| approval.app_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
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
        let pending = list_pending_approvals(&apps_state).await;

        comms_debug!("approval_expiry:tick pending={}", pending.len());

        if pending.is_empty() {
            comms_debug!("approval_expiry:empty_stop");

            let mut guard = apps_state.bridge.approval_expiry_task.lock().await;

            let pending = apps_state.bridge.pending_approvals.lock().await;
            if pending.is_empty() {
                *guard = None;
                return;
            }

            comms_debug!("approval_expiry:empty_stop_aborted_new_pending");
            continue;
        }

        let now = unix_timestamp_ms() as u64;
        let mut next_expiry: Option<u64> = None;
        let mut expired = Vec::new();

        for approval in pending {
            comms_debug!(
                "approval_expiry:check id={} app={} now={} expires_at={} remaining_ms={}",
                approval.approval_id,
                approval.app_id,
                now,
                approval.expires_at_ms,
                approval.expires_at_ms.saturating_sub(now),
            );

            if approval.expires_at_ms <= now {
                expired.push(approval);
            } else {
                next_expiry = Some(match next_expiry {
                    Some(current) => current.min(approval.expires_at_ms),
                    None => approval.expires_at_ms,
                });
            }
        }

        comms_debug!("approval_expiry:expired count={}", expired.len());

        for approval in &expired {
            comms_debug!(
                "approval_expiry:remove id={} app={}",
                approval.approval_id,
                approval.app_id,
            );

            // The user may have decided on it meanwhile, in which case it's been answered.
            let Some((approval, waiting_request)) =
                take_pending_approval(&apps_state.bridge, &approval.approval_id).await
            else {
                continue;
            };

            if let Err(err) = emit_timeout_for_pending_approval(
                &app_handle,
                &apps_state,
                &approval,
                waiting_request,
            )
            .await
            {
                comms_debug!(
                    "approval_expiry:timeout_emit_failed id={} error={}",
                    approval.approval_id,
                    err,
                );
            }
        }

        if !expired.is_empty() {
            comms_debug!("approval_expiry:sync_after_expired");

            if let Err(err) = sync_bridge_approval_runtime(&app_handle, &apps_state).await {
                comms_debug!("approval_expiry:sync_failed error={}", err);
            }

            emit_bridge_approvals_changed(&app_handle, &apps_state).await;
        }

        let Some(next_expiry) = next_expiry else {
            comms_debug!("approval_expiry:no_next_continue");
            continue;
        };

        if next_expiry > now {
            let sleep_ms = next_expiry - now;
            comms_debug!("approval_expiry:sleep ms={}", sleep_ms);
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
                () = apps_state.bridge.approval_written.notified() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::RustBridgeApprovalBody;

    async fn request_approval(
        bridge: &BridgeState,
        app_id: &str,
    ) -> Result<String, TooManyPendingApprovals> {
        let request = RustBridgeRequest {
            bridge_version: None,
            id: Uuid::new_v4().to_string(),
            method: "wallet.getSecretKey".to_string(),
            params_json: None,
        };
        let approval = RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::GetSecretKey { fingerprint: 1 },
        };

        write_pending_approval(
            bridge,
            app_id.to_string(),
            BridgeRegistryKind::User,
            &approval,
            &request,
            Some(1),
            None,
        )
        .await
    }

    #[tokio::test]
    async fn caps_pending_approvals_per_app() {
        let bridge = BridgeState::default();

        let mut first_ids = Vec::new();
        for _ in 0..MAX_PENDING_APPROVALS_PER_APP {
            first_ids.push(request_approval(&bridge, "flooder").await.unwrap());
        }

        assert_eq!(
            request_approval(&bridge, "flooder").await,
            Err(TooManyPendingApprovals)
        );
        assert_eq!(
            bridge.pending_approvals.lock().await.len(),
            MAX_PENDING_APPROVALS_PER_APP
        );

        // Other apps have their own allowance.
        request_approval(&bridge, "other").await.unwrap();

        // Resolving one makes room for another.
        bridge.pending_approvals.lock().await.remove(&first_ids[0]);
        request_approval(&bridge, "flooder").await.unwrap();
    }

    #[tokio::test]
    async fn a_waiting_request_gets_the_answer_once_and_expires_sooner() {
        let bridge = BridgeState::default();
        let request = RustBridgeRequest {
            bridge_version: None,
            id: "sage-1".to_string(),
            method: "wallet.sendXch".to_string(),
            params_json: None,
        };
        let approval = RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::GetSecretKey { fingerprint: 1 },
        };
        let (sender, receiver) = oneshot::channel();

        let waiting_id = write_pending_approval(
            &bridge,
            "old-sdk".to_string(),
            BridgeRegistryKind::User,
            &approval,
            &request,
            Some(1),
            Some(sender),
        )
        .await
        .unwrap();
        let subscribed_id = request_approval(&bridge, "new-sdk").await.unwrap();

        let pending = bridge.pending_approvals.lock().await;
        let waiting = &pending[&waiting_id];
        assert_eq!(
            waiting.expires_at_ms - waiting.created_at_ms,
            UNSUBSCRIBED_APPROVAL_TIMEOUT_MS
        );
        let subscribed = &pending[&subscribed_id];
        assert_eq!(
            subscribed.expires_at_ms - subscribed.created_at_ms,
            BRIDGE_APPROVAL_TIMEOUT_MS
        );
        drop(pending);

        let (_, waiting_request) = take_pending_approval(&bridge, &subscribed_id)
            .await
            .unwrap();
        assert!(waiting_request.is_none());

        let (_, waiting_request) = take_pending_approval(&bridge, &waiting_id).await.unwrap();
        let sender = waiting_request.unwrap();
        assert!(take_pending_approval(&bridge, &waiting_id).await.is_none());
        assert!(bridge.waiting_requests.lock().unwrap().is_empty());

        sender
            .send(RustBridgeResponse::error("sage-1", "user_denied", "no"))
            .unwrap();
        let RustBridgeResponse::Error(response) = receiver.await.unwrap() else {
            panic!("the waiting request got the wrong answer");
        };
        assert_eq!(response.error.code, "user_denied");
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
}
