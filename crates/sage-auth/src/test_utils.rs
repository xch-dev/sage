use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rustls::crypto::aws_lc_rs::default_provider;
use sage::Sage;
use sage_api::{Amount, GenerateMnemonic, ImportWallet, ImportWatchWallet, Login, Logout, SendXch};
use tempfile::{TempDir, tempdir};
use tokio::sync::RwLock;

use crate::{Caller, CallerId, CallerLookupError, CallerSource, Capability, WalletScope};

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
                derivation_index: 0,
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

pub(crate) async fn login(sage: &RwLock<Sage>, fingerprint: u32) {
    sage.write()
        .await
        .login(Login { fingerprint })
        .await
        .unwrap();
}

/// Imports a watch wallet and opens it.
pub(crate) async fn login_watch_wallet(sage: &RwLock<Sage>) -> u32 {
    let address = "txch19hutewzq3z4l6y3fsw5laatre79tuz5p43jlvag0yz466xx9l7vs4vnpem";
    sage.write()
        .await
        .import_watch_wallet(ImportWatchWallet {
            name: "Watch".to_string(),
            addresses: vec![address.to_string()],
            login: true,
            emoji: None,
        })
        .await
        .unwrap()
        .fingerprint
}

/// An unsubmitted send to a plain address.
pub(crate) fn send_xch() -> SendXch {
    SendXch {
        address: "txch1abc".to_string(),
        amount: Amount::Number(1),
        fee: Amount::Number(0),
        fee_per_cost: None,
        deduct_fee: false,
        memos: Vec::new(),
        clawback: None,
        auto_submit: false,
        coin_ids: None,
        confirmed_handles: Vec::new(),
    }
}

/// An app that may use every wallet.
pub(crate) fn caller(capabilities: &[Capability]) -> Caller {
    Caller {
        id: CallerId::App("a".to_string()),
        capabilities: capabilities.iter().copied().collect(),
        wallet_scope: WalletScope::AllWallets,
    }
}

/// A source whose answer tests can change.
pub(crate) struct TestSource(Mutex<Result<Caller, CallerLookupError>>);

impl TestSource {
    pub(crate) fn new(caller: Caller) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Ok(caller))))
    }

    pub(crate) fn set(&self, result: Result<Caller, CallerLookupError>) {
        *self.0.lock().unwrap() = result;
    }
}

#[async_trait]
impl CallerSource for TestSource {
    async fn resolve(&self) -> Result<Caller, CallerLookupError> {
        self.0.lock().unwrap().clone()
    }
}
