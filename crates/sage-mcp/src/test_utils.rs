use std::{path::Path, sync::Arc};

use rustls::crypto::aws_lc_rs::default_provider;
use sage::Sage;
use sage_api::{GenerateMnemonic, ImportWallet, Login, Logout};
use sage_auth::{Capability, WalletScope};
use tempfile::{TempDir, tempdir};
use tokio::sync::RwLock;

use crate::{Agent, AgentAccess, AgentServerSettings, AgentStore, ApprovalHost};

/// A `Sage` in a temp dir with two imported wallets, logged out. It never looks for peers.
pub(crate) async fn two_wallets() -> (Arc<RwLock<Sage>>, u32, u32, TempDir) {
    let _ = default_provider().install_default();

    let dir = tempdir().unwrap();
    let mut sage = Sage::new(dir.path(), true);
    sage.config.network.target_peers = 1;
    sage.config.network.discover_peers = false;
    sage.config.network.default_network = "testnet11".to_string();
    sage.config.global.log_level = "WARN".to_string();
    let _events = sage.initialize().await.unwrap();
    assert!(!sage.config.network.discover_peers);

    let mut fingerprints = Vec::new();
    for name in ["A", "B"] {
        let key = sage
            .generate_mnemonic(GenerateMnemonic {
                use_24_words: false,
            })
            .unwrap()
            .mnemonic;
        let imported = sage
            .import_wallet(ImportWallet {
                name: name.to_string(),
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
    sage.logout(Logout {}).await.unwrap();

    (
        Arc::new(RwLock::new(sage)),
        fingerprints[0],
        fingerprints[1],
        dir,
    )
}

/// A store whose settings have the server turned on.
pub(crate) async fn open_store(path: &Path) -> AgentStore {
    let store = AgentStore::open(path).await.unwrap();
    let settings = AgentServerSettings {
        enabled: true,
        ..Default::default()
    };
    store.set_server_settings(settings).await.unwrap();
    store
}

pub(crate) async fn login(sage: &RwLock<Sage>, fingerprint: u32) {
    sage.write()
        .await
        .login(Login { fingerprint })
        .await
        .unwrap();
}

pub(crate) fn agent(capabilities: &[Capability], wallet_scope: WalletScope) -> Agent {
    Agent {
        id: "agent-1".to_string(),
        name: "agent".to_string(),
        level: None,
        capabilities: capabilities.iter().copied().collect(),
        wallet_scope,
        can_request_permissions: false,
        paused: false,
        created_at_ms: 1,
        updated_at_ms: 1,
        last_used_at_ms: None,
    }
}

pub(crate) fn custom(capabilities: &[Capability], can_request_permissions: bool) -> AgentAccess {
    AgentAccess::Custom {
        capabilities: capabilities.iter().copied().collect(),
        can_request_permissions,
    }
}

/// Shows nobody anything.
pub(crate) struct NoHost;

impl ApprovalHost for NoHost {
    fn approvals_changed(&self, _arrived: bool) {}
}
