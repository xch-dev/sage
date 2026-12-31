use std::time::Duration;

use sage_auth::{APPROVAL_TIMEOUT_MS, ApprovalRequest, Gate, MAX_PENDING_PER_CALLER, Pending};
use tauri::{AppHandle, Manager, State, Webview};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::{
    AppState, AppsHostState, BridgeApprovalsChangedEvent, BridgeCapability, BridgeContext,
    BridgeMethod, BridgeMethodCapability, BridgeOrigin, BridgeRegistry, BridgeRegistryKind,
    BridgeTools, DesktopTools, PendingAppApproval, QueueError, ResolveBridgeApprovalArgs,
    RustBridgeApprovalRequest, RustBridgeInvokeResult, RustBridgeRequest, RustBridgeResponse,
    SharedSageApp, StartedAppCall, SystemBridgeCapability, UserBridgeCapability, WalletCall,
    assert_bridge_origin, bridge_subscription, comms_debug, emit_bridge_response_to_app,
    emit_system_runtime_event_to_listeners, ensure_app_is_enabled_for_scope,
    ensure_approval_expiry_loop, finish_app_call, get_system_capability_definition,
    get_user_capability_definition, list_pending_approvals, resolve_app, run_app_method,
    start_app_call, subscribe_bridge, sync_bridge_approval_runtime, take_pending_approval,
    unix_timestamp_ms, waiting_request, write_pending_approval,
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

    let generation = app_handle
        .state::<AppsHostState>()
        .bridge
        .network_generation();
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

    process_shared(
        &app_handle,
        &app_state,
        &origin,
        registry_kind,
        &request,
        generation,
    )
    .await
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
    // Checked while the request still waits, so the dialog stays open and can say why.
    if args.approved
        && let Some((app_id, kind, request)) =
            waiting_request(&apps_state.bridge, &args.approval_id).await
    {
        let app = resolve_app(app_handle, &app_id)
            .await
            .map_err(|err| format!("Failed to resolve app: {err}"))?;
        if let Some(reason) = refused_by_level(&app.clone_app_for_operation(), kind, &request) {
            return Err(reason.to_string());
        }
    }

    // If this fails before answering, dropping the waiting request answers it with an error.
    let mut pending = take_pending_approval(&apps_state.bridge, &args.approval_id)
        .await
        .ok_or_else(|| format!("No pending approval with id {}", args.approval_id))?;
    let waiting_request = pending.data.waiting_request.take();
    let app_id = pending.data.app_id.clone();
    let registry_kind = pending.data.registry_kind;
    let request_id = pending.data.request.id.clone();

    sync_bridge_approval_runtime(app_handle, apps_state).await?;

    let approvals_changed_event =
        BridgeApprovalsChangedEvent::new_from_list(list_pending_approvals(apps_state).await);

    emit_system_runtime_event_to_listeners(app_handle, apps_state, approvals_changed_event).await;

    let app = resolve_app(app_handle, &app_id)
        .await
        .map_err(|err| format!("Failed to resolve app: {err}"))?;

    let origin =
        assert_bridge_origin(app_handle, &app.with_app(SharedSageApp::webview_label)).await?;

    let invoke_result = if args.approved {
        execute_approved_bridge_request(
            app_handle,
            app_state,
            &origin,
            pending,
            args.approval_response.as_ref(),
        )
        .await
        .into()
    } else {
        RustBridgeInvokeResult::error(
            &request_id,
            "user_denied",
            args.reason
                .unwrap_or_else(|| "User denied the request".to_string()),
        )
    };

    let response = invoke_result.try_into()?;

    // The request has run by now, so failing here would tell the user it didn't. An app that was
    // closed meanwhile just doesn't hear the answer.
    let delivered = match waiting_request {
        Some(waiting_request) => waiting_request
            .send(response)
            .map_err(|_| "the request stopped waiting".to_string()),
        None => emit_bridge_response_to_app(app_handle, &origin.app, registry_kind, &response),
    };

    if let Err(err) = delivered {
        comms_debug!("approval:response_undelivered app={} error={}", app_id, err,);
    }

    Ok(())
}

/// What to tell the user if they gave the app a level while it asked for permissions.
pub(crate) fn refused_by_level(
    app: &SharedSageApp,
    registry_kind: BridgeRegistryKind,
    request: &RustBridgeRequest,
) -> Option<&'static str> {
    app.with(|app| app.granted_permissions().level())?;
    let registry = BridgeRegistry::new(registry_kind);
    let method = assert_method(&registry, request).ok()?;
    if method.wallet_method().is_some() {
        return None;
    }
    // Asking now is refused for the same reason that adding it would be.
    let ctx = BridgeContext {
        app,
        approved: None,
    };
    let refused = method.approval_request(ctx, request).err()?;
    (refused.code == "permission_denied").then_some(
        "You gave this app an access level, so this can't be added. Reject the request. To allow \
         it, change the app's access and let it ask again.",
    )
}

async fn process_shared(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    origin: &BridgeOrigin,
    registry_kind: BridgeRegistryKind,
    request: &RustBridgeRequest,
    generation: u64,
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

    let started = if let Some(method) = method.wallet_method() {
        let gate = Gate::new(app_state.inner().clone());
        match method.call_method() {
            Some(method) => start_app_call(&gate, app, method, request).await,
            None => Ok(StartedAppCall::Done(
                run_app_method(&gate, app, method, request).await,
            )),
        }
    } else {
        if let Err(response) = verify_access(app, method, request) {
            return Ok(response.into());
        }

        let ctx = || BridgeContext {
            app,
            approved: None,
        };
        match method.approval_request(ctx(), request) {
            Ok(Some(approval)) => {
                return request_approval(
                    app_handle,
                    origin,
                    registry_kind,
                    request,
                    approval,
                    generation,
                    None,
                )
                .await;
            }
            Ok(None) => {}
            Err(err) => {
                return Ok(RustBridgeInvokeResult::error(
                    &request.id,
                    err.code,
                    err.message,
                ));
            }
        }

        let tools = BridgeTools::Desktop(DesktopTools {
            app_handle,
            app_state,
            host_state: &app_handle.state::<AppsHostState>(),
        });
        Ok(StartedAppCall::Done(
            method.handle(ctx(), tools, request).await,
        ))
    };

    match started {
        Ok(StartedAppCall::NeedsApproval { needed, body, call }) => {
            let approval = RustBridgeApprovalRequest { body };
            request_approval(
                app_handle,
                origin,
                registry_kind,
                request,
                approval,
                generation,
                Some((needed, call)),
            )
            .await
        }
        Ok(StartedAppCall::Done(result)) => {
            Ok(bridge_handle_result_to_response(&request.id, method.name(), result).into())
        }
        Err(err) => Ok(RustBridgeInvokeResult::error(
            &request.id,
            err.code,
            err.message,
        )),
    }
}

async fn execute_approved_bridge_request(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    origin: &BridgeOrigin,
    pending: Pending<PendingAppApproval>,
    response: Option<&crate::RustBridgeApprovalResponse>,
) -> RustBridgeResponse {
    let request = pending.data.request.clone();
    let now_ms = unix_timestamp_ms() as u64;

    if now_ms >= pending.expires_at_ms() {
        return approval_expired(&request);
    }

    if let Err(err) = ensure_app_is_enabled_for_scope(app_state, &origin.app).await {
        return RustBridgeResponse::error(&request.id, "app_not_enabled_for_scope", err);
    }

    let registry = BridgeRegistry::new(pending.data.registry_kind);
    let method = match assert_method(&registry, &request) {
        Ok(method) => method,
        Err(response) => return response,
    };

    if let Some(wallet_method) = method
        .wallet_method()
        .and_then(|method| method.call_method())
    {
        let gate = Gate::new(app_state.inner().clone());
        let result =
            finish_app_call(&gate, &origin.app, wallet_method, pending, response, now_ms).await;
        return bridge_handle_result_to_response(&request.id, method.name(), result);
    }

    let tools = BridgeTools::Desktop(DesktopTools {
        app_handle,
        app_state,
        host_state: &app_handle.state::<AppsHostState>(),
    });
    dispatch_approved_method(&origin.app, tools, method, pending, response, now_ms).await
}

pub(crate) async fn dispatch_approved_method(
    app: &SharedSageApp,
    tools: BridgeTools<'_>,
    method: &dyn BridgeMethod,
    pending: Pending<PendingAppApproval>,
    response: Option<&crate::RustBridgeApprovalResponse>,
    now_ms: u64,
) -> RustBridgeResponse {
    let request = &pending.data.request;
    if let Err(response) = verify_access(app, method, request) {
        return response;
    }

    if response.is_some() {
        return RustBridgeResponse::error(
            &request.id,
            "invalid_request",
            format!("{} does not accept approval response data", method.name()),
        );
    }

    let data = match pending.approve(None, now_ms) {
        Ok((_, data)) => data,
        Err((_, data)) => return approval_expired(&data.request),
    };

    let context = BridgeContext {
        app,
        approved: Some(&data.approval.body),
    };
    let result = method.handle(context, tools, &data.request).await;

    bridge_handle_result_to_response(&data.request.id, method.name(), result)
}

fn approval_expired(request: &RustBridgeRequest) -> RustBridgeResponse {
    RustBridgeResponse::error(
        &request.id,
        "approval_timeout",
        "Approval expired before it was resolved",
    )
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

/// Asks the user to approve a request.
///
/// An app that subscribed hears the answer through its subscription, so the request is answered
/// as pending at once. Apps built with sage-app-sdk 0.13 don't subscribe, and can't be sent
/// anything else, so their request waits for the user's decision and returns it as its result.
async fn request_approval(
    app_handle: &AppHandle,
    origin: &BridgeOrigin,
    registry_kind: BridgeRegistryKind,
    request: &RustBridgeRequest,
    approval: RustBridgeApprovalRequest,
    generation: u64,
    wallet_call: Option<(ApprovalRequest, WalletCall)>,
) -> Result<RustBridgeInvokeResult, String> {
    let apps_state = app_handle.state::<AppsHostState>();
    let webview_label = origin.app.webview_label();
    let subscribed =
        bridge_subscription(&apps_state.bridge, &webview_label, registry_kind).is_some();
    let (waiting_request, answer) = if subscribed {
        (None, None)
    } else {
        let (sender, receiver) = oneshot::channel();
        (Some(sender), Some(receiver))
    };
    let (needed, call) = wallet_call.unzip();
    let data = PendingAppApproval {
        app_id: origin.app.id(),
        registry_kind,
        approval,
        request: request.clone(),
        call,
        waiting_request,
    };

    let approval_id = match write_pending_approval(&apps_state.bridge, generation, needed, data)
        .await
    {
        Ok(id) => id,
        Err(QueueError::NetworkChanged) => {
            return Ok(RustBridgeInvokeResult::error(
                &request.id,
                "wallet_changed",
                "The network changed while preparing the approval",
            ));
        }
        Err(QueueError::TooManyPending) => {
            return Ok(RustBridgeInvokeResult::error(
                &request.id,
                "too_many_pending_approvals",
                format!(
                    "This app already has {MAX_PENDING_PER_CALLER} requests waiting for approval"
                ),
            ));
        }
    };

    ensure_approval_expiry_loop(app_handle, &apps_state).await;

    let approvals_changed_event =
        BridgeApprovalsChangedEvent::new_from_list(list_pending_approvals(&apps_state).await);
    emit_system_runtime_event_to_listeners(app_handle, &apps_state, approvals_changed_event).await;

    if let Err(err) = sync_bridge_approval_runtime(app_handle, &apps_state).await {
        // The app is told this failed, so the user mustn't be able to approve it later.
        take_pending_approval(&apps_state.bridge, &approval_id).await;
        let approvals_changed_event =
            BridgeApprovalsChangedEvent::new_from_list(list_pending_approvals(&apps_state).await);
        emit_system_runtime_event_to_listeners(app_handle, &apps_state, approvals_changed_event)
            .await;

        return Err(err);
    }

    match answer {
        None => Ok(RustBridgeInvokeResult::Pending {}),
        Some(answer) => Ok(wait_for_answer(
            &request.id,
            answer,
            Duration::from_millis(APPROVAL_TIMEOUT_MS),
        )
        .await
        .into()),
    }
}

/// Waits for the answer to an approval. The approval expires before `limit`, and is answered when
/// it does, so the limit only matters if something goes wrong.
async fn wait_for_answer(
    request_id: &str,
    answer: oneshot::Receiver<RustBridgeResponse>,
    limit: Duration,
) -> RustBridgeResponse {
    match timeout(limit, answer).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) | Err(_) => RustBridgeResponse::error(
            request_id,
            "approval_failed",
            "The approval ended without an answer",
        ),
    }
}

/// Checks what the app may do before its request is parsed.
fn verify_access(
    app: &SharedSageApp,
    method: &dyn BridgeMethod,
    request: &RustBridgeRequest,
) -> Result<(), RustBridgeResponse> {
    match method.capability() {
        BridgeMethodCapability::Ungated => Ok(()),
        BridgeMethodCapability::Required(capability) => verify_capability(app, request, capability),
        // The gate runs these, so reaching here is a mistake.
        BridgeMethodCapability::Wallet(_) => Err(RustBridgeResponse::error(
            &request.id,
            "internal_error",
            format!("{} skipped the gate", method.name()),
        )),
    }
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

    if !app.effective_capabilities().contains(&capability) {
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

    #[tokio::test]
    async fn a_waiting_request_gets_the_answer_or_fails() {
        let (sender, receiver) = oneshot::channel();
        sender
            .send(RustBridgeResponse::error("sage-1", "user_denied", "no"))
            .unwrap();
        let RustBridgeResponse::Error(response) =
            wait_for_answer("sage-1", receiver, Duration::from_secs(1)).await
        else {
            panic!("the answer was lost");
        };
        assert_eq!(response.error.code, "user_denied");

        // The approval was dropped without an answer, for example because approving it failed.
        let (sender, receiver) = oneshot::channel::<RustBridgeResponse>();
        drop(sender);
        let RustBridgeResponse::Error(response) =
            wait_for_answer("sage-2", receiver, Duration::from_secs(1)).await
        else {
            panic!("a dropped approval was answered as a success");
        };
        assert_eq!(
            (response.id.as_str(), response.error.code.as_str()),
            ("sage-2", "approval_failed")
        );

        let (_sender, receiver) = oneshot::channel::<RustBridgeResponse>();
        let RustBridgeResponse::Error(response) =
            wait_for_answer("sage-3", receiver, Duration::from_millis(10)).await
        else {
            panic!("an unanswered approval was answered as a success");
        };
        assert_eq!(response.error.code, "approval_failed");
    }
}
