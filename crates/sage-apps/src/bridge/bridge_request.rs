use tauri::{AppHandle, Manager, State, Webview};

use crate::{
    AppState, AppsHostState, BridgeApprovalsChangedEvent, BridgeCapability, BridgeContext,
    BridgeMethod, BridgeMethodCapability, BridgeOrigin, BridgeRegistry, BridgeRegistryKind,
    BridgeState, BridgeTools, MAX_PENDING_APPROVALS_PER_APP, PendingBridgeApproval,
    ResolveBridgeApprovalArgs, RustBridgeApprovalRequest, RustBridgeInvokeResult,
    RustBridgeRequest, RustBridgeResponse, SharedSageApp, SystemBridgeCapability,
    UserBridgeCapability, assert_bridge_origin, bridge_subscription, comms_debug,
    emit_bridge_response_to_app, emit_system_runtime_event_to_listeners,
    ensure_app_is_enabled_for_scope, ensure_approval_expiry_loop, get_system_capability_definition,
    get_user_capability_definition, list_pending_approvals, resolve_app,
    start_bridge_approval_runtime, subscribe_bridge, sync_bridge_approval_runtime,
    take_pending_approval, unix_timestamp_ms, write_pending_approval,
};

pub(crate) async fn process(
    app_handle: AppHandle,
    webview: Webview,
    app_state: State<'_, AppState>,
    registry_kind: BridgeRegistryKind,
    request: RustBridgeRequest,
) -> Result<RustBridgeInvokeResult, String> {
    if let Err(result) = assert_bridge_version(&request) {
        return Ok(result);
    }

    let origin = match assert_origin(&app_handle, webview.label(), registry_kind).await {
        Ok(origin) => origin,
        Err(err) => {
            return Ok(RustBridgeInvokeResult::error(
                &request.id,
                "permission_denied",
                format!("Bridge origin denied: {err}"),
            ));
        }
    };

    process_shared(&app_handle, &app_state, &origin, registry_kind, &request).await
}

/// Registers the callback that an app webview's SDK receives pending responses and runtime events
/// through. Only the webview itself can subscribe, and only while it shows its app.
pub(crate) async fn subscribe(
    app_handle: &AppHandle,
    webview: &Webview,
    registry_kind: BridgeRegistryKind,
    callback: u32,
) -> Result<(), String> {
    assert_origin(app_handle, webview.label(), registry_kind).await?;

    subscribe_bridge(
        &app_handle.state::<AppsHostState>().bridge,
        webview.label().to_string(),
        registry_kind,
        callback,
    );

    Ok(())
}

pub(crate) async fn process_after_approval(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    apps_state: &State<'_, AppsHostState>,
    args: ResolveBridgeApprovalArgs,
) -> Result<(), String> {
    let pending = take_pending_approval(apps_state, &args.approval_id)
        .await
        .ok_or_else(|| format!("No pending approval with id {}", args.approval_id))?;

    sync_bridge_approval_runtime(app_handle, apps_state).await?;

    let approvals_changed_event =
        BridgeApprovalsChangedEvent::new_from_list(list_pending_approvals(apps_state).await);

    emit_system_runtime_event_to_listeners(app_handle, apps_state, approvals_changed_event).await;

    let app = resolve_app(app_handle, &pending.app_id)
        .await
        .map_err(|err| format!("Failed to resolve app: {err}"))?;

    let origin =
        assert_bridge_origin(app_handle, &app.with_app(SharedSageApp::webview_label)).await?;

    let invoke_result = if !args.approved {
        RustBridgeInvokeResult::error(
            &pending.request.id,
            "user_denied",
            args.reason
                .unwrap_or_else(|| "User denied the request".to_string()),
        )
    } else if unix_timestamp_ms() as u64 > pending.expires_at_ms {
        RustBridgeInvokeResult::error(
            &pending.request.id,
            "approval_timeout",
            "Approval expired before it was resolved".to_string(),
        )
    } else {
        execute_approved_bridge_request(
            app_handle,
            app_state,
            &origin,
            &pending,
            args.approval_response.as_ref(),
        )
        .await
        .into()
    };

    // The request has run by now, so failing here would tell the user it didn't. An app that
    // never subscribed, or was closed meanwhile, just doesn't hear the answer.
    if let Err(err) = emit_bridge_response_to_app(
        app_handle,
        &origin.app,
        pending.registry_kind,
        &invoke_result.try_into()?,
    ) {
        comms_debug!(
            "approval:response_undelivered app={} error={}",
            pending.app_id,
            err,
        );
    }

    Ok(())
}

async fn process_shared(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    origin: &BridgeOrigin,
    registry_kind: BridgeRegistryKind,
    request: &RustBridgeRequest,
) -> Result<RustBridgeInvokeResult, String> {
    let registry = BridgeRegistry::new(registry_kind);

    let app = &origin.app;
    if let Err(err) = ensure_app_is_enabled_for_scope(app_state, app).await {
        return Ok(RustBridgeInvokeResult::error(
            &request.id,
            "app_not_enabled_for_scope",
            err,
        ));
    }

    let method = match assert_method(&registry, request) {
        Ok(method) => method,
        Err(response) => return Ok(response.into()),
    };

    match method.capability() {
        BridgeMethodCapability::Ungated => {}

        BridgeMethodCapability::Required(capability) => {
            if let Err(response) = verify_capability(&origin.app, request, capability) {
                return Ok(response.into());
            }
        }
    }

    if method.requires_signing() && app_state.read().await.is_watch_only() {
        return Ok(RustBridgeInvokeResult::error(
            &request.id,
            "watch_only",
            "Watch-only wallets can't create or sign transactions",
        ));
    }

    match method
        .prepare_approval(
            BridgeContext { app },
            BridgeTools {
                app_handle,
                app_state,
                host_state: &app_handle.state::<AppsHostState>(),
            },
            request,
        )
        .await
    {
        Ok(Some(approval)) => {
            if let Err(response) = require_subscription(
                &app_handle.state::<AppsHostState>().bridge,
                &app.webview_label(),
                registry_kind,
                request,
            ) {
                return Ok(response);
            }

            request_approval(
                app_handle,
                app_state,
                app.id(),
                registry_kind,
                approval,
                request,
            )
            .await
        }
        Ok(None) => {
            let response =
                execute_bridge_request(app_handle, app_state, origin, registry, request).await;

            Ok(response.into())
        }
        Err(err) => Ok(RustBridgeInvokeResult::error(
            &request.id,
            err.code,
            err.message,
        )),
    }
}

async fn execute_bridge_request(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    origin: &BridgeOrigin,
    registry: BridgeRegistry,
    request: &RustBridgeRequest,
) -> RustBridgeResponse {
    let method = match assert_method(&registry, request) {
        Ok(method) => method,
        Err(response) => return response,
    };

    let result = method
        .handle(
            BridgeContext { app: &origin.app },
            BridgeTools {
                app_handle,
                app_state,
                host_state: &app_handle.state::<AppsHostState>(),
            },
            request,
        )
        .await;

    bridge_handle_result_to_response(&request.id, method.name(), result)
}

async fn execute_approved_bridge_request(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    origin: &BridgeOrigin,
    pending: &PendingBridgeApproval,
    response: Option<&crate::RustBridgeApprovalResponse>,
) -> RustBridgeResponse {
    if let Err(err) = ensure_app_is_enabled_for_scope(app_state, &origin.app).await {
        return RustBridgeResponse::error(&pending.request.id, "app_not_enabled_for_scope", err);
    }

    let registry = BridgeRegistry::new(pending.registry_kind);
    let method = match assert_method(&registry, &pending.request) {
        Ok(method) => method,
        Err(response) => return response,
    };

    if let BridgeMethodCapability::Required(capability) = method.capability()
        && let Err(response) = verify_capability(&origin.app, &pending.request, capability)
    {
        return response;
    }

    if wallet_binding_violated(app_state, pending, method).await {
        return RustBridgeResponse::error(
            &pending.request.id,
            "wallet_changed",
            "Active wallet changed since the approval was requested",
        );
    }

    let result = method
        .handle_approved(
            &pending.approval,
            BridgeContext { app: &origin.app },
            BridgeTools {
                app_handle,
                app_state,
                host_state: &app_handle.state::<AppsHostState>(),
            },
            &pending.request,
            response,
        )
        .await;

    bridge_handle_result_to_response(&pending.request.id, method.name(), result)
}

fn bridge_handle_result_to_response(
    request_id: &str,
    method_name: &str,
    result: crate::BridgeHandleResult,
) -> RustBridgeResponse {
    match result {
        Ok(value) => match erased_serde::serialize(&*value, serde_json::value::Serializer) {
            Ok(value) => RustBridgeResponse::success(request_id, &value),
            Err(err) => RustBridgeResponse::error(
                request_id,
                "internal_error",
                format!("failed to encode {method_name} result: {err}"),
            ),
        },
        Err(err) => RustBridgeResponse::error(request_id, err.code, err.message),
    }
}

async fn active_wallet_fingerprint(app_state: &State<'_, AppState>) -> Option<u32> {
    app_state
        .read()
        .await
        .wallet()
        .map(|wallet| wallet.fingerprint)
        .ok()
}

async fn wallet_binding_violated(
    app_state: &State<'_, AppState>,
    pending: &PendingBridgeApproval,
    method: &dyn BridgeMethod,
) -> bool {
    if !method.binds_approval_to_wallet() {
        return false;
    }

    let Some(approved_fingerprint) = pending.approved_fingerprint else {
        return true;
    };

    active_wallet_fingerprint(app_state).await != Some(approved_fingerprint)
}

/// The answer to a request that needs approval arrives after the user decides, through the app's
/// subscription. Without one, the user could approve a request whose outcome the app never hears.
fn require_subscription(
    bridge: &BridgeState,
    webview_label: &str,
    registry_kind: BridgeRegistryKind,
    request: &RustBridgeRequest,
) -> Result<(), RustBridgeInvokeResult> {
    if bridge_subscription(bridge, webview_label, registry_kind).is_some() {
        return Ok(());
    }

    Err(RustBridgeInvokeResult::error(
        &request.id,
        "bridge_not_subscribed",
        "This request needs approval, but the app hasn't subscribed to receive the answer. \
         Rebuild it with the current Sage app SDK.",
    ))
}

async fn request_approval(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    app_id: String,
    registry_kind: BridgeRegistryKind,
    approval: RustBridgeApprovalRequest,
    request: &RustBridgeRequest,
) -> Result<RustBridgeInvokeResult, String> {
    let apps_state = app_handle.state::<AppsHostState>();
    let approved_fingerprint = active_wallet_fingerprint(app_state).await;

    if write_pending_approval(
        &apps_state.bridge,
        app_id.clone(),
        registry_kind,
        &approval,
        request,
        approved_fingerprint,
    )
    .await
    .is_err()
    {
        return Ok(RustBridgeInvokeResult::error(
            &request.id,
            "too_many_pending_approvals",
            format!(
                "This app already has {MAX_PENDING_APPROVALS_PER_APP} requests waiting for approval"
            ),
        ));
    }

    ensure_approval_expiry_loop(app_handle, &apps_state).await;

    let approvals_changed_event =
        BridgeApprovalsChangedEvent::new_from_list(list_pending_approvals(&apps_state).await);
    emit_system_runtime_event_to_listeners(app_handle, &apps_state, approvals_changed_event).await;

    start_bridge_approval_runtime(app_handle, &apps_state, Vec::from([app_id])).await?;

    Ok(RustBridgeInvokeResult::Pending {})
}

fn verify_capability(
    app: &SharedSageApp,
    request: &RustBridgeRequest,
    capability: BridgeCapability,
) -> Result<(), RustBridgeResponse> {
    match capability {
        BridgeCapability::User(capability) => {
            let definition = get_user_capability_definition(capability);

            verify_user_capability(
                app,
                request,
                capability,
                definition.flags().shared_with_app(),
            )
        }

        BridgeCapability::System(capability) => {
            let definition = get_system_capability_definition(capability);

            verify_system_capability(
                app,
                request,
                capability,
                definition.flags().shared_with_app(),
            )
        }
    }
}

fn verify_user_capability(
    app: &SharedSageApp,
    request: &RustBridgeRequest,
    capability: UserBridgeCapability,
    shared_with_app: bool,
) -> Result<(), RustBridgeResponse> {
    if !shared_with_app {
        return Err(RustBridgeResponse::error(
            &request.id,
            "permission_denied",
            format!("Capability {} is not shared with apps", capability.key()),
        ));
    }

    let effective_capabilities = app.with(|app| {
        app.common()
            .requested_permissions()
            .capabilities()
            .resolve_effective_grants(app.common().granted_permissions().capabilities().copied())
    });

    if !effective_capabilities.contains(&capability) {
        return Err(RustBridgeResponse::error(
            &request.id,
            "permission_denied",
            format!("Permission denied for {}", capability.key()),
        ));
    }

    Ok(())
}

fn verify_system_capability(
    app: &SharedSageApp,
    request: &RustBridgeRequest,
    capability: SystemBridgeCapability,
    shared_with_app: bool,
) -> Result<(), RustBridgeResponse> {
    if !shared_with_app {
        return Err(RustBridgeResponse::error(
            &request.id,
            "permission_denied",
            format!("Capability {} is not shared with apps", capability.key()),
        ));
    }

    let granted = app.with(|app| {
        app.system_granted_permissions()
            .is_some_and(|permissions| permissions.capabilities().contains(&capability))
    });

    if !granted {
        return Err(RustBridgeResponse::error(
            &request.id,
            "permission_denied",
            format!("Permission denied for {}", capability.key()),
        ));
    }

    Ok(())
}

fn assert_method<'a>(
    registry: &'a BridgeRegistry,
    request: &RustBridgeRequest,
) -> Result<&'a dyn BridgeMethod, RustBridgeResponse> {
    let Some(method) = registry.get(&request.method) else {
        return Err(RustBridgeResponse::error(
            &request.id,
            "method_not_found",
            format!("Unknown bridge method: {}", request.method),
        ));
    };

    Ok(method)
}

/// Checks that the webview shows its own app, and for the system bridge, that the app is a system
/// app.
async fn assert_origin(
    app_handle: &AppHandle,
    webview_label: &str,
    registry_kind: BridgeRegistryKind,
) -> Result<BridgeOrigin, String> {
    let origin = assert_bridge_origin(app_handle, webview_label).await?;

    match registry_kind {
        BridgeRegistryKind::User => {}
        BridgeRegistryKind::System => {
            if !origin.app.is_system_app() {
                return Err("origin app is not a system app".to_string());
            }
        }
    }

    Ok(origin)
}

fn assert_bridge_version(request: &RustBridgeRequest) -> Result<(), RustBridgeInvokeResult> {
    if let Some(version) = &request.bridge_version
        && version != "v1"
    {
        return Err(RustBridgeInvokeResult::error(
            &request.id,
            "unsupported_bridge_version",
            format!("Unsupported Sage bridge version: {version}"),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::subscribe_bridge;

    #[test]
    fn approvals_need_a_subscription_to_the_same_bridge() {
        let bridge = BridgeState::default();
        let request = RustBridgeRequest {
            bridge_version: None,
            id: "sage-1".to_string(),
            method: "wallet.sendXch".to_string(),
            params_json: None,
        };

        let Err(RustBridgeInvokeResult::Error(response)) =
            require_subscription(&bridge, "app-a", BridgeRegistryKind::User, &request)
        else {
            panic!("an unsubscribed app was allowed to ask for approval");
        };
        assert_eq!(response.id, "sage-1");
        assert_eq!(response.error.code, "bridge_not_subscribed");

        subscribe_bridge(&bridge, "app-a".to_string(), BridgeRegistryKind::System, 1);
        assert!(
            require_subscription(&bridge, "app-a", BridgeRegistryKind::User, &request).is_err()
        );

        subscribe_bridge(&bridge, "app-a".to_string(), BridgeRegistryKind::User, 2);
        assert!(require_subscription(&bridge, "app-a", BridgeRegistryKind::User, &request).is_ok());
    }
}
