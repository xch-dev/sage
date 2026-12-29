//! Text from a request that names a file or folder can't lead anywhere else.

use std::fs;

use anyhow::Result;
use chia_wallet_sdk::{prelude::*, utils::Address};
use sage_api::{
    DeleteDatabase, DeleteUserTheme, GetUserTheme, SaveUserTheme, SetNetwork, SetNetworkOverride,
};
use tempfile::TempDir;

use super::TestApp;

#[tokio::test]
async fn theme_ids_cannot_be_paths() -> Result<()> {
    let app = TestApp::new().await?;
    let data_dir = app.sage.read().await.path.clone();

    let theme = data_dir.join("themes").join("saved").join("theme.json");
    fs::create_dir_all(theme.parent().expect("theme has a folder"))?;
    fs::write(&theme, "{}")?;
    let data_file = data_dir.join("theme.json");
    fs::write(&data_file, "{}")?;

    let outside = TempDir::new()?;
    let outside_file = outside.path().join("theme.json");
    fs::write(&outside_file, "{}")?;

    // The last one is a valid address, but not an NFT ID.
    let address = Address::new(Bytes32::default(), "txch".to_string()).encode()?;
    let absolute = outside.path().display().to_string();
    let escaping = format!("{absolute}/new");
    for id in [
        "..", ".", "../new", "saved", r"..\new", r"C:\new", &absolute, &escaping, &address,
    ] {
        let nft_id = id.to_string();

        let deleted = app
            .delete_user_theme(DeleteUserTheme {
                nft_id: nft_id.clone(),
            })
            .await;
        assert!(data_file.exists(), "deleting {id} emptied the data folder");
        assert!(theme.exists(), "deleting {id} removed a saved theme");
        assert!(
            outside_file.exists(),
            "deleting {id} removed another folder"
        );
        assert!(deleted.is_err(), "{id} was accepted by delete");

        let read = app
            .get_user_theme(GetUserTheme {
                nft_id: nft_id.clone(),
            })
            .await;
        assert!(read.is_err(), "{id} was accepted by get");

        let saved = app.save_user_theme(SaveUserTheme { nft_id }).await;
        assert!(saved.is_err(), "{id} was accepted by save");
        assert!(!data_dir.join("new").exists(), "saving {id} made a folder");
        assert!(!outside.path().join("new").exists(), "{id} made a folder");
        assert_eq!(fs::read_dir(data_dir.join("themes"))?.count(), 1, "{id}");
    }

    Ok(())
}

#[tokio::test]
async fn a_saved_theme_can_be_read_and_deleted() -> Result<()> {
    let app = TestApp::new().await?;
    let themes_dir = app.sage.read().await.path.join("themes");

    let nft_id = Address::new(Bytes32::default(), "nft".to_string()).encode()?;
    let theme_dir = themes_dir.join(&nft_id);
    fs::create_dir_all(&theme_dir)?;
    fs::write(theme_dir.join("theme.json"), "{}")?;

    let get = || GetUserTheme {
        nft_id: nft_id.clone(),
    };
    assert_eq!(
        app.get_user_theme(get()).await?.theme.as_deref(),
        Some("{}")
    );

    app.delete_user_theme(DeleteUserTheme {
        nft_id: nft_id.clone(),
    })
    .await?;
    assert!(!theme_dir.exists());
    assert!(themes_dir.exists());
    assert_eq!(app.get_user_theme(get()).await?.theme, None);

    Ok(())
}

#[tokio::test]
async fn deleting_a_database_cannot_reach_another() -> Result<()> {
    let app = TestApp::new().await?;
    let wallets = app.sage.read().await.path.join("wallets");
    fs::create_dir_all(wallets.join("1"))?;
    fs::create_dir_all(wallets.join("2"))?;

    let own = wallets.join("1").join("testnet11.sqlite");
    let other = wallets.join("2").join("testnet11.sqlite");
    fs::write(&own, "")?;
    fs::write(&other, "")?;

    let delete = |network: String| DeleteDatabase {
        fingerprint: 1,
        network,
        shared: false,
    };

    let absolute = other.with_extension("").display().to_string();
    for network in ["../2/testnet11", &absolute, "unknown", ""] {
        let result = app.delete_database(delete(network.to_string())).await;
        assert!(
            other.exists(),
            "{network} deleted another wallet's database"
        );
        assert!(result.is_err(), "{network} was accepted");
    }

    app.delete_database(delete("testnet11".to_string())).await?;
    assert!(!own.exists());
    assert!(other.exists());

    Ok(())
}

/// The network names the wallet's database, so an unknown one must never be saved.
#[tokio::test]
async fn an_unknown_network_is_not_saved() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(0).await?;
    let config = |name: &str| {
        let path = app.sage.try_read().expect("not locked").path.join(name);
        fs::read_to_string(path)
    };
    let before = (config("config.toml")?, config("wallets.toml")?);

    let name = "../../escaped".to_string();
    let set = app.set_network(SetNetwork { name: name.clone() }).await;
    assert!(set.is_err());

    let set = app
        .set_network_override(SetNetworkOverride {
            fingerprint,
            name: Some(name),
        })
        .await;
    assert!(set.is_err());

    assert_eq!((config("config.toml")?, config("wallets.toml")?), before);

    // A known network can still be chosen and cleared.
    for name in [Some("mainnet".to_string()), None] {
        app.set_network_override(SetNetworkOverride { fingerprint, name })
            .await?;
    }

    Ok(())
}
