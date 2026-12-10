use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex as SyncMutex;
use std::time::Duration;

use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Manager, State};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    AppsHostState, BridgeRegistryKind, PendingBridgeApproval, RustBridgeApprovalRequest,
    RustBridgeRequest, comms_debug, emit_bridge_approvals_changed,
    emit_timeout_for_pending_approval, sync_bridge_approval_runtime, unix_timestamp_ms,
};

const BRIDGE_APPROVAL_TIMEOUT_MS: u64 = 3 * 60 * 1_000;

/// How many approvals one app can have waiting at once. More are refused without a prompt, so
/// an app can't flood the user with prompts in the hope that one is approved by mistake.
pub(crate) const MAX_PENDING_APPROVALS_PER_APP: usize = 3;

#[derive(Debug, Default)]
pub struct BridgeState {
    pending_approvals: Mutex<BTreeMap<String, PendingBridgeApproval>>,
    approval_expiry_task: Mutex<Option<JoinHandle<()>>>,
    /// The callback each app webview's SDK registered for each bridge, keyed by webview label.
    subscriptions: SyncMutex<HashMap<(String, BridgeRegistryKind), u32>>,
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

pub(crate) async fn write_pending_approval(
    bridge: &BridgeState,
    app_id: String,
    registry_kind: BridgeRegistryKind,
    approval: &RustBridgeApprovalRequest,
    request: &RustBridgeRequest,
    approved_fingerprint: Option<u32>,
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

    pending.insert(
        approval_id.clone(),
        PendingBridgeApproval {
            approval_id: approval_id.clone(),
            app_id,
            registry_kind,
            approval: approval.clone(),
            request: request.clone(),
            created_at_ms: now,
            expires_at_ms: now + BRIDGE_APPROVAL_TIMEOUT_MS,
            approved_fingerprint,
        },
    );

    Ok(approval_id)
}

pub(crate) async fn list_pending_approvals(
    apps_state: &State<'_, AppsHostState>,
) -> Vec<PendingBridgeApproval> {
    let pending = apps_state.bridge.pending_approvals.lock().await;

    pending.values().cloned().collect()
}

pub(crate) async fn remove_pending_approval(
    apps_state: &State<'_, AppsHostState>,
    approval_id: &str,
) {
    let mut pending = apps_state.bridge.pending_approvals.lock().await;
    pending.remove(approval_id);
}

pub(crate) async fn take_pending_approval(
    apps_state: &State<'_, AppsHostState>,
    approval_id: &str,
) -> Option<PendingBridgeApproval> {
    let mut pending = apps_state.bridge.pending_approvals.lock().await;
    pending.remove(approval_id)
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

            remove_pending_approval(&apps_state, &approval.approval_id).await;

            if let Err(err) =
                emit_timeout_for_pending_approval(&app_handle, &apps_state, approval).await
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
            tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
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
