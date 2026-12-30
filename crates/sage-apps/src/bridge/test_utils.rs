use std::{collections::BTreeMap, fs, sync::Arc};

use rustls::crypto::aws_lc_rs::default_provider;
use sage::Sage;
use sage_api::{ImportWallet, Login};
use sage_auth::AccessLevel;
use tempfile::TempDir;
use tokio::sync::RwLock;

use crate::*;

/// A `Sage` that never looks for peers, with two wallets on testnet11. The first is open.
pub(crate) async fn two_wallets() -> (AppState, u32, u32, TempDir) {
    let _ = default_provider().install_default();

    let dir = TempDir::new().unwrap();
    let mut sage = Sage::new(dir.path(), true);
    sage.config.network.target_peers = 1;
    sage.config.network.discover_peers = false;
    sage.config.network.default_network = "testnet11".to_string();
    let _events = sage.initialize().await.unwrap();

    let mut fingerprints = Vec::new();
    for key in [
        format!("{}about", "abandon ".repeat(11)),
        format!("{}wrong", "zoo ".repeat(11)),
    ] {
        let imported = sage
            .import_wallet(ImportWallet {
                name: "Test".to_string(),
                key,
                derivation_index: 1,
                hardened: None,
                unhardened: None,
                save_secrets: true,
                login: false,
                emoji: None,
            })
            .await
            .unwrap();
        fingerprints.push(imported.fingerprint);
    }

    let state = Arc::new(RwLock::new(sage));
    login(&state, fingerprints[0]).await;
    (state, fingerprints[0], fingerprints[1], dir)
}

pub(crate) async fn login(state: &AppState, fingerprint: u32) {
    let mut sage = state.write().await;
    sage.login(Login { fingerprint }).await.unwrap();
}

/// An app that requires `required` and was granted `granted`, in every wallet.
pub(crate) fn sage_app(
    required: &[UserBridgeCapability],
    granted: &[UserBridgeCapability],
) -> SageApp {
    // Users can grant this one, but apps can't ask for it.
    let auto_submit = UserBridgeCapability::WalletSendXchAutoSubmit;
    let requested = SageRequestedPermissions::new(
        SageRequestedNetworkPermissions::default(),
        SageRequestedCapabilities::new(
            required.iter().copied(),
            granted.iter().copied().filter(|c| *c != auto_submit),
        ),
    )
    .unwrap();
    let granted = SageGrantedPermissions::new_with_extra_granted_capabilities(
        &requested,
        granted.iter().copied().filter(|c| *c != auto_submit),
        granted.iter().copied().filter(|c| *c == auto_submit),
        [],
        BTreeMap::new(),
    )
    .unwrap();
    installed_app(requested, granted)
}

/// An app that asks for these and has the level.
pub(crate) fn sage_app_at_level(
    level: AccessLevel,
    required: &[UserBridgeCapability],
    optional: &[UserBridgeCapability],
) -> SageApp {
    let requested = SageRequestedPermissions::new(
        SageRequestedNetworkPermissions::default(),
        SageRequestedCapabilities::new(required.iter().copied(), optional.iter().copied()),
    )
    .unwrap();
    let allowed = requested.capabilities().user_grantable().into_iter();
    let allowed = allowed.filter(|capability| capability.is_in_level(level));
    let granted = SageGrantedPermissionsInput::at_level(level, allowed)
        .resolve(&requested)
        .unwrap();
    installed_app(requested, granted)
}

/// An app that can read coins and `sites`, and asks for sending and `more_sites` too.
pub(crate) fn app_asking_for(
    level: Option<AccessLevel>,
    sites: &[&str],
    more_sites: &[&str],
) -> SharedSageApp {
    let entries = |hosts: &[&str]| -> Vec<_> {
        let entry = |host: &&str| SageNetworkWhitelistEntry::new("https", *host).unwrap();
        hosts.iter().map(entry).collect()
    };
    let read = UserBridgeCapability::WalletGetCoins;
    let on_mainnet = SageRequestedNetworkWhitelist::new([], entries(more_sites));
    let requested = SageRequestedPermissions::new(
        SageRequestedNetworkPermissions::new(
            entries(sites),
            entries(more_sites),
            [("mainnet".to_string(), on_mainnet)],
        )
        .unwrap(),
        SageRequestedCapabilities::new([], [read, UserBridgeCapability::WalletSendXch]),
    )
    .unwrap();
    let granted = SageGrantedPermissions::with_level(
        &requested,
        level,
        [read],
        entries(sites),
        BTreeMap::new(),
    )
    .unwrap();
    SharedSageApp::new(installed_app(requested, granted))
}

fn installed_app(requested: SageRequestedPermissions, granted: SageGrantedPermissions) -> SageApp {
    let manifest = SageAppPackageManifest::try_from(SageAppPackageManifestParts {
        manifest_version: SageAppManifestVersion(0),
        name: "test app".to_string(),
        icon: None,
        sage_version: SageAppManifestSageVersion {
            min: "0.0.0".to_string(),
            tested_max: None,
        },
        version: "1.0.0".to_string(),
        permissions: requested,
        files: vec![SageAppManifestFile::new("index.html", "a".repeat(64), 1).unwrap()],
        entry: Some("index.html".to_string()),
        author: None,
        donation: None,
    })
    .unwrap();
    // The files are only looked at here.
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("index.html"), "x").unwrap();
    let dir = dir.path().to_string_lossy();
    let common = SageAppCommon::new(
        SageAppIdentity::new("app-id", "origin-id", dir.clone()).unwrap(),
        granted,
        SageAppStorage::Unmanaged,
        SageAppSnapshot::new("hash", dir, manifest).unwrap(),
        SageAppWalletScope::AllWallets,
    )
    .unwrap();
    UserSageApp::new_installed(common, UserSageAppSource::Zip).into_sage_app()
}

pub(crate) fn app(granted: &[UserBridgeCapability]) -> SharedSageApp {
    SharedSageApp::new(sage_app(&[], granted))
}

pub(crate) fn bridge_request(method: &str, params: &serde_json::Value) -> RustBridgeRequest {
    RustBridgeRequest {
        bridge_version: None,
        id: "sage-1".to_string(),
        method: method.to_string(),
        params_json: Some(params.to_string()),
    }
}
