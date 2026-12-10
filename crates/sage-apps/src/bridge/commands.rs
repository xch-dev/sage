use tauri::{AppHandle, State, Webview};

use crate::{
    AppState, BridgeRegistryKind, RustBridgeInvokeResult, RustBridgeRequest, process, subscribe,
};

#[tauri::command]
#[specta::specta]
pub async fn apps_invoke_bridge(
    app: AppHandle,
    webview: Webview,
    app_state: State<'_, AppState>,
    request: RustBridgeRequest,
) -> Result<RustBridgeInvokeResult, String> {
    process(app, webview, app_state, BridgeRegistryKind::User, request).await
}

#[tauri::command]
#[specta::specta]
pub async fn apps_invoke_system_bridge(
    app: AppHandle,
    webview: Webview,
    app_state: State<'_, AppState>,
    request: RustBridgeRequest,
) -> Result<RustBridgeInvokeResult, String> {
    process(app, webview, app_state, BridgeRegistryKind::System, request).await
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
