use serde::Serialize;
use specta::Type;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{
    AppsHostState, BridgeRegistryKind, RustBridgeResponse, SharedSageApp, SystemBridgeCapability,
    UserBridgeCapability, bridge_subscription, comms_debug, ensure_app_is_enabled_for_scope,
    get_sage_webview, get_webview_in_sage_window, list_runtimes, resolve_running_app,
};

const SAGE_RUNTIME_EVENT_NAME: &str = "apps:runtime-event";

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeEvent<T> {
    #[serde(rename = "type")]
    pub event_type: &'static str,

    pub payload: T,
}

/// What Sage sends to an app webview, through the callback its SDK subscribed with.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "payload", rename_all = "camelCase")]
enum BridgeMessage<'a, T> {
    /// The answer to a request that was pending, such as one waiting for the user's approval.
    Response(&'a RustBridgeResponse),
    Event(RuntimeEvent<T>),
}

impl<'a> BridgeMessage<'a, ()> {
    fn response(response: &'a RustBridgeResponse) -> Self {
        Self::Response(response)
    }
}

/// The script that hands a message to the callback an app webview subscribed with.
fn bridge_message_script<T>(callback: u32, message: &BridgeMessage<'_, T>) -> Result<String, String>
where
    T: Serialize,
{
    // JSON is a JavaScript expression, so the message can't break out of the call.
    let message = serde_json::to_string(message)
        .map_err(|err| format!("failed to serialize bridge message: {err}"))?;

    Ok(format!(
        "window.__TAURI_INTERNALS__.runCallback({callback}, {message});"
    ))
}

pub(crate) trait UserRuntimeEvent: Serialize + Type + Clone {
    const TYPE: &'static str;
    const REQUIRED_CAPABILITY: UserBridgeCapability;
}

pub(crate) trait SystemRuntimeEvent: Serialize + Type + Clone {
    const TYPE: &'static str;
    const REQUIRED_CAPABILITY: SystemBridgeCapability;
}

fn runtime_event<T>(event_type: &'static str, payload: T) -> RuntimeEvent<T> {
    RuntimeEvent {
        event_type,
        payload,
    }
}

pub(crate) async fn emit_user_runtime_event_to_listeners<T>(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    event: T,
) where
    T: UserRuntimeEvent,
{
    emit_user_runtime_event_to_listeners_inner(app_handle, apps_state, None, event).await;
}

pub(crate) async fn emit_user_runtime_event_to_wallet_listeners<T>(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    fingerprint: u32,
    event: T,
) where
    T: UserRuntimeEvent,
{
    emit_user_runtime_event_to_listeners_inner(app_handle, apps_state, Some(fingerprint), event)
        .await;
}

async fn emit_user_runtime_event_to_listeners_inner<T>(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    wallet_fingerprint: Option<u32>,
    event: T,
) where
    T: UserRuntimeEvent,
{
    let Ok(runtimes) = list_runtimes(apps_state).await else {
        return;
    };

    for runtime in runtimes {
        let Some((app_id, can_receive)) = runtime.with_runtime(|record| {
            if record.internal() {
                return None;
            }

            let app = record.app();

            if !app.is_user_app() {
                return None;
            }

            let can_receive = app.is_capability_granted(T::REQUIRED_CAPABILITY.into())
                && wallet_fingerprint.is_none_or(|fingerprint| app.is_wallet_in_scope(fingerprint));

            Some((app.id(), can_receive))
        }) else {
            continue;
        };

        if can_receive {
            let _ = emit_user_runtime_event_to_app_id(app_handle, &app_id, event.clone()).await;
        }
    }

    let _ = emit_user_runtime_event_to_sage_webview(app_handle, event);
}

pub(crate) async fn emit_system_runtime_event_to_listeners<T>(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    event: T,
) where
    T: SystemRuntimeEvent,
{
    let Ok(runtimes) = list_runtimes(apps_state).await else {
        return;
    };
    comms_debug!(
        "system:event:listeners type={} required_capability={}",
        T::TYPE,
        T::REQUIRED_CAPABILITY.key(),
    );

    for runtime in runtimes {
        let Some((app_id, can_receive)) = runtime.with_runtime(|record| {
            if record.internal() {
                comms_debug!(
                    "system:event:skip type={} runtime={} reason=internal",
                    T::TYPE,
                    record.app_id(),
                );
                return None;
            }

            let app = record.app();

            if !app.is_system_app() {
                comms_debug!(
                    "system:event:skip type={} app={} reason=not_system",
                    T::TYPE,
                    app.id(),
                );
                return None;
            }

            let can_receive = app.is_capability_granted(T::REQUIRED_CAPABILITY.into());

            comms_debug!(
                "system:event:candidate type={} app={} required_capability={} can_receive={}",
                T::TYPE,
                app.id(),
                T::REQUIRED_CAPABILITY.key(),
                can_receive,
            );

            Some((app.id(), can_receive))
        }) else {
            continue;
        };

        if can_receive {
            comms_debug!("system:event:emit type={} app={}", T::TYPE, app_id,);

            let result =
                emit_system_runtime_event_to_app_id(app_handle, &app_id, event.clone()).await;

            if let Err(err) = result {
                comms_debug!(
                    "system:event:emit_failed type={} app={} error={}",
                    T::TYPE,
                    app_id,
                    err,
                );
            }
        }
    }

    let _ = emit_system_runtime_event_to_sage_webview(app_handle, event);
}

pub(crate) async fn emit_user_runtime_event_to_app_id<T>(
    app_handle: &AppHandle,
    app_id: &str,
    event: T,
) -> Result<(), String>
where
    T: UserRuntimeEvent,
{
    emit_runtime_event_to_app_id(app_handle, app_id, BridgeRegistryKind::User, T::TYPE, event).await
}

pub(crate) async fn emit_system_runtime_event_to_app_id<T>(
    app_handle: &AppHandle,
    app_id: &str,
    event: T,
) -> Result<(), String>
where
    T: SystemRuntimeEvent,
{
    emit_runtime_event_to_app_id(
        app_handle,
        app_id,
        BridgeRegistryKind::System,
        T::TYPE,
        event,
    )
    .await
}

pub(crate) fn emit_system_runtime_event_to_app<T>(
    app_handle: &AppHandle,
    app: &SharedSageApp,
    event: T,
) -> Result<(), String>
where
    T: SystemRuntimeEvent,
{
    if !app.is_system_app() {
        return Err(format!("app {} is not a system app", app.id()));
    }

    if !app.is_capability_granted(T::REQUIRED_CAPABILITY.into()) {
        return Err(format!(
            "app {} is missing required capability {}",
            app.id(),
            T::REQUIRED_CAPABILITY.key(),
        ));
    }

    deliver_bridge_message(
        app_handle,
        &app.webview_label(),
        BridgeRegistryKind::System,
        &BridgeMessage::Event(runtime_event(T::TYPE, event)),
    )
}

pub(crate) fn emit_user_runtime_event_to_sage_webview<T>(
    app_handle: &AppHandle,
    event: T,
) -> Result<(), String>
where
    T: UserRuntimeEvent,
{
    get_sage_webview(app_handle)?
        .emit(SAGE_RUNTIME_EVENT_NAME, runtime_event(T::TYPE, event))
        .map_err(|err| format!("failed to emit runtime event to Sage webview: {err}"))
}

pub(crate) fn emit_system_runtime_event_to_sage_webview<T>(
    app_handle: &AppHandle,
    event: T,
) -> Result<(), String>
where
    T: SystemRuntimeEvent,
{
    get_sage_webview(app_handle)?
        .emit(SAGE_RUNTIME_EVENT_NAME, runtime_event(T::TYPE, event))
        .map_err(|err| format!("failed to emit runtime event to Sage webview: {err}"))
}

pub(crate) fn emit_bridge_response_to_app(
    app_handle: &AppHandle,
    app: &SharedSageApp,
    registry_kind: BridgeRegistryKind,
    response: &RustBridgeResponse,
) -> Result<(), String> {
    deliver_bridge_message(
        app_handle,
        &app.webview_label(),
        registry_kind,
        &BridgeMessage::response(response),
    )
}

/// Sends a message to one app webview by calling the callback its SDK subscribed with.
///
/// This doesn't use Tauri events, because `emit_to` still reaches listeners that any webview
/// registers for every target, so an app could read what's sent to other apps. Tauri channels
/// aren't used either, because they hand larger messages over through a queue any webview can
/// read from.
fn deliver_bridge_message<T>(
    app_handle: &AppHandle,
    webview_label: &str,
    registry_kind: BridgeRegistryKind,
    message: &BridgeMessage<'_, T>,
) -> Result<(), String>
where
    T: Serialize,
{
    let apps_state = app_handle.state::<AppsHostState>();
    let callback = bridge_subscription(&apps_state.bridge, webview_label, registry_kind)
        .ok_or_else(|| format!("'{webview_label}' hasn't subscribed to the bridge"))?;

    let script = bridge_message_script(callback, message)?;

    get_webview_in_sage_window(app_handle, webview_label)?
        .eval(script)
        .map_err(|err| format!("failed to send bridge message: {err}"))
}

async fn emit_runtime_event_to_app_id<T>(
    app_handle: &AppHandle,
    app_id: &str,
    registry_kind: BridgeRegistryKind,
    event_type: &'static str,
    event: T,
) -> Result<(), String>
where
    T: Serialize + Type + Clone,
{
    let apps_state = app_handle.state::<AppsHostState>();

    let runtime = resolve_running_app(&apps_state, app_id)
        .await
        .map_err(|err| format!("failed to resolve runtime for app {app_id}: {err}"))?;

    let app = runtime.into_app();
    ensure_app_is_enabled_for_scope(&app_handle.state(), &app).await?;

    let webview_label = app.webview_label();
    comms_debug!(
        "runtime:event:emit_to_app app_id={} webview_label={} registry={:?} type={}",
        app_id,
        webview_label,
        registry_kind,
        event_type,
    );

    deliver_bridge_message(
        app_handle,
        &webview_label,
        registry_kind,
        &BridgeMessage::Event(runtime_event(event_type, event)),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    use crate::{RustBridgeErrorPayload, RustBridgeErrorResponse, RustBridgeSuccessResponse};

    /// The SDK's `handleMessage` in `packages/sage-app-sdk/src/bridge/core.ts` reads these shapes,
    /// and its tests use the same messages.
    fn script_message(script: &str) -> serde_json::Value {
        let message = script
            .strip_prefix("window.__TAURI_INTERNALS__.runCallback(7, ")
            .and_then(|rest| rest.strip_suffix(");"))
            .expect("unexpected script");

        serde_json::from_str(message).unwrap()
    }

    #[test]
    fn success_response_message() {
        let response = RustBridgeResponse::Success(RustBridgeSuccessResponse {
            bridge_version: "v1".to_string(),
            id: "sage-1".to_string(),
            ok: true,
            result_json: r#"{"a":1}"#.to_string(),
        });

        let script = bridge_message_script(7, &BridgeMessage::response(&response)).unwrap();

        assert_eq!(
            script_message(&script),
            json!({
                "kind": "response",
                "payload": {
                    "bridgeVersion": "v1",
                    "id": "sage-1",
                    "ok": true,
                    "resultJson": r#"{"a":1}"#,
                },
            })
        );
    }

    #[test]
    fn error_response_message() {
        let response = RustBridgeResponse::Error(RustBridgeErrorResponse {
            bridge_version: "v1".to_string(),
            id: "sage-2".to_string(),
            ok: false,
            error: RustBridgeErrorPayload {
                code: "too_many_pending_approvals".to_string(),
                message: "busy".to_string(),
            },
        });

        let script = bridge_message_script(7, &BridgeMessage::response(&response)).unwrap();

        assert_eq!(
            script_message(&script),
            json!({
                "kind": "response",
                "payload": {
                    "bridgeVersion": "v1",
                    "id": "sage-2",
                    "ok": false,
                    "error": { "code": "too_many_pending_approvals", "message": "busy" },
                },
            })
        );
    }

    #[test]
    fn event_message() {
        let message = BridgeMessage::Event(runtime_event("wallet.changed", json!({ "x": 1 })));

        let script = bridge_message_script(7, &message).unwrap();

        assert_eq!(
            script_message(&script),
            json!({
                "kind": "event",
                "payload": { "type": "wallet.changed", "payload": { "x": 1 } },
            })
        );
    }

    #[test]
    fn message_text_cannot_escape_the_call() {
        let response = RustBridgeResponse::Success(RustBridgeSuccessResponse {
            bridge_version: "v1".to_string(),
            id: "\"); alert(1); (\"".to_string(),
            ok: true,
            result_json: "</script>\u{2028}".to_string(),
        });

        let script = bridge_message_script(7, &BridgeMessage::response(&response)).unwrap();

        assert_eq!(
            script_message(&script)["payload"]["id"],
            "\"); alert(1); (\""
        );
    }
}
