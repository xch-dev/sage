use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, LogicalPosition, LogicalSize, State, Webview};

use crate::{
    AppPresentation, AppsHostState, ResolvedRunningApp, SageAppRuntimeRecord,
    SageAppRuntimeVisibility, SharedRuntime, cancel_approvals_on_network_change,
    emit_active_taskbar_runtime_changed, emit_runtime_manager_runtimes_changed,
    ensure_apps_workspace_active, find_active_taskbar_runtime, find_runtime_by_runtime_id_optional,
    find_webview_in_sage_window, get_sage_webview, get_sage_window, get_taskbar_runtimes,
    get_webview_in_sage_window, kill_runtime_inner, list_runtimes, resolve_running_app,
};

#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTargetParams {
    pub app_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReorderTaskbarRuntimesParams {
    pub window_label: String,
    pub app_ids: Vec<String>,
}

struct RuntimeWindowIdentity {
    runtime_id: String,
    host_window_label: String,
}

#[derive(Default)]
pub(crate) struct RuntimeChangeSet {
    runtimes_changed: bool,
    active_taskbar_changed: Vec<String>,
}

struct ModalVisibilityCandidate {
    runtime: SharedRuntime,
    eligible: bool,
    priority: i32,
    runtime_id: String,
}

pub async fn process_sage_network_change(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) {
    // Reloaded pages can immediately request a new approval. Drain the old queue first.
    cancel_approvals_on_network_change(app_handle, apps_state).await;

    // Possible infinite loop is intentional here since failing to reload runtimes may cause a security issue
    // If this gets stuck, Sage main thread freezes and the user will kill it manually. Problem solved
    // It should never happen. But if it does, it won't be silent.
    // Another option is to try to kill Sage itself from here
    loop {
        match reload_all_user_runtimes(app_handle, apps_state).await {
            Ok(()) => break,
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "failed to reload app runtimes after sync network change"
                );
                match kill_all_user_runtimes(app_handle, apps_state).await {
                    Ok(()) => break,
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            "failed to kill app runtimes after sync network change"
                        );
                    }
                }
            }
        }
    }
}

pub(crate) async fn focus_taskbar_runtime(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
) -> Result<SharedRuntime, String> {
    ensure_apps_workspace_active(apps_state).await?;

    let resolved_running_app = resolve_running_app(apps_state, app_id)
        .await
        .map_err(|e| format!("failed to resolve running app: {e}"))?;

    assert_taskbar_presentation(&resolved_running_app)?;

    let runtime = resolved_running_app.runtime();
    let runtime_window_identity = runtime_window_identity(&resolved_running_app);

    let mut changes = RuntimeChangeSet::default();

    let current_active_taskbar_runtime =
        find_active_taskbar_runtime(apps_state, &runtime_window_identity.host_window_label).await;

    show_runtime_inner(app_handle, apps_state, &runtime, &mut changes).await?;

    if let Some(current_taskbar_runtime) = current_active_taskbar_runtime {
        let current_taskbar_runtime_id = current_taskbar_runtime.runtime_id();
        let is_same_taskbar_runtime =
            current_taskbar_runtime_id == runtime_window_identity.runtime_id;
        let current_taskbar_runtime =
            find_runtime_by_runtime_id_optional(apps_state, &current_taskbar_runtime_id).await;

        if !is_same_taskbar_runtime && let Some(current_active_runtime) = current_taskbar_runtime {
            hide_runtime_inner(app_handle, &current_active_runtime, &mut changes)?;
        }
    }

    sync_modal_runtime_visibility(
        app_handle,
        apps_state,
        &runtime_window_identity.host_window_label,
        &mut changes,
    )
    .await?;

    changes.active_taskbar_changed(&runtime_window_identity.host_window_label);
    changes.emit(app_handle, apps_state).await;

    Ok(runtime)
}

pub(crate) async fn reorder_taskbar_runtimes(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    params: ReorderTaskbarRuntimesParams,
) -> Result<(), String> {
    let runtimes = get_taskbar_runtimes(apps_state, &params.window_label)
        .await
        .into_iter()
        .filter(|runtime| !runtime.with_runtime(SageAppRuntimeRecord::internal));
    let mut runtime_by_app_id = runtimes
        .map(|runtime| (runtime.app_id(), runtime))
        .collect::<BTreeMap<_, _>>();
    let mut ordered_runtimes = Vec::with_capacity(params.app_ids.len());

    for app_id in params.app_ids {
        let runtime = runtime_by_app_id
            .remove(&app_id)
            .ok_or_else(|| format!("taskbar runtime not found for app {app_id}"))?;
        ordered_runtimes.push(runtime);
    }

    if !runtime_by_app_id.is_empty() {
        return Err("taskbar order must include every current taskbar runtime".to_string());
    }

    for (order, runtime) in ordered_runtimes.iter().enumerate() {
        let order = u32::try_from(order).map_err(|_| "too many taskbar runtimes".to_string())?;
        runtime.with_runtime_mut(|runtime| runtime.set_taskbar_order(order));
    }

    emit_runtime_manager_runtimes_changed(app_handle, apps_state).await;

    Ok(())
}

pub(crate) async fn hide_runtime(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
) -> Result<SharedRuntime, String> {
    let resolved_running_app = resolve_running_app(apps_state, app_id)
        .await
        .map_err(|e| format!("failed to resolve running app: {e}"))?;

    let runtime = resolved_running_app.runtime();
    let runtime_window_identity = runtime_window_identity(&resolved_running_app);
    let host_window_label = runtime_window_identity.host_window_label;

    let active_taskbar_runtime = find_active_taskbar_runtime(apps_state, &host_window_label).await;

    let mut changes = RuntimeChangeSet::default();

    hide_runtime_inner(app_handle, &runtime, &mut changes)?;

    sync_modal_runtime_visibility(app_handle, apps_state, &host_window_label, &mut changes).await?;

    if let Some(active_taskbar_runtime) = active_taskbar_runtime
        && active_taskbar_runtime.app_id() == app_id
    {
        changes.active_taskbar_changed(&host_window_label);
    }

    changes.emit(app_handle, apps_state).await;

    Ok(runtime)
}

pub(crate) async fn hide_all_runtimes(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) -> Result<(), String> {
    let mut changes = RuntimeChangeSet::default();

    hide_all_runtimes_inner(app_handle, apps_state, &mut changes).await?;

    changes.emit(app_handle, apps_state).await;

    Ok(())
}

pub(crate) async fn hide_all_runtimes_inner(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    changes: &mut RuntimeChangeSet,
) -> Result<(), String> {
    let sage_window = get_sage_window(app_handle)?;

    if find_active_taskbar_runtime(apps_state, sage_window.label())
        .await
        .is_some()
    {
        changes.active_taskbar_changed(sage_window.label());
    }

    for runtime in list_runtimes(apps_state).await? {
        hide_runtime_inner(app_handle, &runtime, changes)?;
    }

    Ok(())
}

pub(crate) async fn clear_active_taskbar_runtime(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    window_label: &str,
) -> Result<(), String> {
    let mut changes = RuntimeChangeSet::default();

    if let Some(active_taskbar_runtime) =
        find_active_taskbar_runtime(apps_state, window_label).await
    {
        hide_runtime_inner(app_handle, &active_taskbar_runtime, &mut changes)?;
        changes.active_taskbar_changed(window_label);
    }

    sync_modal_runtime_visibility(app_handle, apps_state, window_label, &mut changes).await?;

    changes.emit(app_handle, apps_state).await;

    Ok(())
}

pub(crate) async fn kill_taskbar_runtime(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    reason: &str,
) -> Result<(), String> {
    let mut changes = RuntimeChangeSet::default();

    kill_runtime_inner(app_handle, apps_state, app_id, reason, &mut changes)
        .await
        .map_err(|err| format!("Failed to kill taskbar runtime: {err:?}"))?;

    changes.emit(app_handle, apps_state).await;

    Ok(())
}

pub(crate) async fn reload_app_runtime(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
) -> Result<(), String> {
    let Ok(resolved_running_app) = resolve_running_app(apps_state, app_id).await else {
        return Ok(());
    };

    let webview_label = resolved_running_app
        .runtime()
        .with_runtime(SageAppRuntimeRecord::webview_label);

    get_webview_in_sage_window(app_handle, &webview_label)?
        .reload()
        .map_err(|err| err.to_string())
}

async fn reload_all_user_runtimes(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) -> Result<(), String> {
    for runtime in list_runtimes(apps_state).await? {
        let (webview_label, should_reload) = runtime.with_runtime(|runtime| {
            (
                runtime.webview_label(),
                runtime.app().is_user_app() && !runtime.internal(),
            )
        });

        if should_reload {
            get_webview_in_sage_window(app_handle, &webview_label)?
                .reload()
                .map_err(|err| err.to_string())?;
        }
    }

    Ok(())
}

async fn kill_all_user_runtimes(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
) -> Result<(), String> {
    let mut changes = RuntimeChangeSet::default();
    for runtime in list_runtimes(apps_state).await? {
        let (app_id, should_kill) = runtime.with_runtime(|runtime| {
            (
                runtime.app_id(),
                runtime.app().is_user_app() && !runtime.internal(),
            )
        });

        if should_kill {
            kill_runtime_inner(app_handle, apps_state, &app_id, "kill-all", &mut changes)
                .await
                .map_err(|err| err.to_string())?;
        }
    }

    changes.emit(app_handle, apps_state).await;

    Ok(())
}

pub(crate) async fn sync_modal_runtime_visibility(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    host_window_label: &str,
    changes: &mut RuntimeChangeSet,
) -> Result<(), String> {
    ensure_apps_workspace_active(apps_state).await?;

    let active_taskbar_runtime = find_active_taskbar_runtime(apps_state, host_window_label).await;

    let active_app_id = active_taskbar_runtime.map(|runtime| runtime.app_id());

    let mut candidates = Vec::new();

    for runtime in list_runtimes(apps_state).await? {
        let Some(candidate) = runtime.with_runtime(|record| {
            if record.host_window_label() != host_window_label {
                return None;
            }

            let AppPresentation::Modal(modal) = record.presentation() else {
                return None;
            };

            let eligible = match active_app_id.as_deref() {
                Some(active_app_id) => modal
                    .visible_over_app_ids()
                    .iter()
                    .any(|app_id| app_id == active_app_id),

                None => modal.visible_over_launchpad(),
            };

            Some((eligible, modal.priority(), record.runtime_id()))
        }) else {
            continue;
        };

        candidates.push(ModalVisibilityCandidate {
            runtime,
            eligible: candidate.0,
            priority: candidate.1,
            runtime_id: candidate.2,
        });
    }

    let winner_runtime_id = candidates
        .iter()
        .filter(|candidate| candidate.eligible)
        .max_by_key(|candidate| candidate.priority)
        .map(|candidate| candidate.runtime_id.clone());

    for candidate in candidates {
        let should_show = Some(candidate.runtime_id.clone()) == winner_runtime_id;

        if should_show {
            show_runtime_inner(app_handle, apps_state, &candidate.runtime, changes).await?;
        } else {
            hide_runtime_inner(app_handle, &candidate.runtime, changes)?;
        }
    }

    Ok(())
}

fn runtime_window_identity(resolved_running_app: &ResolvedRunningApp) -> RuntimeWindowIdentity {
    resolved_running_app
        .runtime()
        .with_runtime(|record| RuntimeWindowIdentity {
            runtime_id: record.runtime_id(),
            host_window_label: record.host_window_label(),
        })
}

fn assert_taskbar_presentation(resolved_running_app: &ResolvedRunningApp) -> Result<(), String> {
    if !resolved_running_app.runtime().is_taskbar() {
        return Err("Cannot focus non-taskbar runtime".to_string());
    }

    Ok(())
}

/// Hides the visible apps' webviews while a dialog of the main window is open, and shows them again
/// after. Apps stay marked as visible meanwhile, including ones that would have been shown since.
pub(crate) async fn set_covered_by_dialog(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    covered: bool,
) -> Result<(), String> {
    let mut current = apps_state.runtime.covered_by_dialog.write().await;
    if !current.begin(covered) {
        return Ok(());
    }

    let mut visible = Vec::new();
    for runtime in list_runtimes(apps_state).await? {
        let (is_visible, is_modal, label) = runtime.with_runtime(|runtime| {
            (
                runtime.visibility() == SageAppRuntimeVisibility::Visible,
                matches!(runtime.presentation(), AppPresentation::Modal(_)),
                runtime.webview_label(),
            )
        });
        if is_visible {
            visible.push((is_modal, label, runtime));
        }
    }
    // Modals last, so that they're focused.
    visible.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));

    // One that fails doesn't keep the others from being hidden or shown.
    let mut result = Ok(());
    for (_, label, runtime) in &visible {
        // It may have been closed since.
        let Some(webview) = find_webview_in_sage_window(app_handle, label) else {
            continue;
        };
        let changed = if covered {
            webview
                .hide()
                .map_err(|err| format!("failed to hide webview: {err}"))
        } else if runtime.with_runtime(SageAppRuntimeRecord::visibility)
            == SageAppRuntimeVisibility::Visible
        {
            show_webview(&webview)
        } else {
            Ok(())
        };
        result = result.and(changed);
    }

    if covered && !visible.is_empty() {
        let focused = get_sage_webview(app_handle).and_then(|webview| {
            webview
                .set_focus()
                .map_err(|err| format!("failed to focus webview: {err}"))
        });
        result = result.and(focused);
    }

    result?;
    current.finish();
    Ok(())
}

fn show_webview(webview: &Webview) -> Result<(), String> {
    webview
        .show()
        .map_err(|err| format!("failed to show webview: {err}"))?;
    webview
        .set_focus()
        .map_err(|err| format!("failed to focus webview: {err}"))
}

async fn show_runtime_inner(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    runtime: &SharedRuntime,
    changes: &mut RuntimeChangeSet,
) -> Result<(), String> {
    ensure_apps_workspace_active(apps_state).await?;

    if runtime.with_runtime(|runtime| runtime.visibility() == SageAppRuntimeVisibility::Visible) {
        return Ok(());
    }

    let app_webview_label = runtime.with_runtime(SageAppRuntimeRecord::webview_label);
    let webview = get_webview_in_sage_window(app_handle, &app_webview_label)?;

    // Held until it's shown, so that a dialog can't open in between.
    let covered = apps_state.runtime.covered_by_dialog.read().await;
    if !covered.covered() {
        show_webview(&webview)?;
    }

    runtime.with_runtime_mut(SageAppRuntimeRecord::mark_visible);
    changes.runtimes_changed();

    Ok(())
}

fn hide_runtime_inner(
    app_handle: &AppHandle,
    runtime: &SharedRuntime,
    changes: &mut RuntimeChangeSet,
) -> Result<(), String> {
    if runtime.with_runtime(|runtime| runtime.visibility() == SageAppRuntimeVisibility::Hidden) {
        return Ok(());
    }

    let app_webview_label = runtime.with_runtime(SageAppRuntimeRecord::webview_label);
    let webview = get_webview_in_sage_window(app_handle, &app_webview_label)?;

    webview
        .hide()
        .map_err(|err| format!("failed to hide webview: {err}"))?;
    webview
        .set_position(LogicalPosition::new(0.0, 0.0))
        .map_err(|err| format!("failed to set webview position: {err}"))?;
    webview
        .set_size(LogicalSize::new(1.0, 1.0))
        .map_err(|err| format!("failed to set webview size: {err}"))?;

    runtime.with_runtime_mut(SageAppRuntimeRecord::mark_hidden);
    changes.runtimes_changed();

    Ok(())
}

impl RuntimeChangeSet {
    pub(crate) fn runtimes_changed(&mut self) {
        self.runtimes_changed = true;
    }

    pub(crate) fn active_taskbar_changed(&mut self, window_label: impl Into<String>) {
        let window_label = window_label.into();

        if !self.active_taskbar_changed.contains(&window_label) {
            self.active_taskbar_changed.push(window_label);
        }
    }

    pub(crate) async fn emit(self, app_handle: &AppHandle, apps_state: &State<'_, AppsHostState>) {
        if self.runtimes_changed {
            emit_runtime_manager_runtimes_changed(app_handle, apps_state).await;
        }

        for window_label in self.active_taskbar_changed {
            let active = find_active_taskbar_runtime(apps_state, &window_label).await;

            emit_active_taskbar_runtime_changed(
                app_handle,
                apps_state,
                &window_label,
                active.as_ref(),
            )
            .await;
        }
    }
}
