use anyhow::Context;
use tauri::{AppHandle, Manager, State};

use crate::{
    AppMutationManager, AppState, AppUpdateResult, AppsHostState, CreateInstalledRuntimeArgs,
    GrantCapabilityOutcome, GrantNetworkWhitelistOutcome, GrantedCapabilitiesChangeEvent,
    GrantedNetworkWhitelistChangeEvent, GrantedPermissionsChange, SageAppRuntimeVisibility,
    SageGrantedPermissions, SageNetworkWhitelistEntry, SharedSageApp, UserBridgeCapability,
    emit_user_runtime_event_to_app_id, find_runtime_by_app_id_optional, kill_taskbar_runtime,
    reload_app_runtime, resolve_app, start_user_app,
};

pub async fn grant_permissions(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    capabilities: &[UserBridgeCapability],
    network_whitelist: &[(Option<String>, SageNetworkWhitelistEntry)],
) -> anyhow::Result<AppUpdateResult> {
    let app = resolve_app_for_permission_update(app_handle, app_id).await?;

    let granted_permissions = app.try_with(|sage_app| {
        let requested = sage_app.common().requested_permissions();
        let mut granted = sage_app.common().granted_permissions().clone();

        for capability in capabilities {
            granted = granted.with_capability_added(requested, *capability)?;
        }

        for (network_id, entry) in network_whitelist {
            granted = match network_id {
                Some(network_id) => granted.with_network_whitelist_entry_for_network_added(
                    requested,
                    network_id,
                    entry.clone(),
                )?,
                None => granted.with_network_whitelist_entry_added(requested, entry.clone())?,
            };
        }

        Ok::<_, anyhow::Error>(granted)
    })?;

    apply_granted_permissions(app_handle, apps_state, &app, &granted_permissions, true).await
}

pub async fn update_app_permissions_for_app(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app: &SharedSageApp,
    granted_permissions: &SageGrantedPermissions,
) -> anyhow::Result<()> {
    apply_granted_permissions(app_handle, apps_state, app, granted_permissions, false).await?;
    Ok(())
}

pub async fn grant_capability(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    capability: UserBridgeCapability,
) -> anyhow::Result<GrantCapabilityOutcome> {
    let update = grant_capability_internal(app_handle, apps_state, app_id, capability).await?;

    Ok(GrantCapabilityOutcome::from_update(capability, &update))
}

pub async fn grant_network_whitelist_entry(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    network_id: Option<&str>,
    entry: &SageNetworkWhitelistEntry,
) -> anyhow::Result<GrantNetworkWhitelistOutcome> {
    let update =
        grant_network_whitelist_entry_internal(app_handle, apps_state, app_id, network_id, entry)
            .await?;

    Ok(GrantNetworkWhitelistOutcome::from_update(
        network_id, entry, &update,
    ))
}

async fn grant_capability_internal(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    capability: UserBridgeCapability,
) -> anyhow::Result<AppUpdateResult> {
    let app = resolve_app_for_permission_update(app_handle, app_id).await?;

    let granted_permissions = app.try_with(|sage_app| {
        sage_app
            .common()
            .granted_permissions()
            .with_capability_added(sage_app.common().requested_permissions(), capability)
    })?;

    apply_granted_permissions(app_handle, apps_state, &app, &granted_permissions, true).await
}

async fn grant_network_whitelist_entry_internal(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    network_id: Option<&str>,
    entry: &SageNetworkWhitelistEntry,
) -> anyhow::Result<AppUpdateResult> {
    let app = resolve_app_for_permission_update(app_handle, app_id).await?;

    let granted_permissions = app.try_with(|sage_app| match network_id {
        Some(network_id) => sage_app
            .common()
            .granted_permissions()
            .with_network_whitelist_entry_for_network_added(
                sage_app.common().requested_permissions(),
                network_id,
                entry.clone(),
            ),
        None => sage_app
            .common()
            .granted_permissions()
            .with_network_whitelist_entry_added(
                sage_app.common().requested_permissions(),
                entry.clone(),
            ),
    })?;

    apply_granted_permissions(app_handle, apps_state, &app, &granted_permissions, true).await
}

async fn resolve_app_for_permission_update(
    app_handle: &AppHandle,
    app_id: &str,
) -> anyhow::Result<SharedSageApp> {
    let resolved_app = resolve_app(app_handle, app_id)
        .await
        .map_err(|_| anyhow::anyhow!("app not found"))?;

    Ok(resolved_app.clone_app_for_operation())
}

async fn apply_granted_permissions(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app: &SharedSageApp,
    granted_permissions: &SageGrantedPermissions,
    asked_by_app: bool,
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

    let update_result = mutate_granted_permissions(
        app_handle,
        apps_state,
        app,
        granted_permissions.clone(),
        asked_by_app,
    )
    .await?;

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
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app: &SharedSageApp,
    granted_permissions: SageGrantedPermissions,
    asked_by_app: bool,
) -> anyhow::Result<AppUpdateResult> {
    let manager = AppMutationManager::new(app_handle, apps_state);

    manager
        .mutate_shared_app(app, move |ctx| {
            Box::pin(async move {
                let previous = ctx.draft().app().common().granted_permissions().clone();

                if asked_by_app {
                    ensure_app_may_change(&previous, &granted_permissions)?;
                }

                ctx.draft_mut()
                    .update_permissions(&granted_permissions)
                    .context("failed to update app permissions")?;

                let new = ctx.draft().app().common().granted_permissions().clone();

                Ok(AppUpdateResult::new(GrantedPermissionsChange::diff(
                    &previous, &new,
                )))
            })
        })
        .await
        .map_err(anyhow::Error::msg)
}

/// The user may have picked a level while the app's request waited.
fn ensure_app_may_change(
    current: &SageGrantedPermissions,
    new: &SageGrantedPermissions,
) -> anyhow::Result<()> {
    if new == current {
        return Ok(());
    }
    current.ensure_app_may_add()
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

    use tempfile::tempdir;

    use super::*;
    use crate::{
        FakeInstallSource, SageApp, SageAppManifestFile, SageAppPackageManifest,
        SageAppPackageManifestParts, SageGrantedPermissionsInput, SageRequestedCapabilities,
        SageRequestedNetworkPermissions, SageRequestedNetworkWhitelist, SageRequestedPermissions,
        UserSageAppSource, install_app_from_source_for_test,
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

    #[test]
    fn a_level_picked_while_an_app_waits_wins() {
        let requested = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::empty(),
            SageRequestedCapabilities::new([], [UserBridgeCapability::WalletSendXch]),
        )
        .unwrap();
        let custom = SageGrantedPermissionsInput::new([], [], BTreeMap::new());
        let custom = custom.resolve(&requested).unwrap();
        let asked = custom
            .with_capability_added(&requested, UserBridgeCapability::WalletSendXch)
            .unwrap();
        assert!(ensure_app_may_change(&custom, &asked).is_ok());

        let picked = SageGrantedPermissionsInput::at_level(sage_auth::AccessLevel::ReadOnly, []);
        let picked = picked.resolve(&requested).unwrap();
        assert!(ensure_app_may_change(&picked, &asked).is_err());
        assert!(ensure_app_may_change(&picked, &picked).is_ok());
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
