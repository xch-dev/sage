use std::collections::BTreeSet;

use anyhow::Context;
use tauri::{AppHandle, Manager, State};

use crate::{
    AppMutationManager, AppState, AppUpdateResult, AppsHostState, BridgeContext, BridgeTools,
    CreateInstalledRuntimeArgs, GrantCapabilityOutcome, GrantNetworkWhitelistOutcome,
    GrantedCapabilitiesChangeEvent, GrantedNetworkWhitelistChangeEvent, GrantedPermissionsChange,
    PermissionGrantNetworkTarget, RustBridgeApprovalBody, SageAppRuntimeVisibility,
    SageGrantedPermissions, SageRequestedPermissions, SharedSageApp, UserBridgeCapability,
    emit_user_runtime_event_to_app_id, find_runtime_by_app_id_optional, kill_taskbar_runtime,
    reload_app_runtime, resolve_app, start_user_app,
};

/// Capabilities and websites an app asks for, or the user approved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskedPermissions {
    pub capabilities: BTreeSet<UserBridgeCapability>,
    pub network_whitelist: BTreeSet<PermissionGrantNetworkTarget>,
}

impl AskedPermissions {
    /// What the dialog asked the user for.
    pub(crate) fn approved(body: Option<&RustBridgeApprovalBody>) -> Self {
        match body {
            Some(RustBridgeApprovalBody::CapabilityGrant { capability, .. }) => Self {
                capabilities: [*capability].into(),
                ..Self::default()
            },
            Some(RustBridgeApprovalBody::NetworkWhitelistGrant { entry, network_id }) => Self {
                network_whitelist: [PermissionGrantNetworkTarget {
                    entry: entry.clone(),
                    network_id: network_id.clone(),
                }]
                .into(),
                ..Self::default()
            },
            Some(RustBridgeApprovalBody::PermissionGrants {
                capabilities,
                network_whitelist,
            }) => Self {
                capabilities: capabilities.iter().map(|c| c.capability).collect(),
                network_whitelist: network_whitelist.iter().cloned().collect(),
            },
            _ => Self::default(),
        }
    }
}

/// The user's settings don't allow what the app asked for.
#[derive(Debug)]
pub(crate) struct AccessRefused(String);

impl std::fmt::Display for AccessRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AccessRefused {}

#[derive(Debug)]
enum PermissionChange {
    /// The user's own choice.
    Set(SageGrantedPermissions),
    /// An app's request, of which the user approved some or none.
    Add {
        asked: AskedPermissions,
        approved: AskedPermissions,
    },
}

impl PermissionChange {
    fn add(asked: AskedPermissions, approved: Option<&RustBridgeApprovalBody>) -> Self {
        Self::Add {
            asked,
            approved: AskedPermissions::approved(approved),
        }
    }

    /// Works from what the app has now. The user may have changed it while the request waited.
    fn apply(
        &self,
        current: &SageGrantedPermissions,
        requested: &SageRequestedPermissions,
    ) -> anyhow::Result<SageGrantedPermissions> {
        let (asked, approved) = match self {
            Self::Set(granted) => return Ok(granted.clone()),
            Self::Add { asked, approved } => (asked, approved),
        };
        let ensure_may_add = |approved: bool| {
            current
                .ensure_app_may_add()
                .map_err(|err| AccessRefused(err.to_string()))?;
            if approved {
                Ok(())
            } else {
                Err(AccessRefused(
                    "the user removed this permission while the app asked for it".to_string(),
                ))
            }
        };

        let mut granted = current.clone();
        for capability in &asked.capabilities {
            if !current.has_capability(*capability) {
                ensure_may_add(approved.capabilities.contains(capability))?;
                granted = granted.with_capability_added(requested, *capability)?;
            }
        }
        for target in &asked.network_whitelist {
            if current.has_network_target(target) {
                continue;
            }
            ensure_may_add(approved.network_whitelist.contains(target))?;
            let entry = target.entry.clone();
            granted = match &target.network_id {
                Some(network_id) => granted
                    .with_network_whitelist_entry_for_network_added(requested, network_id, entry)?,
                None => granted.with_network_whitelist_entry_added(requested, entry)?,
            };
        }
        Ok(granted)
    }
}

pub(crate) async fn grant_batch_permissions(
    tools: BridgeTools<'_>,
    ctx: BridgeContext<'_>,
    asked: AskedPermissions,
) -> anyhow::Result<AppUpdateResult> {
    let change = PermissionChange::add(asked, ctx.approved);
    match tools {
        BridgeTools::Desktop(tools) => {
            apply_grant(tools.app_handle, tools.host_state, &ctx.app.id(), change).await
        }
        #[cfg(test)]
        BridgeTools::Headless(state) => {
            Ok(mutate_granted_permissions(state, ctx.app, change).await??)
        }
    }
}

/// Adds what the app asked for and doesn't have, if the dialog the user approved showed it.
pub async fn grant_permissions(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    asked: AskedPermissions,
    approved: Option<&RustBridgeApprovalBody>,
) -> anyhow::Result<AppUpdateResult> {
    apply_grant(
        app_handle,
        apps_state,
        app_id,
        PermissionChange::add(asked, approved),
    )
    .await
}

pub async fn update_app_permissions_for_app(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app: &SharedSageApp,
    granted_permissions: &SageGrantedPermissions,
) -> anyhow::Result<()> {
    let change = PermissionChange::Set(granted_permissions.clone());
    apply_permission_change(app_handle, apps_state, app, change).await?;
    Ok(())
}

pub async fn grant_capability(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    capability: UserBridgeCapability,
    approved: Option<&RustBridgeApprovalBody>,
) -> anyhow::Result<GrantCapabilityOutcome> {
    let asked = AskedPermissions {
        capabilities: [capability].into(),
        ..AskedPermissions::default()
    };
    let update = grant_permissions(app_handle, apps_state, app_id, asked, approved).await?;

    Ok(GrantCapabilityOutcome::from_update(capability, &update))
}

pub async fn grant_network_whitelist_entry(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    target: PermissionGrantNetworkTarget,
    approved: Option<&RustBridgeApprovalBody>,
) -> anyhow::Result<GrantNetworkWhitelistOutcome> {
    let asked = AskedPermissions {
        network_whitelist: [target.clone()].into(),
        ..AskedPermissions::default()
    };
    let update = grant_permissions(app_handle, apps_state, app_id, asked, approved).await?;

    Ok(GrantNetworkWhitelistOutcome::from_update(
        target.network_id.as_deref(),
        &target.entry,
        &update,
    ))
}

async fn apply_grant(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    change: PermissionChange,
) -> anyhow::Result<AppUpdateResult> {
    // Release the stopped app’s operation lock before mutating it.
    let app = resolve_app(app_handle, app_id)
        .await
        .map_err(|_| anyhow::anyhow!("app not found"))?
        .clone_app_for_operation();
    apply_permission_change(app_handle, apps_state, &app, change).await
}

async fn apply_permission_change(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app: &SharedSageApp,
    change: PermissionChange,
) -> anyhow::Result<AppUpdateResult> {
    let app_id = app.id();

    let running_before = find_runtime_by_app_id_optional(apps_state, &app_id)
        .await
        .map(|runtime| {
            runtime.with_runtime(|record| {
                (
                    record.visibility() == SageAppRuntimeVisibility::Visible,
                    record
                        .app()
                        .with(|app| app.common().has_persistent_webview_storage()),
                )
            })
        });

    let previous_persistent_storage = running_before.map_or_else(
        || app.with(|sage_app| sage_app.common().has_persistent_webview_storage()),
        |(_, persistent)| persistent,
    );

    let update_result = mutate_granted_permissions(apps_state, app, change).await??;

    emit_granted_permissions_change(app_handle, &app_id, update_result.change()).await;

    let next_persistent_storage =
        app.with(|sage_app| sage_app.common().has_persistent_webview_storage());

    let persistent_storage_changed = previous_persistent_storage != next_persistent_storage;

    if persistent_storage_changed {
        if let Some((was_visible, _)) = running_before {
            kill_taskbar_runtime(
                app_handle,
                apps_state,
                &app_id,
                "persistent_webview_storage_permission_changed",
            )
            .await
            .map_err(|err| {
                anyhow::anyhow!(
                    "failed to kill app runtime after persistent storage permission change: {err}"
                )
            })?;

            start_user_app(
                app_handle,
                apps_state,
                CreateInstalledRuntimeArgs {
                    app_id,
                    focus: Some(was_visible),
                },
            )
            .await
            .map_err(|err| {
                anyhow::anyhow!(
                    "failed to reopen app runtime after persistent storage permission change: {err}"
                )
            })?;
        }

        return Ok(update_result);
    }

    if network_change_affects_current_network(app_handle, update_result.change()).await {
        reload_app_runtime(app_handle, apps_state, &app_id)
            .await
            .map_err(|err| {
                anyhow::anyhow!(
                    "failed to reload app runtime after relevant network permission change: {err}"
                )
            })?;
    }

    Ok(update_result)
}

async fn mutate_granted_permissions(
    apps_state: &AppsHostState,
    app: &SharedSageApp,
    change: PermissionChange,
) -> anyhow::Result<Result<AppUpdateResult, AccessRefused>> {
    let manager = AppMutationManager::new(apps_state);

    manager
        .mutate_shared_app(app, move |ctx| {
            Box::pin(async move {
                let common = ctx.draft().app().common();
                let previous = common.granted_permissions().clone();
                let granted = match change.apply(&previous, common.requested_permissions()) {
                    Ok(granted) => granted,
                    Err(err) => return err.downcast::<AccessRefused>().map(Err),
                };

                ctx.draft_mut()
                    .update_permissions(&granted)
                    .context("failed to update app permissions")?;

                let new = ctx.draft().app().common().granted_permissions().clone();

                let change = GrantedPermissionsChange::diff(&previous, &new);
                Ok(Ok(AppUpdateResult::new(change)))
            })
        })
        .await
        .map_err(anyhow::Error::msg)
}

async fn emit_granted_permissions_change(
    app_handle: &AppHandle,
    app_id: &str,
    change: &GrantedPermissionsChange,
) {
    let capability_change = change.capabilities();

    if !capability_change.is_empty() {
        let _ = emit_user_runtime_event_to_app_id(
            app_handle,
            app_id,
            GrantedCapabilitiesChangeEvent::from_change(capability_change),
        )
        .await;
    }

    let network_change = change.network_whitelist();

    if !network_change.is_empty() {
        let _ = emit_user_runtime_event_to_app_id(
            app_handle,
            app_id,
            GrantedNetworkWhitelistChangeEvent::from_change(network_change),
        )
        .await;
    }
}

async fn network_change_affects_current_network(
    app_handle: &AppHandle,
    change: &GrantedPermissionsChange,
) -> bool {
    if !change.network_whitelist().is_empty() {
        return true;
    }

    let app_state = app_handle.state::<AppState>();
    let network_id = {
        let state = app_state.read().await;
        state.config.network.default_network.clone()
    };

    !change
        .network_whitelist_by_network()
        .for_network(&network_id)
        .is_empty()
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::Path};

    use sage_auth::AccessLevel;
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::{
        AppsDb, BridgeRegistry, BridgeRegistryKind, FakeInstallSource, PendingAppApproval,
        RustBridgeResponse, SageApp, SageAppManifestFile, SageAppPackageManifest,
        SageAppPackageManifestParts, SageGrantedPermissionsInput, SageNetworkWhitelistEntry,
        SageRequestedCapabilities, SageRequestedNetworkPermissions, SageRequestedNetworkWhitelist,
        UserSageAppSource, bridge_request, dispatch_approved_method, insert_app_for_test,
        install_app_from_source_for_test, take_pending_approval, unix_timestamp_ms,
        write_pending_approval,
    };

    fn network_whitelist_entry(scheme: &str, host: &str) -> SageNetworkWhitelistEntry {
        SageNetworkWhitelistEntry::new(scheme, host).unwrap()
    }

    fn entries(
        values: impl IntoIterator<Item = SageNetworkWhitelistEntry>,
    ) -> Vec<SageNetworkWhitelistEntry> {
        values.into_iter().collect()
    }

    fn caps(values: impl IntoIterator<Item = UserBridgeCapability>) -> Vec<UserBridgeCapability> {
        values.into_iter().collect()
    }

    async fn sample_app(base: &Path, app_id: &str) -> SharedSageApp {
        sample_app_with_requested_permissions(base, app_id, sample_requested_permissions()).await
    }

    fn sample_requested_permissions() -> SageRequestedPermissions {
        SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::new(
                [network_whitelist_entry("https", "required.example.com")],
                [network_whitelist_entry("wss", "optional.example.com")],
                [],
            )
            .unwrap(),
            SageRequestedCapabilities::new(
                [],
                [
                    UserBridgeCapability::WalletSendXch,
                    UserBridgeCapability::StoragePersistentWebview,
                ],
            ),
        )
        .unwrap()
    }

    async fn sample_app_with_requested_permissions(
        base: &Path,
        app_id: &str,
        requested_permissions: SageRequestedPermissions,
    ) -> SharedSageApp {
        let (manifest_version, sage_version) = SageAppPackageManifestParts::v0_defaults();

        let manifest = SageAppPackageManifest::try_from(SageAppPackageManifestParts {
            manifest_version,
            name: "Test App".to_string(),
            icon: None,
            sage_version,
            version: "1.0.0".to_string(),
            permissions: requested_permissions,
            files: vec![SageAppManifestFile::new("index.html", "a".repeat(64), 4).unwrap()],
            entry: Some("index.html".to_string()),
            author: None,
            donation: None,
        })
        .unwrap();

        let granted = SageGrantedPermissionsInput::new([], [], BTreeMap::new());

        let installed = install_app_from_source_for_test(
            base,
            granted,
            FakeInstallSource {
                manifest,
                app_id: app_id.into(),
                source: UserSageAppSource::url("https://example.com/app/").unwrap(),
            },
        )
        .await
        .unwrap();

        SharedSageApp::new(installed.into_sage_app())
    }

    fn preview_granted_permissions_update(
        app: &SharedSageApp,
        granted_permissions: &SageGrantedPermissions,
    ) -> anyhow::Result<(AppUpdateResult, SageGrantedPermissions)> {
        app.try_with(|sage_app| {
            let previous = sage_app.common().granted_permissions().clone();

            let mut common = sage_app.common().clone_durable();

            common
                .update_permissions(granted_permissions)
                .context("failed to update app permissions")?;

            let new = common.granted_permissions().clone();

            Ok((
                AppUpdateResult::new(GrantedPermissionsChange::diff(&previous, &new)),
                new,
            ))
        })
    }

    #[tokio::test]
    async fn update_app_permissions_includes_required_network_entries() {
        let dir = tempdir().unwrap();
        let app = sample_app(dir.path(), "app-1").await;

        let granted = app
            .try_with(|app| {
                SageGrantedPermissions::new(
                    app.common().requested_permissions(),
                    [],
                    [],
                    BTreeMap::new(),
                )
            })
            .unwrap();

        let (update_result, normalized) =
            preview_granted_permissions_update(&app, &granted).unwrap();

        assert_eq!(
            entries(update_result.change().network_whitelist().full.clone()),
            [network_whitelist_entry("https", "required.example.com")]
        );

        assert_eq!(
            entries(normalized.network().whitelist_iter().cloned()),
            [network_whitelist_entry("https", "required.example.com")]
        );
    }

    #[tokio::test]
    async fn update_app_permissions_includes_required_network_specific_entries() {
        let dir = tempdir().unwrap();
        let requested_permissions = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::new(
                [],
                [],
                [(
                    "mainnet".to_string(),
                    SageRequestedNetworkWhitelist::new(
                        [network_whitelist_entry(
                            "https",
                            "mainnet-required.example.com",
                        )],
                        [network_whitelist_entry(
                            "wss",
                            "mainnet-optional.example.com",
                        )],
                    ),
                )],
            )
            .unwrap(),
            SageRequestedCapabilities::empty(),
        )
        .unwrap();
        let app =
            sample_app_with_requested_permissions(dir.path(), "app-network", requested_permissions)
                .await;

        let granted = app
            .try_with(|app| {
                SageGrantedPermissions::new(
                    app.common().requested_permissions(),
                    [],
                    [],
                    BTreeMap::new(),
                )
            })
            .unwrap();

        let (update_result, normalized) =
            preview_granted_permissions_update(&app, &granted).unwrap();

        assert_eq!(
            update_result
                .change()
                .network_whitelist_by_network()
                .for_network("mainnet")
                .full,
            [network_whitelist_entry(
                "https",
                "mainnet-required.example.com"
            )]
        );

        assert_eq!(
            normalized
                .network()
                .whitelist_by_network()
                .get("mainnet")
                .cloned()
                .unwrap_or_default(),
            [network_whitelist_entry(
                "https",
                "mainnet-required.example.com"
            )]
            .into_iter()
            .collect()
        );
    }

    /// An app that asked for sending and `site`, and the grant the user has made since.
    fn ask(
        now: &SageGrantedPermissionsInput,
        approved: AskedPermissions,
    ) -> (
        SageGrantedPermissions,
        anyhow::Result<SageGrantedPermissions>,
    ) {
        let requested = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::new([], [site()], []).unwrap(),
            SageRequestedCapabilities::new(
                [],
                [
                    UserBridgeCapability::WalletSendXch,
                    UserBridgeCapability::WalletSignMessage,
                    UserBridgeCapability::WalletGetSyncStatus,
                ],
            ),
        )
        .unwrap();
        let now = now.resolve(&requested).unwrap();
        let change = PermissionChange::Add {
            asked: send_and_site(),
            approved,
        };
        let result = change.apply(&now, &requested);
        (now, result)
    }

    fn site() -> SageNetworkWhitelistEntry {
        network_whitelist_entry("https", "example.com")
    }

    fn send_and_site() -> AskedPermissions {
        AskedPermissions {
            capabilities: [UserBridgeCapability::WalletSendXch].into(),
            network_whitelist: [PermissionGrantNetworkTarget {
                entry: site(),
                network_id: None,
            }]
            .into(),
        }
    }

    fn is_refused(result: anyhow::Result<SageGrantedPermissions>) -> bool {
        result.unwrap_err().is::<AccessRefused>()
    }

    #[test]
    fn an_approved_request_keeps_what_the_user_changed_meanwhile() {
        // The user added the sync status while the dialog was open. It must stay.
        let sync = UserBridgeCapability::WalletGetSyncStatus;
        let now = SageGrantedPermissionsInput::new([sync], [], BTreeMap::new());
        let granted = ask(&now, send_and_site()).1.unwrap();
        assert_eq!(
            caps(granted.capabilities().copied()),
            caps(BTreeSet::from([sync, UserBridgeCapability::WalletSendXch]))
        );
        assert_eq!(
            entries(granted.network().whitelist_iter().cloned()),
            [site()]
        );
    }

    #[test]
    fn a_request_never_brings_back_what_no_dialog_showed() {
        // The dialog asked for the website only, because the app could send when it asked.
        let approved = AskedPermissions {
            capabilities: BTreeSet::new(),
            ..send_and_site()
        };
        let send = [UserBridgeCapability::WalletSendXch];
        let still = SageGrantedPermissionsInput::new(send, [], BTreeMap::new());
        assert!(ask(&still, approved.clone()).1.is_ok());

        let removed = SageGrantedPermissionsInput::new([], [], BTreeMap::new());
        assert!(is_refused(ask(&removed, approved).1));

        // With everything granted there was no dialog at all.
        let removed = SageGrantedPermissionsInput::new(send, [], BTreeMap::new());
        assert!(is_refused(ask(&removed, AskedPermissions::default()).1));
        let all = SageGrantedPermissionsInput::new(send, [site()], BTreeMap::new());
        let (now, result) = ask(&all, AskedPermissions::default());
        assert_eq!(result.unwrap(), now);
    }

    #[test]
    fn a_level_picked_while_an_app_waits_wins() {
        let picked = SageGrantedPermissionsInput::at_level(AccessLevel::ReadOnly, []);
        assert!(is_refused(ask(&picked, send_and_site()).1));

        // With sending already allowed, the website alone is refused too.
        let send = [UserBridgeCapability::WalletSendXch];
        let picked = SageGrantedPermissionsInput::at_level(AccessLevel::Transact, send);
        assert!(is_refused(ask(&picked, send_and_site()).1));
    }

    /// An app that can send, asking for sending and `site` in one dialog.
    struct Asking {
        state: AppsHostState,
        app: SharedSageApp,
        approval_id: String,
        _dir: TempDir,
    }

    impl Asking {
        async fn new() -> Self {
            let dir = tempdir().unwrap();
            let requested = SageRequestedPermissions::new(
                SageRequestedNetworkPermissions::new([], [site()], []).unwrap(),
                SageRequestedCapabilities::new(
                    [UserBridgeCapability::AppRequestPermissionGrants],
                    [UserBridgeCapability::WalletSendXch],
                ),
            )
            .unwrap();
            let app = sample_app_with_requested_permissions(dir.path(), "app-1", requested).await;
            let db = AppsDb::initialize(dir.path()).await.unwrap();
            insert_app_for_test(&db, &app).await;
            let root = dir.path().to_path_buf();
            let state = AppsHostState::new(root.clone(), root, db);

            let send = [UserBridgeCapability::WalletSendXch];
            set(&state, &app, &send).await;

            let params = serde_json::json!({
                "capabilities": ["wallet.send_xch"],
                "networkWhitelist": [{ "entry": site() }],
            });
            let registry = BridgeRegistry::new(BridgeRegistryKind::User);
            let method = registry.get("app.requestPermissionGrants").unwrap();
            let ctx = BridgeContext {
                app: &app,
                approved: None,
            };
            let request = bridge_request(method.name(), &params);
            let approval = method
                .approval_request(ctx, &request)
                .unwrap()
                .expect("the website needs a dialog");
            let approval_id = write_pending_approval(
                &state.bridge,
                state.bridge.network_generation(),
                None,
                PendingAppApproval {
                    app_id: app.id(),
                    registry_kind: BridgeRegistryKind::User,
                    approval,
                    request,
                    call: None,
                    waiting_request: None,
                },
            )
            .await
            .unwrap();
            Self {
                state,
                app,
                approval_id,
                _dir: dir,
            }
        }

        async fn approve(&self) -> RustBridgeResponse {
            let pending = take_pending_approval(&self.state.bridge, &self.approval_id)
                .await
                .unwrap();
            let registry = BridgeRegistry::new(pending.data.registry_kind);
            let method = registry.get(&pending.data.request.method).unwrap();
            dispatch_approved_method(
                &self.app,
                BridgeTools::Headless(&self.state),
                method,
                pending,
                None,
                unix_timestamp_ms() as u64,
            )
            .await
        }

        async fn assert_denied(&self) {
            let RustBridgeResponse::Error(response) = self.approve().await else {
                panic!("stale approval succeeded")
            };
            assert_eq!(response.error.code, "permission_denied");
        }

        /// What a restart would load, which has to match what the running app has.
        async fn saved(&self) -> SageGrantedPermissions {
            let saved = self.state.db.get_user_app("app-1").await.unwrap().unwrap();
            let saved = saved.common().granted_permissions().clone();
            let now = self
                .app
                .with(|app| app.common().granted_permissions().clone());
            assert_eq!(saved, now);
            saved
        }
    }

    /// Saves the user's own choice of capabilities.
    async fn set(state: &AppsHostState, app: &SharedSageApp, to: &[UserBridgeCapability]) {
        let to = SageGrantedPermissionsInput::new(to.iter().copied(), [], BTreeMap::new());
        let to = app.with(|app| to.resolve(app.common().requested_permissions()));
        mutate_granted_permissions(state, app, PermissionChange::Set(to.unwrap()))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn an_approved_request_is_saved() {
        let asking = Asking::new().await;
        let RustBridgeResponse::Success(response) = asking.approve().await else {
            panic!("approval failed")
        };
        let result: serde_json::Value = serde_json::from_str(&response.result_json).unwrap();
        assert_eq!(result["granted"], true);
        let saved = asking.saved().await;
        assert!(saved.has_capability(UserBridgeCapability::WalletSendXch));
        assert_eq!(entries(saved.network().whitelist_iter().cloned()), [site()]);
    }

    #[tokio::test]
    async fn a_grant_removed_while_the_dialog_waits_stays_removed() {
        let asking = Asking::new().await;
        set(&asking.state, &asking.app, &[]).await;
        asking.assert_denied().await;
        // The website the dialog did show isn't added either.
        assert_eq!(asking.saved().await, SageGrantedPermissions::default());
    }

    #[tokio::test]
    async fn a_level_selected_while_the_dialog_waits_blocks_the_website() {
        let asking = Asking::new().await;
        let level = SageGrantedPermissionsInput::at_level(
            AccessLevel::Transact,
            [UserBridgeCapability::WalletSendXch],
        );
        let granted = asking
            .app
            .with(|app| level.resolve(app.common().requested_permissions()))
            .unwrap();
        mutate_granted_permissions(
            &asking.state,
            &asking.app,
            PermissionChange::Set(granted.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        asking.assert_denied().await;
        assert_eq!(asking.saved().await, granted);
    }

    #[tokio::test]
    async fn saving_a_level_keeps_it() {
        let dir = tempdir().unwrap();
        let app = sample_app(dir.path(), "app-1").await;
        let send = UserBridgeCapability::WalletSendXch;
        let granted = app
            .try_with(|app| {
                SageGrantedPermissionsInput::at_level(AccessLevel::Transact, [send])
                    .resolve(app.common().requested_permissions())
            })
            .unwrap();

        let (_, saved) = preview_granted_permissions_update(&app, &granted).unwrap();
        assert_eq!(saved.level(), Some(AccessLevel::Transact));
        assert!(saved.has_capability(send));
    }

    #[tokio::test]
    async fn grant_requested_capability_grants_optional_capability() {
        let dir = tempdir().unwrap();
        let app = sample_app(dir.path(), "app-1").await;

        let granted = app
            .try_with(|app| {
                app.common().granted_permissions().with_capability_added(
                    app.common().requested_permissions(),
                    UserBridgeCapability::WalletSendXch,
                )
            })
            .unwrap();

        let (update_result, normalized) =
            preview_granted_permissions_update(&app, &granted).unwrap();

        let outcome = GrantCapabilityOutcome::from_update(
            UserBridgeCapability::WalletSendXch,
            &update_result,
        );

        match outcome {
            GrantCapabilityOutcome::Granted { capability, change } => {
                assert_eq!(capability, UserBridgeCapability::WalletSendXch);
                assert_eq!(change.added, [UserBridgeCapability::WalletSendXch]);
                assert!(change.removed.is_empty());
                assert_eq!(change.full, [UserBridgeCapability::WalletSendXch]);
            }
            GrantCapabilityOutcome::AlreadyGranted { .. } => {
                panic!("expected capability to be newly granted");
            }
        }

        assert_eq!(
            caps(normalized.capabilities().copied()),
            [UserBridgeCapability::WalletSendXch]
        );
    }

    #[tokio::test]
    async fn grant_requested_capability_returns_already_granted_when_present() {
        let dir = tempdir().unwrap();
        let app = sample_app(dir.path(), "app-1").await;

        let granted = app
            .try_with(|app| {
                SageGrantedPermissions::new(
                    app.common().requested_permissions(),
                    [UserBridgeCapability::WalletSendXch],
                    [network_whitelist_entry("https", "required.example.com")],
                    BTreeMap::new(),
                )
            })
            .unwrap();

        let (_, normalized) = preview_granted_permissions_update(&app, &granted).unwrap();

        let same_granted = app
            .try_with(|app| {
                normalized.with_capability_added(
                    app.common().requested_permissions(),
                    UserBridgeCapability::WalletSendXch,
                )
            })
            .unwrap();

        let previous_app = SharedSageApp::new({
            let mut sage_app = app.with(SageApp::clone_for_rollback).unwrap();
            sage_app
                .common_mut()
                .update_permissions(&normalized)
                .unwrap();
            sage_app
        });

        let (update_result, _) =
            preview_granted_permissions_update(&previous_app, &same_granted).unwrap();

        let outcome = GrantCapabilityOutcome::from_update(
            UserBridgeCapability::WalletSendXch,
            &update_result,
        );

        match outcome {
            GrantCapabilityOutcome::AlreadyGranted {
                capability,
                full_granted_capabilities,
            } => {
                assert_eq!(capability, UserBridgeCapability::WalletSendXch);
                assert_eq!(
                    full_granted_capabilities,
                    [UserBridgeCapability::WalletSendXch]
                );
            }
            GrantCapabilityOutcome::Granted { .. } => {
                panic!("expected already-granted outcome");
            }
        }
    }

    #[tokio::test]
    async fn grant_requested_network_whitelist_entry_grants_optional_entry() {
        let dir = tempdir().unwrap();
        let app = sample_app(dir.path(), "app-1").await;

        let entry = network_whitelist_entry("WSS", "OPTIONAL.EXAMPLE.COM");

        let granted = app
            .try_with(|app| {
                app.common()
                    .granted_permissions()
                    .with_network_whitelist_entry_added(
                        app.common().requested_permissions(),
                        entry.clone(),
                    )
            })
            .unwrap();

        let (update_result, normalized) =
            preview_granted_permissions_update(&app, &granted).unwrap();

        let outcome = GrantNetworkWhitelistOutcome::from_update(None, &entry, &update_result);

        match outcome {
            GrantNetworkWhitelistOutcome::Granted { entry, change } => {
                assert_eq!(
                    entry,
                    network_whitelist_entry("wss", "optional.example.com")
                );
                assert_eq!(
                    change.added,
                    [
                        network_whitelist_entry("https", "required.example.com"),
                        network_whitelist_entry("wss", "optional.example.com"),
                    ]
                );
                assert!(change.removed.is_empty());
                assert_eq!(
                    change.full,
                    [
                        network_whitelist_entry("https", "required.example.com"),
                        network_whitelist_entry("wss", "optional.example.com"),
                    ]
                );
            }
            GrantNetworkWhitelistOutcome::AlreadyGranted { .. } => {
                panic!("expected network entry to be newly granted");
            }
        }

        assert_eq!(
            entries(normalized.network().whitelist_iter().cloned()),
            [
                network_whitelist_entry("https", "required.example.com"),
                network_whitelist_entry("wss", "optional.example.com"),
            ]
        );
    }

    #[tokio::test]
    async fn grant_requested_network_whitelist_entry_returns_already_granted_when_present() {
        let dir = tempdir().unwrap();
        let app = sample_app(dir.path(), "app-1").await;

        let granted = app
            .try_with(|app| {
                SageGrantedPermissions::new(
                    app.common().requested_permissions(),
                    [],
                    [network_whitelist_entry("https", "required.example.com")],
                    BTreeMap::new(),
                )
            })
            .unwrap();

        let (_, normalized) = preview_granted_permissions_update(&app, &granted).unwrap();

        let entry = network_whitelist_entry("https", "required.example.com");

        let same_granted = app
            .try_with(|app| {
                normalized.with_network_whitelist_entry_added(
                    app.common().requested_permissions(),
                    entry.clone(),
                )
            })
            .unwrap();

        let previous_app = SharedSageApp::new({
            let mut sage_app = app.with(SageApp::clone_for_rollback).unwrap();
            sage_app
                .common_mut()
                .update_permissions(&normalized)
                .unwrap();
            sage_app
        });

        let (update_result, _) =
            preview_granted_permissions_update(&previous_app, &same_granted).unwrap();

        let outcome = GrantNetworkWhitelistOutcome::from_update(None, &entry, &update_result);

        match outcome {
            GrantNetworkWhitelistOutcome::AlreadyGranted {
                entry,
                full_granted_network_whitelist,
            } => {
                assert_eq!(
                    entry,
                    network_whitelist_entry("https", "required.example.com")
                );
                assert_eq!(
                    full_granted_network_whitelist,
                    [network_whitelist_entry("https", "required.example.com")]
                );
            }
            GrantNetworkWhitelistOutcome::Granted { .. } => {
                panic!("expected already-granted outcome");
            }
        }
    }
}
