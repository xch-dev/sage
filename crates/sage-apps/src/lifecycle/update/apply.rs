use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::{fs, io};

use tauri::{AppHandle, Manager, State};

use crate::{
    AppMutationManager, AppsHostState, CreateInstalledRuntimeArgs, ResolvedApp, Result, SageApp,
    SageAppCompatibility, SageAppCompatibilityStatus, SageAppSnapshot, SageAppView,
    SageGrantedPermissions, SageGrantedPermissionsInput, SageRequestedPermissions, SharedSageApp,
    UserBridgeCapability, UserSageAppPendingUpdate, UserSageAppPendingUpdateDecisionView,
    check_app_update_inner, download_url_snapshot, emit_listed_apps_changed,
    emit_pending_update_changed, fetch_recoverable_app_update, find_active_taskbar_runtime,
    find_runtime_by_app_id_optional, fresh_snapshot_dir, get_sage_window, resolve_app,
    resolve_stopped_app, start_app_update_runtime, start_user_app, write_snapshot_manifest,
};

pub(crate) struct AppUpdateReview {
    pub sensitive_capabilities: BTreeSet<UserBridgeCapability>,
    pub additional_granted_permissions: SageGrantedPermissionsInput,
}

pub(crate) enum RecoverableAppUpdateOutcome {
    Applied(Box<SageAppView>),
    ReviewOpened,
    NotReady,
}

pub(crate) async fn apply_recoverable_app_update_inner(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    review: Option<AppUpdateReview>,
    expected_manifest_hash: Option<&str>,
    open_review_when_needed: bool,
) -> Result<RecoverableAppUpdateOutcome> {
    let _update_guard = apps_state
        .try_begin_app_update(app_id)
        .map_err(io::Error::other)?;

    let operation_lock = apps_state.operation_lock_for_app(app_id);
    let _operation_guard = operation_lock.lock().await;

    let Some((recoverable, preview)) = fetch_recoverable_app_update(apps_state, app_id).await?
    else {
        return Ok(RecoverableAppUpdateOutcome::NotReady);
    };

    let Some(manifest) = preview.full_manifest() else {
        if open_review_when_needed {
            open_update_runtime(
                app_handle,
                apps_state,
                app_id,
                None,
                "failed to open recovery update details",
            )
            .await;
            return Ok(RecoverableAppUpdateOutcome::ReviewOpened);
        }

        return Ok(RecoverableAppUpdateOutcome::NotReady);
    };

    let crate::UserSageAppSource::Url { app_url } = recoverable.source() else {
        return Ok(RecoverableAppUpdateOutcome::NotReady);
    };
    let pending = UserSageAppPendingUpdate::new(
        app_url.clone(),
        preview.manifest_hash().to_string(),
        manifest.clone(),
    );

    ensure_pending_update_matches_review(app_id, pending.manifest_hash(), expected_manifest_hash)?;

    let compatibility =
        SageAppCompatibility::for_app(app_handle, pending.manifest().sage_version());
    if review.is_none()
        && update_needs_review(
            recoverable.granted_permissions(),
            pending.manifest().permissions(),
            &compatibility,
        )
    {
        if open_review_when_needed {
            open_update_runtime(
                app_handle,
                apps_state,
                app_id,
                None,
                "failed to open recovery update review",
            )
            .await;

            return Ok(RecoverableAppUpdateOutcome::ReviewOpened);
        }

        return Ok(RecoverableAppUpdateOutcome::NotReady);
    }

    compatibility
        .ensure_installable()
        .map_err(io::Error::other)?;

    let granted_permissions = resolve_updated_permissions(
        recoverable.granted_permissions(),
        pending.manifest().permissions(),
        review,
    )
    .map_err(|err| io::Error::other(format!("invalid recovery update permissions: {err}")))?;

    let app_dir = PathBuf::from(recoverable.app_dir());
    let old_snapshot_dir = recoverable.active_snapshot_dir().to_string();
    let snapshot_dir = fresh_snapshot_dir(&app_dir);
    let mut snapshot_dir_cleanup = SnapshotDirCleanup(Some(snapshot_dir.clone()));

    let snapshot = download_url_snapshot(
        &snapshot_dir,
        pending.app_url(),
        pending.manifest(),
        pending.manifest_hash(),
    )
    .await
    .map_err(|err| io::Error::other(format!("failed to download recovery snapshot: {err}")))?;

    write_snapshot_manifest(&snapshot)
        .map_err(|err| io::Error::other(format!("failed to write recovery manifest: {err}")))?;

    let new_snapshot_dir = snapshot.snapshot_dir().to_string();
    let repaired = recoverable
        .repair(granted_permissions, snapshot)
        .map_err(|err| io::Error::other(format!("failed to rebuild app after update: {err}")))?;

    let mut tx = apps_state.db.begin_immediate().await.map_err(|err| {
        io::Error::other(format!(
            "failed to begin app recovery transaction for {app_id}: {err}"
        ))
    })?;

    if let Err(err) = tx.persist_user_app(&repaired).await {
        tx.rollback().await;
        return Err(
            io::Error::other(format!("failed to persist repaired app {app_id}: {err}")).into(),
        );
    }

    let reread = match tx.load_user_app(app_id).await {
        Ok(app) => app,
        Err(err) => {
            tx.rollback().await;
            return Err(
                io::Error::other(format!("failed to verify repaired app {app_id}: {err}")).into(),
            );
        }
    };

    tx.commit().await.map_err(|err| {
        io::Error::other(format!("failed to commit repaired app {app_id}: {err}"))
    })?;

    snapshot_dir_cleanup.preserve();

    if old_snapshot_dir != new_snapshot_dir {
        let _ = fs::remove_dir_all(old_snapshot_dir);
    }

    let shared = SharedSageApp::new(SageApp::User(reread));
    emit_pending_update_changed(app_handle, apps_state, &shared).await;
    emit_listed_apps_changed(app_handle, apps_state).await;

    Ok(RecoverableAppUpdateOutcome::Applied(Box::new(
        shared.into(),
    )))
}

pub(crate) async fn apply_app_update_inner(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    review: Option<AppUpdateReview>,
    expected_manifest_hash: &str,
) -> Result<SageAppView> {
    let _update_guard = apps_state
        .try_begin_app_update(app_id)
        .map_err(io::Error::other)?;

    let preflight = preflight_apply_app_update(app_handle, apps_state, app_id).await?;

    if preflight.should_open_review(app_id, expected_manifest_hash, review.as_ref())? {
        open_update_runtime(
            app_handle,
            apps_state,
            app_id,
            None,
            "failed to start app update review runtime",
        )
        .await;

        let resolved = resolve_app(app_handle, app_id).await.map_err(|err| {
            io::Error::other(format!("failed to read installed app {app_id}: {err}"))
        })?;

        return Ok(resolved.with_app(|app| app.into()));
    }

    apply_prepared_update(app_handle, apps_state, app_id, preflight, review).await
}

async fn apply_prepared_update(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    preflight: ApplyAppUpdatePreflight,
    review: Option<AppUpdateReview>,
) -> Result<SageAppView> {
    let mut reopen_after_update = ReopenAfterUpdate::default();

    let update_result = execute_app_update(
        app_handle,
        app_id,
        preflight,
        review,
        &mut reopen_after_update,
    )
    .await;

    if reopen_after_update.should_reopen
        && let Err(reopen_err) = start_user_app(
            app_handle,
            apps_state,
            CreateInstalledRuntimeArgs {
                app_id: app_id.to_string(),
                focus: Some(reopen_after_update.should_focus),
            },
        )
        .await
    {
        tracing::error!(
            error = %reopen_err,
            app_id = %app_id,
            focus = reopen_after_update.should_focus,
            "failed to reopen app runtime after update"
        );
    }

    let app = update_result?;
    emit_pending_update_changed(app_handle, apps_state, &app).await;
    emit_listed_apps_changed(app_handle, apps_state).await;

    Ok(app.into())
}

pub(crate) async fn try_auto_apply_pending_update(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
) -> Result<bool> {
    let _update_guard = apps_state
        .try_begin_app_update(app_id)
        .map_err(io::Error::other)?;
    let preflight = {
        let resolved = resolve_app(app_handle, app_id).await.map_err(|err| {
            io::Error::other(format!("failed to read installed app {app_id}: {err}"))
        })?;
        let ResolvedApp::Stopped(stopped) = resolved else {
            return Ok(false);
        };
        stopped.with_app(|app| {
            app.with(|app| {
                ApplyAppUpdatePreflight::automatic(app, &app_handle.package_info().version)
            })
        })
    };
    let Some(preflight) = preflight else {
        return Ok(false);
    };

    apply_prepared_update(app_handle, apps_state, app_id, preflight, None).await?;
    Ok(true)
}

fn ensure_pending_update_matches_review(
    app_id: &str,
    pending_manifest_hash: &str,
    expected_manifest_hash: Option<&str>,
) -> Result<()> {
    if let Some(expected) = expected_manifest_hash
        && pending_manifest_hash != expected
    {
        return Err(io::Error::other(format!(
            "pending update for {app_id} changed since it was reviewed; re-check the update before applying"
        ))
        .into());
    }

    Ok(())
}

async fn execute_app_update(
    app_handle: &AppHandle,
    app_id: &str,
    preflight: ApplyAppUpdatePreflight,
    review: Option<AppUpdateReview>,
    reopen_after_update: &mut ReopenAfterUpdate,
) -> Result<SharedSageApp> {
    let apps_state: State<'_, AppsHostState> = app_handle.state();

    // Use the same grants that determined whether review was required. A new grant
    // after preflight must fail the comparison at commit, never carry over silently.
    let pending = &preflight.pending;
    let granted_permissions = resolve_updated_permissions(
        &preflight.granted_permissions,
        pending.manifest().permissions(),
        review,
    )
    .map_err(|err| io::Error::other(format!("invalid update permissions: {err}")))?;

    let snapshot_dir = fresh_snapshot_dir(&preflight.app_dir);
    let mut snapshot_dir_cleanup = SnapshotDirCleanup(Some(snapshot_dir.clone()));

    let snapshot = download_url_snapshot(
        &snapshot_dir,
        pending.app_url(),
        pending.manifest(),
        pending.manifest_hash(),
    )
    .await;

    if snapshot.is_err()
        && let Err(err) = check_app_update_inner(app_handle, &apps_state, app_id).await
    {
        tracing::warn!(error = %err, app_id = %app_id, "failed to refresh app update");
    }

    let snapshot = snapshot.map_err(|err| {
        io::Error::other(format!(
            "The update files could not be downloaded. Sage left the installed app unchanged: {err}"
        ))
    })?;

    write_snapshot_manifest(&snapshot).map_err(|err| {
        io::Error::other(format!("failed to write update snapshot manifest: {err}"))
    })?;

    let new_snapshot_dir = snapshot.snapshot_dir().to_string();

    *reopen_after_update = ReopenAfterUpdate::capture(app_handle, &apps_state, app_id).await?;

    let resolved = resolve_stopped_app(app_handle, app_id)
        .await
        .map_err(|err| {
            io::Error::other(format!(
                "failed to stop app {app_id} after preparing its update: {err}"
            ))
        })?;

    let (app, operation_guard) = resolved.into_app_and_guard();

    let manager = AppMutationManager::new(app_handle, &apps_state);
    let old_snapshot_dir = manager
        .mutate_shared_app(&app, move |ctx| {
            Box::pin(async move {
                preflight.apply(ctx.draft_mut().app_mut(), granted_permissions, snapshot)
            })
        })
        .await
        .map_err(io::Error::other)?;

    snapshot_dir_cleanup.preserve();

    if old_snapshot_dir != new_snapshot_dir {
        let _ = fs::remove_dir_all(old_snapshot_dir);
    }

    drop(operation_guard);

    Ok(app)
}

struct SnapshotDirCleanup(Option<PathBuf>);

impl SnapshotDirCleanup {
    fn preserve(&mut self) {
        self.0 = None;
    }
}

impl Drop for SnapshotDirCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn resolve_updated_permissions(
    active_grants: &SageGrantedPermissions,
    requested: &SageRequestedPermissions,
    review: Option<AppUpdateReview>,
) -> anyhow::Result<SageGrantedPermissions> {
    let retained = SageGrantedPermissionsInput::from((active_grants, requested));
    let granted = if let Some(review) = review {
        if !active_grants
            .sensitive_capabilities()
            .eq(review.sensitive_capabilities)
        {
            anyhow::bail!(
                "Sensitive permissions changed since this update was reviewed. Review the latest permissions before applying."
            );
        }
        retained.with_additional(review.additional_granted_permissions)
    } else {
        retained
    };

    granted.resolve(requested)
}

fn update_needs_review(
    active_grants: &SageGrantedPermissions,
    requested: &SageRequestedPermissions,
    compatibility: &SageAppCompatibility,
) -> bool {
    !matches!(
        compatibility.status(),
        SageAppCompatibilityStatus::Compatible
    ) || UserSageAppPendingUpdateDecisionView::from_pending_update(active_grants, requested)
        .is_review()
}

async fn open_update_runtime(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
    issue: Option<String>,
    error_message: &'static str,
) {
    let mut query = BTreeMap::new();
    query.insert("appId".to_string(), app_id.to_string());

    if let Some(issue) = issue {
        query.insert("issue".to_string(), issue);
    }

    let _ = start_app_update_runtime(app_handle, apps_state, app_id.to_string(), query)
        .await
        .map_err(|err| {
            tracing::error!(
                error = %err,
                app_id = %app_id,
                "{error_message}"
            );
            err
        });
}

struct ApplyAppUpdatePreflight {
    pending: UserSageAppPendingUpdate,
    granted_permissions: SageGrantedPermissions,
    app_dir: PathBuf,
    old_snapshot_dir: String,
    compatibility: SageAppCompatibility,
}

impl ApplyAppUpdatePreflight {
    fn should_open_review(
        &self,
        app_id: &str,
        expected_manifest_hash: &str,
        review: Option<&AppUpdateReview>,
    ) -> Result<bool> {
        ensure_pending_update_matches_review(
            app_id,
            self.pending.manifest_hash(),
            Some(expected_manifest_hash),
        )?;
        if review.is_none() {
            return Ok(self.needs_review());
        }

        // A submitted review must report failures back to the open dialog.
        self.compatibility
            .ensure_installable()
            .map_err(io::Error::other)?;
        Ok(false)
    }

    fn automatic(app: &SageApp, current_version: &semver::Version) -> Option<Self> {
        Self::capture(app, current_version).filter(|update| !update.needs_review())
    }

    fn needs_review(&self) -> bool {
        update_needs_review(
            &self.granted_permissions,
            self.pending.manifest().permissions(),
            &self.compatibility,
        )
    }

    fn capture(app: &SageApp, current_version: &semver::Version) -> Option<Self> {
        let pending = app.as_user()?.pending_update()?;
        Some(Self {
            pending: pending.clone(),
            granted_permissions: app.granted_permissions().clone(),
            app_dir: app.app_path(),
            old_snapshot_dir: app.active_snapshot().snapshot_dir().to_string(),
            compatibility: SageAppCompatibility::evaluate(
                current_version,
                pending.manifest().sage_version(),
            ),
        })
    }

    fn apply(
        self,
        app: &mut SageApp,
        granted_permissions: SageGrantedPermissions,
        snapshot: SageAppSnapshot,
    ) -> anyhow::Result<String> {
        let current_manifest_hash = app
            .as_user()
            .and_then(|user| user.pending_update())
            .map(UserSageAppPendingUpdate::manifest_hash);
        if current_manifest_hash != Some(self.pending.manifest_hash()) {
            anyhow::bail!("a newer update became available; try updating again");
        }
        if app.granted_permissions() != &self.granted_permissions {
            anyhow::bail!(
                "app permissions changed while the update was being prepared; try updating again"
            );
        }

        app.apply_update(&self.pending, granted_permissions, snapshot)?;
        Ok(self.old_snapshot_dir)
    }
}

async fn preflight_apply_app_update(
    app_handle: &AppHandle,
    apps_state: &State<'_, AppsHostState>,
    app_id: &str,
) -> Result<ApplyAppUpdatePreflight> {
    let resolved = resolve_app(app_handle, app_id)
        .await
        .map_err(|err| io::Error::other(format!("failed to read installed app {app_id}: {err}")))?;

    let preflight = resolved.with_app(|app| {
        app.with(|app| ApplyAppUpdatePreflight::capture(app, &app_handle.package_info().version))
    });

    let Some(preflight) = preflight else {
        let app = resolved.clone_app_for_operation();
        emit_pending_update_changed(app_handle, apps_state, &app).await;
        return Err(io::Error::other(format!("app {app_id} has no pending update")).into());
    };
    Ok(preflight)
}

#[derive(Debug, Clone, Copy, Default)]
struct ReopenAfterUpdate {
    should_reopen: bool,
    should_focus: bool,
}

impl ReopenAfterUpdate {
    async fn capture(
        app_handle: &AppHandle,
        apps_state: &State<'_, AppsHostState>,
        app_id: &str,
    ) -> anyhow::Result<Self> {
        let should_reopen = find_runtime_by_app_id_optional(apps_state, app_id)
            .await
            .is_some();

        if !should_reopen {
            return Ok(Self {
                should_reopen: false,
                should_focus: false,
            });
        }

        let sage_window = get_sage_window(app_handle).map_err(|err| anyhow::anyhow!(err))?;
        let active_taskbar_runtime =
            find_active_taskbar_runtime(apps_state, sage_window.label()).await;
        let should_focus = active_taskbar_runtime.is_some_and(|runtime| runtime.app_id() == app_id);

        Ok(Self {
            should_reopen: true,
            should_focus,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use semver::Version;
    use tempfile::tempdir;

    use super::{
        SnapshotDirCleanup, ensure_pending_update_matches_review, resolve_updated_permissions,
        update_needs_review,
    };
    use crate::{
        SageAppCompatibility, SageAppManifestSageVersion, SageGrantedPermissions,
        SageGrantedPermissionsInput, SageRequestedCapabilities, SageRequestedNetworkPermissions,
        SageRequestedPermissions, UserBridgeCapability,
    };

    #[test]
    fn reviewed_manifest_hash_must_match_pending_update() {
        ensure_pending_update_matches_review("app.test", "current", None).unwrap();
        ensure_pending_update_matches_review("app.test", "current", Some("current")).unwrap();

        let err = ensure_pending_update_matches_review("app.test", "current", Some("reviewed"))
            .expect_err("a stale review must not authorize a different pending update");

        assert!(
            err.to_string().contains("changed since it was reviewed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn review_must_match_sensitive_grants_even_when_the_manifest_is_unchanged() {
        use UserBridgeCapability::WalletGetSecretKey;

        let requested = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::empty(),
            SageRequestedCapabilities::new([], [WalletGetSecretKey]),
        )
        .unwrap();
        let empty = SageGrantedPermissions::default();
        let with_key = empty
            .with_capability_added(&requested, WalletGetSecretKey)
            .unwrap();
        let resolve = |active: &SageGrantedPermissions, reviewed: &SageGrantedPermissions| {
            resolve_updated_permissions(
                active,
                &requested,
                Some(super::AppUpdateReview {
                    sensitive_capabilities: reviewed.sensitive_capabilities().collect(),
                    additional_granted_permissions: SageGrantedPermissionsInput::default(),
                }),
            )
        };

        assert!(resolve(&with_key, &empty).is_err());
        assert!(resolve(&empty, &with_key).is_err());
        assert_eq!(resolve(&with_key, &with_key).unwrap(), with_key);
    }

    async fn app_with_pending_update(
        root: &std::path::Path,
    ) -> anyhow::Result<(crate::SageApp, crate::SageAppSnapshot)> {
        use crate::{
            FakeInstallSource, SageAppPackageManifest, SageAppSnapshot, SageAppUrl,
            UserSageAppPendingUpdate, UserSageAppSource, install_app_from_source_for_test,
        };

        let url = "https://example.com/app/";
        let manifest: SageAppPackageManifest = serde_json::from_value(serde_json::json!({
            "name": "Test app", "version": "1.0.0", "sageVersion": { "min": "0.14.0" },
            "permissions": { "capabilities": { "optional": ["wallet.get_secret_key"] } },
            "files": [{ "path": "index.html", "sha256": "a".repeat(64), "size": 1 }],
            "entry": "index.html",
        }))?;
        let mut app = install_app_from_source_for_test(
            root,
            SageGrantedPermissionsInput::default(),
            FakeInstallSource {
                manifest: manifest.clone(),
                app_id: "app.test".into(),
                source: UserSageAppSource::url(url)?,
            },
        )
        .await?
        .into_sage_app();
        let snapshot = SageAppSnapshot::new(
            "new-hash",
            app.active_snapshot().snapshot_dir(),
            manifest.clone(),
        )?;
        app.set_pending_update(Some(UserSageAppPendingUpdate::new(
            SageAppUrl::parse(url)?,
            "new-hash".into(),
            manifest,
        )))?;

        Ok((app, snapshot))
    }

    #[tokio::test]
    async fn changing_key_access_refreshes_pending_status_for_the_same_manifest()
    -> anyhow::Result<()> {
        use crate::{PendingUpdateChangedEvent, PendingUpdateStatusView};
        let root = tempdir()?;
        let (mut app, _) = app_with_pending_update(root.path()).await?;
        let version = Version::new(0, 14, 0);
        let status = |app: &crate::SageApp| {
            PendingUpdateChangedEvent::after_permission_change(app, &version)
                .map(|event| event.status)
        };
        let original = app.granted_permissions().clone();
        let with_key = original.with_capability_added(
            app.requested_permissions(),
            UserBridgeCapability::WalletGetSecretKey,
        )?;
        app.common_mut().update_permissions(&with_key)?;
        assert!(
            matches!(status(&app), Some(PendingUpdateStatusView::RequiresReview {manifest_hash}) if manifest_hash == "new-hash")
        );
        app.common_mut().update_permissions(&original)?;
        assert!(
            matches!(status(&app), Some(PendingUpdateStatusView::ReadyToApply {manifest_hash}) if manifest_hash == "new-hash")
        );
        app.set_pending_update(None)?;
        assert!(status(&app).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn granting_a_key_during_download_leaves_the_update_pending() -> anyhow::Result<()> {
        let root = tempdir()?;
        let (mut app, snapshot) = app_with_pending_update(root.path()).await?;
        let version = Version::new(0, 14, 0);
        let preflight = super::ApplyAppUpdatePreflight::automatic(&app, &version).unwrap();
        let grants = resolve_updated_permissions(
            &preflight.granted_permissions,
            preflight.pending.manifest().permissions(),
            None,
        )?;
        let mut unchanged = app.clone_for_rollback()?;
        super::ApplyAppUpdatePreflight::automatic(&unchanged, &version)
            .unwrap()
            .apply(&mut unchanged, grants.clone(), snapshot.clone())?;
        assert_eq!(unchanged.active_snapshot().manifest_hash(), "new-hash");
        assert!(unchanged.as_user().unwrap().pending_update().is_none());

        let with_key = app.granted_permissions().with_capability_added(
            app.requested_permissions(),
            UserBridgeCapability::WalletGetSecretKey,
        )?;
        app.common_mut().update_permissions(&with_key)?;
        assert!(super::ApplyAppUpdatePreflight::automatic(&app, &version).is_none());
        let error = preflight.apply(&mut app, grants, snapshot).unwrap_err();
        assert!(error.to_string().contains("permissions changed"));
        assert_eq!(app.active_snapshot().manifest_hash(), "fake-hash");
        assert_eq!(app.granted_permissions(), &with_key);
        assert_eq!(
            app.as_user()
                .unwrap()
                .pending_update()
                .unwrap()
                .manifest_hash(),
            "new-hash"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_incompatible_update_cannot_acknowledge_a_submitted_review() -> anyhow::Result<()> {
        let root = tempdir()?;
        let (app, _) = app_with_pending_update(root.path()).await?;
        let preflight =
            super::ApplyAppUpdatePreflight::capture(&app, &Version::new(0, 13, 0)).unwrap();
        let review = super::AppUpdateReview {
            sensitive_capabilities: BTreeSet::new(),
            additional_granted_permissions: SageGrantedPermissionsInput::default(),
        };
        assert!(preflight.should_open_review(app.id(), "new-hash", None)?);
        let stale = preflight
            .should_open_review(app.id(), "old-hash", Some(&review))
            .unwrap_err();
        assert!(stale.to_string().contains("changed since it was reviewed"));
        let incompatible = preflight
            .should_open_review(app.id(), "new-hash", Some(&review))
            .unwrap_err();
        assert!(incompatible.to_string().contains("requires Sage"));
        Ok(())
    }

    #[tokio::test]
    async fn a_newer_pending_manifest_is_preserved_during_download() -> anyhow::Result<()> {
        let root = tempdir()?;
        let (mut app, snapshot) = app_with_pending_update(root.path()).await?;
        let preflight =
            super::ApplyAppUpdatePreflight::automatic(&app, &Version::new(0, 14, 0)).unwrap();
        app.set_pending_update(Some(crate::UserSageAppPendingUpdate::new(
            preflight.pending.app_url().clone(),
            "newer-hash".into(),
            preflight.pending.manifest().clone(),
        )))?;
        let grants = app.granted_permissions().clone();
        let err = preflight.apply(&mut app, grants, snapshot).unwrap_err();
        assert!(err.to_string().contains("newer update"));
        assert_eq!(app.active_snapshot().manifest_hash(), "fake-hash");
        assert_eq!(
            app.as_user()
                .unwrap()
                .pending_update()
                .unwrap()
                .manifest_hash(),
            "newer-hash"
        );
        Ok(())
    }

    #[test]
    fn snapshot_directory_is_removed_unless_preserved() {
        let root = tempdir().unwrap();

        for (name, preserve) in [("removed", false), ("preserved", true)] {
            let path = root.path().join(name);
            std::fs::create_dir_all(&path).unwrap();

            let mut cleanup = SnapshotDirCleanup(Some(path.clone()));
            if preserve {
                cleanup.preserve();
            }
            drop(cleanup);

            assert_eq!(path.exists(), preserve);
        }
    }

    #[test]
    fn updated_permissions_retain_only_still_requested_grants_and_add_reviewed_grants() {
        let old_requested = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::empty(),
            SageRequestedCapabilities::new([], [UserBridgeCapability::StoragePersistentWebview]),
        )
        .unwrap();
        let active_grants = SageGrantedPermissions::new(
            &old_requested,
            [UserBridgeCapability::StoragePersistentWebview],
            [],
            BTreeMap::new(),
        )
        .unwrap();

        let pending_requested = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::empty(),
            SageRequestedCapabilities::new([], [UserBridgeCapability::WalletSendXch]),
        )
        .unwrap();
        let additional = SageGrantedPermissionsInput::new(
            [UserBridgeCapability::WalletSendXch],
            [],
            BTreeMap::new(),
        );

        let resolved = resolve_updated_permissions(
            &active_grants,
            &pending_requested,
            Some(super::AppUpdateReview {
                sensitive_capabilities: BTreeSet::new(),
                additional_granted_permissions: additional,
            }),
        )
        .unwrap();

        assert!(resolved.has_capability(UserBridgeCapability::WalletSendXch));
        assert!(!resolved.has_capability(UserBridgeCapability::StoragePersistentWebview));
    }

    #[test]
    fn automatic_updates_and_recovery_require_compatibility_and_no_permission_review() {
        let grants = SageGrantedPermissions::default();
        let empty = SageRequestedPermissions::empty();
        let compatible = SageAppCompatibility::evaluate(
            &Version::parse("0.13.1").unwrap(),
            &SageAppManifestSageVersion {
                min: "0.12.0".to_string(),
                tested_max: Some("0.13.1".to_string()),
            },
        );
        let untested = SageAppCompatibility::evaluate(
            &Version::parse("999.999.999").unwrap(),
            &SageAppManifestSageVersion {
                min: "0.12.0".to_string(),
                tested_max: Some("0.13.1".to_string()),
            },
        );

        assert!(!update_needs_review(&grants, &empty, &compatible));
        assert!(update_needs_review(&grants, &empty, &untested));

        let required = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::empty(),
            SageRequestedCapabilities::new([UserBridgeCapability::StoragePersistentWebview], []),
        )
        .unwrap();
        assert!(update_needs_review(&grants, &required, &compatible));
    }

    #[test]
    fn reviewed_update_only_keeps_sensitive_grants_requested_by_the_new_version() {
        use UserBridgeCapability::{WalletGetSecretKey, WalletSendXchAutoSubmit};

        let requested = SageRequestedPermissions::new(
            SageRequestedNetworkPermissions::empty(),
            SageRequestedCapabilities::new([], [WalletGetSecretKey]),
        )
        .unwrap();
        let compatible = SageAppCompatibility::evaluate(
            &Version::parse("0.14.0").unwrap(),
            &SageAppManifestSageVersion {
                min: "0.14.0".to_string(),
                tested_max: None,
            },
        );
        for capability in [WalletGetSecretKey, WalletSendXchAutoSubmit] {
            let grants =
                SageGrantedPermissions::new(&requested, [capability], [], BTreeMap::new()).unwrap();
            assert!(update_needs_review(&grants, &requested, &compatible));
            assert!(update_needs_review(
                &grants,
                &SageRequestedPermissions::empty(),
                &compatible
            ));

            let approved = resolve_updated_permissions(
                &grants,
                &requested,
                Some(super::AppUpdateReview {
                    sensitive_capabilities: [capability].into(),
                    additional_granted_permissions: SageGrantedPermissionsInput::default(),
                }),
            )
            .unwrap();
            assert_eq!(
                approved.has_capability(WalletGetSecretKey),
                capability == WalletGetSecretKey
            );
            assert!(!approved.has_capability(WalletSendXchAutoSubmit));
        }
    }
}
