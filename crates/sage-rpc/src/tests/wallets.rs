use anyhow::Result;
use bip39::Mnemonic;
use chia_wallet_sdk::prelude::*;
use sage_api::{
    DeleteWallet, GetKey, GetKeys, GetSyncStatus, GetWallet, GetWallets, ImportWallet, Login,
    Resync, SetTransactionExpiration, WalletKind,
};
use serde_json::{Value, json};

use super::TestApp;

#[tokio::test]
async fn lists_wallets_and_their_keys() -> Result<()> {
    let mut app = TestApp::new().await?;

    let fingerprint = app.setup_bls(0).await?;

    let wallets = app.get_wallets(GetWallets {}).await?.wallets;
    assert_eq!(wallets.len(), 1);
    assert_eq!(wallets[0].fingerprint, fingerprint);
    assert_eq!(wallets[0].kind, WalletKind::Bls);

    let keys = app.get_keys(GetKeys {}).await?.keys;
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].fingerprint, fingerprint);
    assert!(keys[0].has_secrets);

    let raw: Value = app.call_rpc("/get_wallets", GetWallets {}).await?;
    assert_eq!(raw["wallets"][0]["kind"], json!("bls"));

    Ok(())
}

#[tokio::test]
async fn imports_a_key_that_is_not_a_wallet_yet() -> Result<()> {
    let app = TestApp::new().await?;

    let mnemonic = Mnemonic::from_entropy(&[4; 16])?;
    let master_pk = SecretKey::from_seed(&mnemonic.to_seed("")).public_key();

    // The keychain can hold keys without wallets, such as a public key added on its own.
    let fingerprint = app.sage.write().await.keychain.add_public_key(&master_pk)?;

    let import = |save_secrets| ImportWallet {
        name: "Imported".to_string(),
        key: mnemonic.to_string(),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets,
        login: false,
        emoji: None,
    };

    // Until then, it's only a key.
    assert!(
        app.get_wallet(GetWallet {
            fingerprint: Some(fingerprint),
        })
        .await?
        .wallet
        .is_none()
    );
    let key = app
        .get_key(GetKey { fingerprint })
        .await?
        .key
        .expect("key is missing");
    assert!(!key.has_secrets);

    assert_eq!(
        app.import_wallet(import(true)).await?.fingerprint,
        fingerprint
    );

    let wallet = app
        .get_wallet(GetWallet {
            fingerprint: Some(fingerprint),
        })
        .await?
        .wallet
        .expect("wallet is missing");
    assert_eq!(wallet.name, "Imported");

    let key = app
        .get_key(GetKey { fingerprint })
        .await?
        .key
        .expect("key is missing");
    assert!(key.has_secrets, "the import should add the missing secrets");

    let error = app
        .import_wallet(import(true))
        .await
        .expect_err("the wallet already exists");
    assert!(error.to_string().contains("already exists"), "{error}");

    Ok(())
}

#[tokio::test]
async fn deleting_the_open_wallet_closes_it_and_removes_only_its_directory() -> Result<()> {
    check_open_wallet_deletion(false).await
}

#[tokio::test]
async fn deleting_the_loaded_wallet_after_a_failed_switch_closes_it() -> Result<()> {
    check_open_wallet_deletion(true).await
}

async fn check_open_wallet_deletion(failed_switch: bool) -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(0).await?;
    let other_fingerprint = app
        .import_wallet(ImportWallet {
            name: "Closed".to_string(),
            key: Mnemonic::from_entropy(&[17; 16])?.to_string(),
            derivation_index: 1,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: false,
            emoji: None,
        })
        .await?
        .fingerprint;
    assert_eq!(app.sage.read().await.wallet()?.fingerprint, fingerprint);
    let wallets = app._dir.path().join("wallets");
    let dir = wallets.join(fingerprint.to_string());
    assert!(dir.is_dir());
    let secondary = dir.join("other-network.sqlite");
    std::fs::write(
        &secondary,
        b"invalid sqlite header, cannot verify offer terms",
    )?;
    let error = app
        .delete_wallet(DeleteWallet {
            fingerprint,
            delete_keys: true,
        })
        .await
        .expect_err("all networks must be checked before deletion");
    assert!(error.to_string().contains("couldn't be checked"), "{error}");
    assert_eq!(app.sage.read().await.wallet()?.fingerprint, fingerprint);
    assert!(secondary.is_file());
    std::fs::write(secondary, [])?;
    let other = wallets.join(other_fingerprint.to_string());
    if failed_switch {
        // Login saves the new selection before opening its database.
        let mut sage = app.sage.write().await;
        sage.config.global.fingerprint = Some(other_fingerprint);
        sage.save_config()?;
    }

    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: true,
    })
    .await?;

    let sage = app.sage.read().await;
    assert!(sage.wallet.is_none());
    assert!(sage.config.global.fingerprint.is_none());
    assert!(!sage.keychain.contains(fingerprint));
    assert!(!dir.exists());
    assert!(other.is_dir());
    assert!(sage.keychain.contains(other_fingerprint));
    assert!(sage.wallet_entry(other_fingerprint).is_some());
    drop(sage);

    // Like the creation form, the second wallet derived one address at import.
    // Its receive address must be available without waiting for sync.
    app.login(Login {
        fingerprint: other_fingerprint,
    })
    .await?;
    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert!(status.receive_address.starts_with("txch1"));
    Ok(())
}

#[tokio::test]
async fn deleting_a_wallet_can_keep_its_key() -> Result<()> {
    let app = TestApp::new().await?;

    let import = |seed: u8| ImportWallet {
        name: "Wallet".to_string(),
        key: Mnemonic::from_entropy(&[seed; 16])
            .expect("valid entropy")
            .to_string(),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets: true,
        login: false,
        emoji: None,
    };

    let kept = app.import_wallet(import(5)).await?.fingerprint;
    let removed = app.import_wallet(import(6)).await?.fingerprint;

    app.delete_wallet(DeleteWallet {
        fingerprint: kept,
        delete_keys: false,
    })
    .await?;

    // The key is no longer a wallet, but it's still in the keychain with its secrets.
    assert!(
        app.get_wallet(GetWallet {
            fingerprint: Some(kept),
        })
        .await?
        .wallet
        .is_none()
    );
    let key = app
        .get_key(GetKey { fingerprint: kept })
        .await?
        .key
        .expect("key should be kept");
    assert!(key.has_secrets);

    // By default, the key is removed along with its wallet.
    let response: Value = app
        .call_rpc("/delete_wallet", json!({ "fingerprint": removed }))
        .await?;
    assert_eq!(response, json!({}));
    assert!(
        app.get_key(GetKey {
            fingerprint: removed
        })
        .await?
        .key
        .is_none()
    );

    // The kept key can become a wallet again.
    assert_eq!(app.import_wallet(import(5)).await?.fingerprint, kept);

    Ok(())
}

#[tokio::test]
async fn reimporting_restores_a_wallet_whose_key_is_missing() -> Result<()> {
    let app = TestApp::new().await?;

    let mnemonic = Mnemonic::from_entropy(&[7; 16])?;
    let import = |name: &str| ImportWallet {
        name: name.to_string(),
        key: mnemonic.to_string(),
        derivation_index: 0,
        hardened: None,
        unhardened: None,
        save_secrets: true,
        login: false,
        emoji: None,
    };

    let fingerprint = app.import_wallet(import("Original")).await?.fingerprint;

    // Without its key, such as after restoring an older keychain, the wallet is hidden.
    app.sage.write().await.keychain.remove(fingerprint);
    assert!(app.get_wallets(GetWallets {}).await?.wallets.is_empty());

    assert_eq!(
        app.import_wallet(import("Again")).await?.fingerprint,
        fingerprint
    );

    let wallets = app.get_wallets(GetWallets {}).await?.wallets;
    assert_eq!(wallets.len(), 1);
    assert_eq!(wallets[0].name, "Original");
    assert!(
        app.get_key(GetKey { fingerprint })
            .await?
            .key
            .expect("key is missing")
            .has_secrets
    );

    Ok(())
}

#[tokio::test]
async fn logging_into_a_key_that_is_not_a_wallet_fails() -> Result<()> {
    let app = TestApp::new().await?;

    let master_pk = SecretKey::from_seed(&[8; 32]).public_key();
    let fingerprint = app.sage.write().await.keychain.add_public_key(&master_pk)?;

    let error = app
        .login(Login { fingerprint })
        .await
        .expect_err("a key that isn't a wallet can't be logged into");
    assert!(error.to_string().contains("Unknown fingerprint"), "{error}");

    // Nothing is saved, so the next start doesn't try to open it.
    assert_eq!(app.sage.read().await.config.global.fingerprint, None);

    // Neither is a wallet whose key is missing.
    let wallet = app
        .import_wallet(ImportWallet {
            name: "Wallet".to_string(),
            key: Mnemonic::from_entropy(&[9; 16])?.to_string(),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: false,
            emoji: None,
        })
        .await?
        .fingerprint;
    {
        let mut sage = app.sage.write().await;
        sage.keychain.remove(wallet);
        assert!(sage.config.global.fingerprint.is_none());
    }

    let error = app
        .login(Login {
            fingerprint: wallet,
        })
        .await
        .expect_err("a wallet without its key can't be logged into");
    assert!(error.to_string().contains("Unknown fingerprint"), "{error}");
    assert_eq!(app.sage.read().await.config.global.fingerprint, None);

    Ok(())
}

#[tokio::test]
async fn sets_the_transaction_expiration() -> Result<()> {
    let mut app = TestApp::new().await?;

    app.setup_bls(0).await?;

    // Transactions expire after an hour unless told otherwise.
    {
        let sage = app.sage.read().await;
        assert_eq!(sage.wallet_config.defaults.transaction_expiration, 3600);
        assert_eq!(sage.wallet()?.transaction_expiration(), 3600);
    }

    app.set_transaction_expiration(SetTransactionExpiration { seconds: 0 })
        .await?;

    // The setting is saved, and the wallet that's logged in uses it straight away.
    {
        let sage = app.sage.read().await;
        assert_eq!(sage.wallet_config.defaults.transaction_expiration, 0);
        assert_eq!(sage.wallet()?.transaction_expiration(), 0);

        let text = std::fs::read_to_string(sage.path.join("wallets.toml"))?;
        assert!(
            text.lines()
                .any(|line| line == "transaction_expiration = 0"),
            "{text}"
        );
    }

    // Expirations too short to confirm in are refused, and leave the setting as it was.
    let error = app
        .set_transaction_expiration(SetTransactionExpiration { seconds: 299 })
        .await
        .expect_err("the expiration is too short");
    assert!(
        error.to_string().contains("at least 300 seconds"),
        "{error}"
    );

    app.set_transaction_expiration(SetTransactionExpiration { seconds: 300 })
        .await?;
    assert_eq!(
        app.sage.read().await.wallet()?.transaction_expiration(),
        300
    );

    app.set_transaction_expiration(SetTransactionExpiration { seconds: 0 })
        .await?;

    // A wallet that logs in later uses it too.
    app.setup_bls(0).await?;
    assert_eq!(app.sage.read().await.wallet()?.transaction_expiration(), 0);

    Ok(())
}

/// A sync that was still running when the wallet's data was deleted would otherwise put some of it
/// back, and the next one would only look for what came after that.
#[tokio::test]
async fn a_resync_ends_the_sync_before_it() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(1000).await?;
    let before = app.sage.read().await.wallet()?;

    app.resync(Resync {
        fingerprint,
        delete_coins: true,
        delete_assets: false,
        delete_files: false,
        delete_offers: false,
        delete_addresses: false,
        delete_blocks: true,
    })
    .await?;

    assert!(before.db.tx().await.is_err());
    app.wait_for_coins().await;
    assert_eq!(
        app.sage.read().await.wallet()?.db.xch_balance().await?,
        1000
    );

    Ok(())
}

/// Such as when the disk is full.
#[tokio::test]
async fn a_failed_resync_leaves_the_wallet_open() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(1000).await?;
    let pool = app
        .sage
        .read()
        .await
        .connect_to_database(fingerprint)
        .await?;
    sqlx::query("CREATE TRIGGER fail BEFORE DELETE ON blocks BEGIN SELECT RAISE(ABORT, 'no'); END")
        .execute(&pool)
        .await?;

    // The settings can't be written either.
    let path = app.sage.read().await.path.join("config.toml");
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    std::fs::create_dir(&path)?;

    app.resync(Resync {
        fingerprint,
        delete_coins: true,
        delete_assets: false,
        delete_files: false,
        delete_offers: false,
        delete_addresses: false,
        delete_blocks: true,
    })
    .await
    .expect_err("nothing can be deleted from this table");

    app.wait_for_coins().await;
    assert_eq!(
        app.sage.read().await.wallet()?.db.xch_balance().await?,
        1000
    );

    Ok(())
}
