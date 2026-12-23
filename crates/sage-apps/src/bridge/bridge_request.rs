use std::time::Duration;

use sage::WalletAccess;
use tauri::{AppHandle, Manager, State, Webview};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::{
    AppState, AppsHostState, BRIDGE_APPROVAL_TIMEOUT_MS, BridgeApprovalsChangedEvent,
    BridgeCapability, BridgeContext, BridgeMethod, BridgeMethodCapability, BridgeMethodHandleError,
    BridgeOrigin, BridgeRegistry, BridgeRegistryKind, BridgeTools, MAX_PENDING_APPROVALS_PER_APP,
    PendingBridgeApproval, ResolveBridgeApprovalArgs, RustBridgeApprovalRequest,
    RustBridgeInvokeResult, RustBridgeRequest, RustBridgeResponse, SharedSageApp,
    SystemBridgeCapability, UserBridgeCapability, active_wallet_fingerprint, assert_bridge_origin,
    bridge_subscription, comms_debug, emit_bridge_response_to_app,
    emit_system_runtime_event_to_listeners, ensure_app_is_enabled_for_scope,
    ensure_approval_expiry_loop, get_system_capability_definition, get_user_capability_definition,
    list_pending_approvals, resolve_app, start_bridge_approval_runtime, subscribe_bridge,
    sync_bridge_approval_runtime, take_pending_approval, unix_timestamp_ms, write_pending_approval,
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
    // If this fails before answering, dropping the waiting request answers it with an error.
    let (pending, waiting_request) = take_pending_approval(&apps_state.bridge, &args.approval_id)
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
    } else if unix_timestamp_ms() as u64 >= pending.expires_at_ms {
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

    let response = invoke_result.try_into()?;

    // The request has run by now, so failing here would tell the user it didn't. An app that was
    // closed meanwhile just doesn't hear the answer.
    let delivered = match waiting_request {
        Some(waiting_request) => waiting_request
            .send(response)
            .map_err(|_| "the request stopped waiting".to_string()),
        None => {
            emit_bridge_response_to_app(app_handle, &origin.app, pending.registry_kind, &response)
        }
    };

    if let Err(err) = delivered {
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

    if method.requires_signing() {
        let access = app_state
            .read()
            .await
            .wallet_access()
            .await
            .map_err(|error| error.to_string())?;

        if let Some((code, message)) = signing_refusal(access, method.signs_with_public_key()) {
            return Ok(RustBridgeInvokeResult::error(&request.id, code, message));
        }
    }

    match method
        .prepare_approval(
            BridgeContext { app },
            BridgeTools {
                app_handle,
                app_state,
                host_state: &app_handle.state::<AppsHostState>(),
                approved_fingerprint: None,
            },
            request,
        )
        .await
    {
        Ok(Some(approval)) => {
            let subscribed = bridge_subscription(
                &app_handle.state::<AppsHostState>().bridge,
                &app.webview_label(),
                registry_kind,
            )
            .is_some();

            request_approval(
                app_handle,
                app_state,
                app.id(),
                registry_kind,
                approval,
                request,
                subscribed,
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

/// Why the open wallet can't do something that has to be signed, if it can't, as a code and a message.
fn signing_refusal(
    access: Option<WalletAccess>,
    signs_with_public_key: bool,
) -> Option<(&'static str, &'static str)> {
    match access? {
        WalletAccess::Watch => Some((
            "watch_only",
            "Watch-only wallets can't create or sign transactions",
        )),
        WalletAccess::ViewOnlyVault => Some((
            "view_only_vault",
            "This vault's everyday keys aren't in Sage, so it can't sign",
        )),
        WalletAccess::Vault if signs_with_public_key => Some((
            "vault_public_keys",
            "A vault can't sign messages, since its addresses don't have public keys",
        )),
        // A wallet with only a public key can still create a transaction for the app to use.
        WalletAccess::SeedPhrase | WalletAccess::PublicKey | WalletAccess::Vault => None,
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
                approved_fingerprint: None,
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

    let approved_fingerprint = match bound_fingerprint(pending, method) {
        Ok(fingerprint) => fingerprint,
        Err(err) => return RustBridgeResponse::error(&pending.request.id, err.code, err.message),
    };

    let tools = BridgeTools {
        app_handle,
        app_state,
        host_state: &app_handle.state::<AppsHostState>(),
        approved_fingerprint,
    };

    // The method checks this again under the lock it acts with. Checking here as well means one
    // that forgets to still can't run long after a switch.
    if let Err(err) = tools.lock_wallet().await {
        return RustBridgeResponse::error(&pending.request.id, err.code, err.message);
    }

    let result = method
        .handle_approved(
            &pending.approval,
            BridgeContext { app: &origin.app },
            tools,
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

/// The wallet that must be active to run an approved request, which the method checks when it locks
/// the wallet. `None` means the approval isn't bound to one.
fn bound_fingerprint(
    pending: &PendingBridgeApproval,
    method: &dyn BridgeMethod,
) -> Result<Option<u32>, BridgeMethodHandleError> {
    if !method.binds_approval_to_wallet() {
        return Ok(None);
    }

    // Without a wallet when the approval was requested, no wallet is covered by it.
    pending
        .approved_fingerprint
        .map(Some)
        .ok_or_else(BridgeMethodHandleError::wallet_changed)
}

/// Asks the user to approve a request.
///
/// An app that subscribed hears the answer through its subscription, so the request is answered
/// as pending at once. Apps built with sage-app-sdk 0.13 don't subscribe, and can't be sent
/// anything else, so their request waits for the user's decision and returns it as its result.
async fn request_approval(
    app_handle: &AppHandle,
    app_state: &State<'_, AppState>,
    app_id: String,
    registry_kind: BridgeRegistryKind,
    approval: RustBridgeApprovalRequest,
    request: &RustBridgeRequest,
    subscribed: bool,
) -> Result<RustBridgeInvokeResult, String> {
    let apps_state = app_handle.state::<AppsHostState>();
    let approved_fingerprint = active_wallet_fingerprint(&*app_state.read().await);
    let (waiting_request, answer) = if subscribed {
        (None, None)
    } else {
        let (sender, receiver) = oneshot::channel();
        (Some(sender), Some(receiver))
    };

    let Ok(approval_id) = write_pending_approval(
        &apps_state.bridge,
        app_id.clone(),
        registry_kind,
        &approval,
        request,
        approved_fingerprint,
        waiting_request,
    )
    .await
    else {
        return Ok(RustBridgeInvokeResult::error(
            &request.id,
            "too_many_pending_approvals",
            format!(
                "This app already has {MAX_PENDING_APPROVALS_PER_APP} requests waiting for approval"
            ),
        ));
    };

    ensure_approval_expiry_loop(app_handle, &apps_state).await;

    let approvals_changed_event =
        BridgeApprovalsChangedEvent::new_from_list(list_pending_approvals(&apps_state).await);
    emit_system_runtime_event_to_listeners(app_handle, &apps_state, approvals_changed_event).await;

    if let Err(err) =
        start_bridge_approval_runtime(app_handle, &apps_state, Vec::from([app_id])).await
    {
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
            Duration::from_millis(BRIDGE_APPROVAL_TIMEOUT_MS),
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

    #[test]
    fn wallets_that_cannot_sign_are_refused_before_the_user_is_asked() {
        for (access, spends, messages) in [
            (None, None, None),
            (Some(WalletAccess::SeedPhrase), None, None),
            (Some(WalletAccess::PublicKey), None, None),
            (Some(WalletAccess::Vault), None, Some("vault_public_keys")),
            (
                Some(WalletAccess::ViewOnlyVault),
                Some("view_only_vault"),
                Some("view_only_vault"),
            ),
            (
                Some(WalletAccess::Watch),
                Some("watch_only"),
                Some("watch_only"),
            ),
        ] {
            let refusal = |is_message| signing_refusal(access, is_message).map(|(code, _)| code);
            assert_eq!((refusal(false), refusal(true)), (spends, messages));
        }
    }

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
