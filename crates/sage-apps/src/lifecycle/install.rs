mod commands;
mod url;
mod zip;

pub use commands::*;

pub(crate) use url::*;
pub(crate) use zip::*;

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result as AnyResult};
use async_trait::async_trait;
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

use crate::{
    AppsHostState, RUNTIME_ID_PREFIX, SANDBOX_TEST_ID_PREFIX, SageAppCommon, SageAppCompatibility,
    SageAppIdentity, SageAppPackageManifest, SageAppSnapshot, SageAppStorage, SageAppWalletScope,
    SageGrantedPermissionsInput, UserSageApp, UserSageAppSource, allocate_new_storage, apps_root,
    builtin_system_app_spec, emit_listed_apps_changed, fresh_snapshot_dir, write_snapshot_manifest,
};

#[async_trait]
pub trait AppInstallSource {
    type PreparedArtifact: Send + Sync;

    async fn prepare(&self) -> AnyResult<Self::PreparedArtifact>;

    fn manifest<'a>(&self, prepared: &'a Self::PreparedArtifact) -> &'a SageAppPackageManifest;

    fn source(&self, prepared: &Self::PreparedArtifact) -> UserSageAppSource;

    fn resolve_target(
        &self,
        root: &Path,
        base_path: &Path,
        prepared: &Self::PreparedArtifact,
    ) -> AnyResult<(String, PathBuf)>;

    async fn create_snapshot(
        &self,
        snapshot_dir: &Path,
        prepared: &Self::PreparedArtifact,
    ) -> AnyResult<SageAppSnapshot>;
}

#[derive(Debug)]
struct ResolvedInstallTarget {
    app_id: String,
    app_dir: PathBuf,
    origin_id: String,
    storage: SageAppStorage,
}

struct InstallAppDirGuard {
    app_dir: PathBuf,
    keep: bool,
}

impl InstallAppDirGuard {
    fn new(app_dir: PathBuf) -> Self {
        Self {
            app_dir,
            keep: false,
        }
    }

    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for InstallAppDirGuard {
    fn drop(&mut self) {
        if self.keep {
            return;
        }

        if let Err(err) = remove_app_path_if_present(&self.app_dir) {
            tracing::error!(
                app_dir = %self.app_dir.display(),
                error = %err,
                "failed to clean up app directory after unsuccessful install"
            );
        }
    }
}

pub async fn install_app_from_source<S>(
    app: &AppHandle,
    host_state: &State<'_, AppsHostState>,
    base_path: &Path,
    granted_permissions_input: SageGrantedPermissionsInput,
    wallet_scope: SageAppWalletScope,
    source: S,
) -> AnyResult<UserSageApp>
where
    S: AppInstallSource + Send + Sync,
{
    let install_result = install_app_from_source_inner(
        app,
        host_state,
        base_path,
        granted_permissions_input,
        wallet_scope,
        source,
    )
    .await;

    let host_state: State<'_, AppsHostState> = app.state();
    emit_listed_apps_changed(app, &host_state).await;

    install_result
}

async fn install_app_from_source_inner<S>(
    app: &AppHandle,
    host_state: &State<'_, AppsHostState>,
    base_path: &Path,
    granted_permissions_input: SageGrantedPermissionsInput,
    wallet_scope: SageAppWalletScope,
    source: S,
) -> AnyResult<UserSageApp>
where
    S: AppInstallSource + Send + Sync,
{
    let root = apps_root(base_path);
    fs::create_dir_all(&root)?;

    let prepared_artifact = source.prepare().await?;

    SageAppCompatibility::for_app(app, source.manifest(&prepared_artifact).sage_version())
        .ensure_installable()?;

    let (app_id, app_dir) = source.resolve_target(&root, base_path, &prepared_artifact)?;
    ensure_installable_app_id(&app_id)?;

    let operation_lock = host_state.inner().operation_lock_for_app(&app_id);
    let _operation_guard = operation_lock.lock_owned().await;

    if host_state.db.app_exists(&app_id).await? {
        anyhow::bail!("App is already installed");
    }

    let registered_storage = allocate_new_storage(app, host_state).await?;
    let origin_id = fresh_origin_id(&app_id);

    let target = ResolvedInstallTarget {
        app_id: app_id.clone(),
        app_dir,
        origin_id: origin_id.clone(),
        storage: registered_storage.storage.clone(),
    };

    let mut app_dir_guard = prepare_install_app_dir(&target.app_dir)?;

    let installed = materialize_installed_app(
        source,
        prepared_artifact,
        target,
        granted_permissions_input,
        wallet_scope,
    )
    .await?;

    let mut tx = host_state.db.begin_immediate().await?;

    let origin_row_id = tx
        .register_origin(&origin_id, registered_storage.storage_id)
        .await?;

    tx.insert_user_app(&installed, registered_storage.storage_id, origin_row_id)
        .await?;

    let reread = tx.load_user_app(&app_id).await?;

    let expected = serde_json::to_value(&installed)?;
    let actual = serde_json::to_value(&reread)?;

    if expected != actual {
        tx.rollback().await;
        anyhow::bail!("installed app DB round-trip mismatch");
    }

    tx.commit().await?;
    app_dir_guard.keep();

    Ok(installed)
}

async fn materialize_installed_app<S>(
    source: S,
    prepared_artifact: S::PreparedArtifact,
    target: ResolvedInstallTarget,
    granted_permissions_input: SageGrantedPermissionsInput,
    wallet_scope: SageAppWalletScope,
) -> AnyResult<UserSageApp>
where
    S: AppInstallSource + Send + Sync,
{
    let manifest = source.manifest(&prepared_artifact);
    let app_source = source.source(&prepared_artifact);
    crate::validate_network_permissions_for_source(manifest.permissions(), &app_source)?;

    let snapshot_dir = fresh_snapshot_dir(&target.app_dir);
    fs::create_dir_all(&snapshot_dir)?;

    let snapshot = source
        .create_snapshot(&snapshot_dir, &prepared_artifact)
        .await?;

    write_snapshot_manifest(&snapshot)?;

    let granted_permissions = granted_permissions_input.resolve(manifest.permissions())?;

    let common = SageAppCommon::new(
        SageAppIdentity::new(
            target.app_id,
            target.origin_id,
            target.app_dir.to_string_lossy().to_string(),
        )?,
        granted_permissions,
        target.storage,
        snapshot,
        wallet_scope,
    )?;

    Ok(UserSageApp::new_installed(common, app_source))
}

#[cfg(test)]
pub(crate) async fn install_app_from_source_for_test<S>(
    base_path: &Path,
    granted_permissions_input: SageGrantedPermissionsInput,
    source: S,
) -> AnyResult<UserSageApp>
where
    S: AppInstallSource + Send + Sync,
{
    let root = apps_root(base_path);
    fs::create_dir_all(&root)?;

    let prepared_artifact = source.prepare().await?;

    let (app_id, app_dir) = source.resolve_target(&root, base_path, &prepared_artifact)?;

    let mut app_dir_guard = prepare_install_app_dir(&app_dir)?;

    let installed = materialize_installed_app(
        source,
        prepared_artifact,
        ResolvedInstallTarget {
            app_id: app_id.clone(),
            app_dir,
            origin_id: fresh_origin_id(&app_id),
            storage: SageAppStorage::Unmanaged,
        },
        granted_permissions_input,
        SageAppWalletScope::AllWallets,
    )
    .await?;
    app_dir_guard.keep();

    Ok(installed)
}

/// Saves an installed app, as installing it does.
#[cfg(test)]
pub(crate) async fn insert_app_for_test(db: &crate::AppsDb, app: &crate::SharedSageApp) {
    let app = app.with(crate::SageApp::clone_for_rollback).unwrap();
    let app = app.as_user().unwrap();
    let common = app.common();
    let storage_id = db.register_storage(common.storage()).await.unwrap();
    let mut tx = db.begin_immediate().await.unwrap();
    let origin_id = tx.register_origin(common.origin_id(), storage_id).await;
    tx.insert_user_app(app, storage_id, origin_id.unwrap())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

pub fn fresh_origin_id(app_id: &str) -> String {
    format!("{}.{}", Uuid::new_v4(), app_id)
}

/// Rejects app IDs reserved for Sage's internal apps and runtimes.
fn ensure_installable_app_id(app_id: &str) -> AnyResult<()> {
    if app_id.starts_with(SANDBOX_TEST_ID_PREFIX) || app_id.starts_with(RUNTIME_ID_PREFIX) {
        anyhow::bail!("app id uses a reserved prefix: {app_id}");
    }

    if builtin_system_app_spec(app_id).is_some() {
        anyhow::bail!("app id collides with a builtin system app: {app_id}");
    }

    Ok(())
}

pub fn create_app_dir(app_dir: &Path) -> AnyResult<()> {
    if fs::symlink_metadata(app_dir).is_ok() {
        tracing::warn!(
            app_dir = %app_dir.display(),
            "removing abandoned app directory before install"
        );
        remove_app_path_if_present(app_dir)?;
    }

    fs::create_dir(app_dir)
        .with_context(|| format!("failed to create app directory {}", app_dir.display()))?;

    Ok(())
}

fn prepare_install_app_dir(app_dir: &Path) -> AnyResult<InstallAppDirGuard> {
    create_app_dir(app_dir)?;
    Ok(InstallAppDirGuard::new(app_dir.to_path_buf()))
}

fn remove_app_path_if_present(app_dir: &Path) -> AnyResult<()> {
    let metadata = match fs::symlink_metadata(app_dir) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect app directory {}", app_dir.display()));
        }
    };

    if metadata.is_dir() {
        fs::remove_dir_all(app_dir)
    } else {
        fs::remove_file(app_dir)
    }
    .with_context(|| format!("failed to remove app path {}", app_dir.display()))
}

#[cfg(test)]
pub(crate) struct FakeInstallSource {
    pub manifest: SageAppPackageManifest,
    pub app_id: String,
    pub source: UserSageAppSource,
}

#[cfg(test)]
pub(crate) struct FakePreparedArtifact {
    manifest: SageAppPackageManifest,
}

#[async_trait]
#[cfg(test)]
impl AppInstallSource for FakeInstallSource {
    type PreparedArtifact = FakePreparedArtifact;

    async fn prepare(&self) -> AnyResult<Self::PreparedArtifact> {
        Ok(FakePreparedArtifact {
            manifest: self.manifest.clone(),
        })
    }

    fn manifest<'a>(&self, prepared: &'a Self::PreparedArtifact) -> &'a SageAppPackageManifest {
        &prepared.manifest
    }

    fn source(&self, _prepared: &Self::PreparedArtifact) -> UserSageAppSource {
        self.source.clone()
    }

    fn resolve_target(
        &self,
        root: &Path,
        _base_path: &Path,
        _prepared: &Self::PreparedArtifact,
    ) -> AnyResult<(String, PathBuf)> {
        let app_dir = root.join(&self.app_id);
        Ok((self.app_id.clone(), app_dir))
    }

    async fn create_snapshot(
        &self,
        snapshot_dir: &Path,
        prepared: &Self::PreparedArtifact,
    ) -> AnyResult<SageAppSnapshot> {
        fs::create_dir_all(snapshot_dir)?;
        fs::write(snapshot_dir.join("index.html"), "x")?;

        Ok(SageAppSnapshot::new(
            "fake-hash",
            snapshot_dir.to_string_lossy().to_string(),
            prepared.manifest.clone(),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tempfile::tempdir;

    use super::*;
    use crate::{
        SageAppManifestFile, SageAppPackageManifestParts, SageGrantedPermissionsInput,
        SageNetworkWhitelistEntry, SageRequestedCapabilities, SageRequestedNetworkPermissions,
        SageRequestedPermissions, UserBridgeCapability,
    };

    fn sample_manifest() -> SageAppPackageManifest {
        let (manifest_version, sage_version) = SageAppPackageManifestParts::v0_defaults();

        SageAppPackageManifest::try_from(SageAppPackageManifestParts {
            manifest_version,
            name: "Test App".into(),
            icon: None,
            sage_version,
            version: "1.0.0".into(),
            permissions: SageRequestedPermissions::new(
                SageRequestedNetworkPermissions::new(
                    [SageNetworkWhitelistEntry::new_unchecked(
                        "https",
                        "api.example.com",
                    )],
                    [],
                    [],
                )
                .unwrap(),
                SageRequestedCapabilities::new(
                    [UserBridgeCapability::StoragePersistentWebview],
                    [UserBridgeCapability::WalletSendXch],
                ),
            )
            .unwrap(),
            files: vec![
                SageAppManifestFile::new("index.html".to_string(), "a".repeat(64), 123).unwrap(),
            ],
            entry: Some("index.html".into()),
            author: None,
            donation: None,
        })
        .unwrap()
    }

    #[test]
    fn fresh_origin_id_uses_uuid_host_prefix_and_app_id_suffix() {
        let origin = fresh_origin_id("url-abc123");

        assert!(origin.ends_with(".url-abc123"));
        assert_ne!(origin, "url-abc123");

        let prefix = origin.strip_suffix(".url-abc123").unwrap();
        Uuid::parse_str(prefix).unwrap();
    }

    #[test]
    fn ensure_installable_app_id_rejects_reserved_ids() {
        for app_id in [
            "__sage_test_storage_isolation_persistent",
            "__sage_runtime_origin_cleanup",
            "task-manager",
            "app-update",
            "bridge-approval",
        ] {
            assert!(
                ensure_installable_app_id(app_id).is_err(),
                "expected app id {app_id:?} to be rejected"
            );
        }
    }

    #[test]
    fn ensure_installable_app_id_accepts_generated_ids() {
        for app_id in [
            "my-app-8c8532e1-14d8-4d5f-b652-4ff29fc35a19",
            "url-my-app-0123456789abcdef",
            "task-manager-8c8532e1-14d8-4d5f-b652-4ff29fc35a19",
        ] {
            ensure_installable_app_id(app_id)
                .unwrap_or_else(|err| panic!("expected app id {app_id:?} to be accepted: {err}"));
        }
    }

    #[tokio::test]
    async fn materialize_installed_app_builds_installed_app() {
        let dir = tempdir().unwrap();
        let app_id = "fake-app".to_string();
        let app_dir = apps_root(dir.path()).join(&app_id);
        let origin_id = fresh_origin_id(&app_id);
        fs::create_dir_all(apps_root(dir.path())).unwrap();

        let granted = SageGrantedPermissionsInput::new(
            [UserBridgeCapability::StoragePersistentWebview],
            [SageNetworkWhitelistEntry::new_unchecked(
                "https",
                "api.example.com",
            )],
            BTreeMap::new(),
        );

        let source = FakeInstallSource {
            manifest: sample_manifest(),
            app_id: app_id.clone(),
            source: UserSageAppSource::Zip,
        };

        let prepared_artifact = source.prepare().await.unwrap();
        create_app_dir(&app_dir).unwrap();

        let installed = materialize_installed_app(
            source,
            prepared_artifact,
            ResolvedInstallTarget {
                app_id: app_id.clone(),
                app_dir,
                origin_id: origin_id.clone(),
                storage: SageAppStorage::Unmanaged,
            },
            granted,
            SageAppWalletScope::AllWallets,
        )
        .await
        .unwrap();

        let common = installed.common();

        assert_eq!(common.id(), app_id);
        assert_eq!(common.origin_id(), origin_id);
        assert_eq!(common.name(), "Test App");
        assert_eq!(common.entry_file(), "index.html");
        assert_eq!(common.icon_file(), None);
        assert_eq!(common.storage(), &SageAppStorage::Unmanaged);
        assert_eq!(installed.source(), &UserSageAppSource::Zip);
    }

    #[tokio::test]
    async fn failed_materialization_removes_created_app_directory() {
        let dir = tempdir().unwrap();
        let app_id = "fake-app".to_string();
        let app_dir = apps_root(dir.path()).join(&app_id);
        fs::create_dir_all(apps_root(dir.path())).unwrap();

        let invalid_grants = SageGrantedPermissionsInput::new(
            [],
            [SageNetworkWhitelistEntry::new_unchecked(
                "https",
                "not-requested.example.com",
            )],
            BTreeMap::new(),
        );

        install_app_from_source_for_test(
            dir.path(),
            invalid_grants,
            FakeInstallSource {
                manifest: sample_manifest(),
                app_id,
                source: UserSageAppSource::Zip,
            },
        )
        .await
        .expect_err("invalid grants should fail materialization");

        assert!(!app_dir.exists());
    }

    #[tokio::test]
    async fn install_retry_replaces_abandoned_app_directory() {
        let dir = tempdir().unwrap();
        let app_id = "fake-app".to_string();
        let app_dir = apps_root(dir.path()).join(&app_id);
        fs::create_dir_all(app_dir.join("snapshots/partial")).unwrap();
        fs::write(app_dir.join("stale-marker"), "partial install").unwrap();

        let granted = SageGrantedPermissionsInput::new(
            [UserBridgeCapability::StoragePersistentWebview],
            [SageNetworkWhitelistEntry::new_unchecked(
                "https",
                "api.example.com",
            )],
            BTreeMap::new(),
        );

        let installed = install_app_from_source_for_test(
            dir.path(),
            granted,
            FakeInstallSource {
                manifest: sample_manifest(),
                app_id,
                source: UserSageAppSource::Zip,
            },
        )
        .await
        .unwrap();

        assert!(!app_dir.join("stale-marker").exists());
        assert!(
            Path::new(installed.common().active_snapshot().snapshot_dir())
                .join("index.html")
                .is_file()
        );
    }

    #[test]
    fn create_app_dir_replaces_existing_directory() {
        let dir = tempdir().unwrap();
        let app_dir = dir.path().join("fake-app");

        fs::create_dir_all(&app_dir).unwrap();
        fs::write(app_dir.join("stale-marker"), "partial install").unwrap();

        create_app_dir(&app_dir).unwrap();

        assert!(app_dir.is_dir());
        assert!(fs::read_dir(app_dir).unwrap().next().is_none());
    }
}
