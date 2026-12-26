use std::collections::HashMap;
use std::sync::Mutex as SyncMutex;
use std::time::Duration;

use sage_auth::{
    APPROVAL_TIMEOUT_MS, ApprovalQueue, ApprovalRequest, CallerId, Pendable, Pending,
    TooManyPending,
};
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
    pending_approvals: Mutex<ApprovalQueue<PendingAppApproval>>,
    approval_expiry_task: Mutex<Option<JoinHandle<()>>>,
    /// The callback each app webview's SDK registered, keyed by webview label and bridge.
    subscriptions: SyncMutex<HashMap<(String, BridgeRegistryKind), u32>>,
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

/// Stores an approval for the user to decide on. `needed` is what the gate asked for, if it's for
/// the wallet. If the request itself waits for the answer, the approval expires sooner (see
/// [`UNSUBSCRIBED_APPROVAL_TIMEOUT_MS`]).
pub(crate) async fn write_pending_approval(
    bridge: &BridgeState,
    needed: Option<ApprovalRequest>,
    data: PendingAppApproval,
) -> Result<String, TooManyPending> {
    let subject = match needed {
        Some(needed) => Pendable::Operation(needed),
        None => Pendable::Other(CallerId::App(data.app_id.clone())),
    };
    let timeout_ms = if data.waiting_request.is_some() {
        UNSUBSCRIBED_APPROVAL_TIMEOUT_MS
    } else {
        APPROVAL_TIMEOUT_MS
    };

    let approval_id = bridge.pending_approvals.lock().await.insert(
        subject,
        data,
        unix_timestamp_ms() as u64,
        timeout_ms,
    )?;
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
/// both answer one.
pub(crate) async fn take_pending_approval(
    bridge: &BridgeState,
    approval_id: &str,
) -> Option<Pending<PendingAppApproval>> {
    bridge.pending_approvals.lock().await.take(approval_id)
}

async fn take_all_pending_approvals(bridge: &BridgeState) -> Vec<Pending<PendingAppApproval>> {
    let queue = std::mem::take(&mut *bridge.pending_approvals.lock().await);
    queue.into_pending()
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
    let cancelled = take_all_pending_approvals(&apps_state.bridge).await;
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

    if let Err(err) = sync_bridge_approval_runtime(app_handle, apps_state).await {
        comms_debug!("approval_cancel:sync_failed error={err}");
    }
    emit_bridge_approvals_changed(app_handle, apps_state).await;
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
            if let Err(err) = sync_bridge_approval_runtime(&app_handle, &apps_state).await {
                comms_debug!("approval_expiry:sync_failed error={}", err);
            }

            emit_bridge_approvals_changed(&app_handle, &apps_state).await;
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

    fn approval(app_id: &str, waiting_request: Option<WaitingRequest>) -> PendingAppApproval {
        PendingAppApproval {
            app_id: app_id.to_string(),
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
    async fn ask_wallet(bridge: &BridgeState, app_id: &str) -> Result<String, TooManyPending> {
        let needed = ApprovalRequest {
            caller: CallerId::App(app_id.to_string()),
            operation: "get_secret_key",
            request: json!({ "fingerprint": 1 }),
            fingerprint: Some(1),
            network: "testnet11".to_string(),
        };
        write_pending_approval(bridge, Some(needed), approval(app_id, None)).await
    }

    async fn ask_other(bridge: &BridgeState, app_id: &str) -> Result<String, TooManyPending> {
        write_pending_approval(bridge, None, approval(app_id, None)).await
    }

    #[tokio::test]
    async fn app_only_approvals_count_towards_the_limit() {
        assert_eq!(MAX_PENDING_PER_CALLER, 3);
        let bridge = BridgeState::default();

        let first = ask_wallet(&bridge, "flooder").await.unwrap();
        ask_wallet(&bridge, "flooder").await.unwrap();
        ask_other(&bridge, "flooder").await.unwrap();
        assert_eq!(ask_wallet(&bridge, "flooder").await, Err(TooManyPending));
        assert_eq!(ask_other(&bridge, "flooder").await, Err(TooManyPending));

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
        let waiting = approval("old-sdk", Some(sender));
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
    async fn changing_network_takes_every_approval_and_answers_with_wallet_changed() {
        let bridge = BridgeState::default();
        ask_wallet(&bridge, "wallet").await.unwrap();
        let (sender, receiver) = oneshot::channel();
        let waiting = approval("old-sdk", Some(sender));
        write_pending_approval(&bridge, None, waiting)
            .await
            .unwrap();

        let taken = take_all_pending_approvals(&bridge).await;
        let apps: Vec<_> = taken.iter().map(|p| p.data.app_id.as_str()).collect();
        assert_eq!(apps, ["wallet", "old-sdk"]);
        assert!(take_all_pending_approvals(&bridge).await.is_empty());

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
}
