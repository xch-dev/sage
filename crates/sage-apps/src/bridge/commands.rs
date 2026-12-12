use tauri::{
    AppHandle, State, Webview,
    ipc::{InvokeResponseBody, IpcResponse},
};

use crate::{
    AppState, BridgeRegistryKind, RustBridgeInvokeResult, RustBridgeRequest, process, subscribe,
};

/// Tauri 2.10.2 queues large JSON command results under a process-wide sequential ID when
/// their first byte is `{` or `[`. A leading JSON whitespace byte keeps bridge results on
/// Tauri's direct, webview-bound callback path on every platform.
#[derive(Debug, specta::Type)]
#[specta(transparent)]
pub struct BridgeInvokeReply(RustBridgeInvokeResult);

impl IpcResponse for BridgeInvokeReply {
    fn body(self) -> tauri::Result<InvokeResponseBody> {
        Ok(InvokeResponseBody::Json(format!(
            " {}",
            serde_json::to_string(&self.0)?
        )))
    }
}

#[tauri::command]
#[specta::specta]
pub async fn apps_invoke_bridge(
    app: AppHandle,
    webview: Webview,
    app_state: State<'_, AppState>,
    request: RustBridgeRequest,
) -> Result<BridgeInvokeReply, String> {
    process(app, webview, app_state, BridgeRegistryKind::User, request)
        .await
        .map(BridgeInvokeReply)
}

#[tauri::command]
#[specta::specta]
pub async fn apps_invoke_system_bridge(
    app: AppHandle,
    webview: Webview,
    app_state: State<'_, AppState>,
    request: RustBridgeRequest,
) -> Result<BridgeInvokeReply, String> {
    process(app, webview, app_state, BridgeRegistryKind::System, request)
        .await
        .map(BridgeInvokeReply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RustBridgeSuccessResponse;

    #[test]
    fn bridge_replies_use_direct_webview_callbacks() {
        let large_result = serde_json::json!({ "offer": "x".repeat(16_384) });
        let result = RustBridgeInvokeResult::Success(RustBridgeSuccessResponse::new(
            "request",
            &large_result,
        ));
        let InvokeResponseBody::Json(json) = BridgeInvokeReply(result).body().unwrap() else {
            panic!("expected a JSON response");
        };

        assert!(json.starts_with(' '));
        assert!(!json.starts_with('{') && !json.starts_with('['));
        let decoded: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded["kind"], "success");
        assert_eq!(decoded["resultJson"], large_result.to_string());

        let small_result = RustBridgeInvokeResult::Pending;
        let InvokeResponseBody::Json(json) = BridgeInvokeReply(small_result).body().unwrap() else {
            panic!("expected a JSON response");
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap()["kind"],
            "pending"
        );
    }
}

/// Registers the callback, made with `transformCallback`, that this app webview receives answers
/// to pending requests and runtime events through.
#[tauri::command]
#[specta::specta]
pub async fn apps_subscribe_bridge(
    app: AppHandle,
    webview: Webview,
    callback: u32,
) -> Result<(), String> {
    subscribe(&app, &webview, BridgeRegistryKind::User, callback).await
}

/// Registers the callback that this system app webview receives answers to pending system bridge
/// requests and system runtime events through.
#[tauri::command]
#[specta::specta]
pub async fn apps_subscribe_system_bridge(
    app: AppHandle,
    webview: Webview,
    callback: u32,
) -> Result<(), String> {
    subscribe(&app, &webview, BridgeRegistryKind::System, callback).await
}
