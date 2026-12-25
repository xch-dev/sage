use std::slice;

use chia_wallet_sdk::{
    chia::{
        bls::sign,
        puzzle_types::{EveProof, LineageProof, Proof},
    },
    driver::{P2ConditionsOrSingletonVersion, VaultVersion},
    prelude::*,
    test::{BlsPair, K1Pair, R1Pair},
};
use sqlx::{SqlitePool, migrate};

use crate::{
    Database, P2Puzzle, VaultAddressRow, VaultConfig, VaultConfigSource, VaultLayout,
    VaultMarkerRow, VaultMember, VaultOperation, VaultOperationKind, VaultOperationRow,
    VaultRecoveryConfig, VaultRecoveryOrigin, VaultRecoveryRow, VaultReservedP2, VaultSigners,
};

const LAUNCHER_ID_PARENT: Bytes32 = Bytes32::new([1; 32]);

async fn database() -> anyhow::Result<Database> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    Ok(Database::new(pool))
}

fn hash(byte: u8) -> Bytes32 {
    Bytes32::new([byte; 32])
}

fn launcher() -> Coin {
    Coin::new(LAUNCHER_ID_PARENT, hash(0xee), 1)
}

fn child(parent: Coin, puzzle_hash: u8) -> Coin {
    Coin::new(parent.coin_id(), hash(puzzle_hash), 1)
}

fn config() -> VaultConfig {
    VaultConfig {
        custody: VaultSigners::new(
            vec![
                VaultMember::custody(BlsPair::new(1).pk),
                VaultMember::Secp256r1 {
                    public_key: R1Pair::new(2).pk,
                    puzzle_signed: true,
                },
                VaultMember::Passkey {
                    public_key: R1Pair::new(3).pk,
                    puzzle_signed: false,
                },
            ],
            2,
        ),
        recovery: VaultSigners::new(
            vec![
                VaultMember::Secp256k1 {
                    public_key: K1Pair::new(4).pk,
                    puzzle_signed: true,
                },
                VaultMember::Singleton {
                    launcher_id: hash(5),
                    puzzle_signed: true,
                },
            ],
            1,
        ),
        wait: 43_200,
        version: VaultVersion::ForceSingletonRecreation,
    }
}

#[tokio::test]
async fn test_history_follows_the_coins_on_chain() -> anyhow::Result<()> {
    let db = database().await?;
    let launcher = launcher();
    let launcher_id = launcher.coin_id();
    let eve = child(launcher, 1);
    let second = child(eve, 2);
    let reorged = child(eve, 3);

    assert_eq!(db.vault_history(launcher_id).await?.tip(), None);

    // They're added out of order, and one of them isn't on chain anymore.
    let mut tx = db.tx().await?;
    tx.upsert_vault_coin(CoinState::new(second, None, Some(10)), Some(hash(12)))
        .await?;
    tx.upsert_vault_coin(CoinState::new(reorged, None, None), Some(hash(13)))
        .await?;
    tx.upsert_vault_coin(CoinState::new(launcher, Some(10), Some(10)), None)
        .await?;
    tx.upsert_vault_coin(CoinState::new(eve, Some(10), Some(10)), None)
        .await?;
    tx.commit().await?;

    let history = db.vault_history(launcher_id).await?;
    let coins: Vec<Coin> = history.coins.iter().map(|coin| coin.coin).collect();
    assert_eq!(coins, [launcher, eve, second]);
    assert_eq!(history.current().map(|coin| coin.coin), Some(second));
    assert_eq!(
        history.proof(1),
        Some(Proof::Eve(EveProof {
            parent_parent_coin_info: LAUNCHER_ID_PARENT,
            parent_amount: 1,
        }))
    );
    assert_eq!(history.proof(0), None);

    // The inner puzzle of the first vault coin isn't known, so neither is the next one's proof.
    assert_eq!(history.current_proof(), None);
    assert!(!history.is_complete());

    let mut tx = db.tx().await?;
    tx.upsert_vault_coin(CoinState::new(eve, Some(10), Some(10)), Some(hash(11)))
        .await?;
    // It's never forgotten once it is known.
    tx.upsert_vault_coin(CoinState::new(eve, Some(10), Some(10)), None)
        .await?;
    tx.commit().await?;

    let history = db.vault_history(launcher_id).await?;
    assert!(history.is_complete());
    assert!(history.has_had(hash(11)));
    assert!(history.has_had(hash(12)));
    assert!(!history.has_had(hash(13)));
    assert_eq!(
        history.current_proof(),
        Some(Proof::Lineage(LineageProof {
            parent_parent_coin_info: launcher_id,
            parent_inner_puzzle_hash: hash(11),
            parent_amount: 1,
        }))
    );

    Ok(())
}

#[tokio::test]
async fn test_spent_vault_without_a_child_is_not_closed() -> anyhow::Result<()> {
    let db = database().await?;
    let launcher = launcher();
    let eve = child(launcher, 1);

    let mut tx = db.tx().await?;
    tx.upsert_vault_coin(CoinState::new(launcher, Some(10), Some(10)), None)
        .await?;
    tx.upsert_vault_coin(CoinState::new(eve, Some(11), Some(10)), Some(hash(11)))
        .await?;
    tx.commit().await?;

    let history = db.vault_history(launcher.coin_id()).await?;
    assert_eq!(history.current(), None);
    assert!(!history.is_melted());
    assert!(!history.is_complete());

    let mut tx = db.tx().await?;
    tx.set_vault_melted(eve.coin_id(), true).await?;
    assert!(
        tx.vault_history(launcher.coin_id()).await?.is_melted(),
        "its spend ended the vault"
    );

    // The spend is undone by a reorg.
    tx.upsert_vault_coin(CoinState::new(eve, None, Some(10)), None)
        .await?;
    let history = tx.vault_history(launcher.coin_id()).await?;
    assert!(!history.is_melted());
    assert_eq!(history.current().map(|coin| coin.coin), Some(eve));
    tx.commit().await?;

    // Then the vault's creation is too.
    let mut tx = db.tx().await?;
    tx.upsert_vault_coin(CoinState::new(eve, None, None), None)
        .await?;
    tx.upsert_vault_coin(CoinState::new(launcher, None, None), None)
        .await?;
    assert_eq!(tx.vault_history(launcher.coin_id()).await?.tip(), None);

    Ok(())
}

#[tokio::test]
async fn test_recent_vault_coins() -> anyhow::Result<()> {
    let db = database().await?;
    let mut parent = launcher();
    let mut ids = Vec::new();

    let mut tx = db.tx().await?;
    for height in 1..=5u32 {
        let coin = child(parent, u8::try_from(height)?);
        let spent = (height < 5).then_some(height + 1);
        tx.upsert_vault_coin(CoinState::new(coin, spent, Some(height)), None)
            .await?;
        ids.push(coin.coin_id());
        parent = coin;
    }
    tx.commit().await?;

    // The newest one counts even if nothing has happened to it for a long time.
    assert_eq!(db.recent_vault_coin_ids(100).await?, [ids[4]]);
    assert_eq!(db.recent_vault_coin_ids(4).await?, ids[2..]);
    assert_eq!(db.latest_coin_height().await?, 5);

    Ok(())
}

#[tokio::test]
async fn test_layouts_round_trip() -> anyhow::Result<()> {
    let db = database().await?;
    let recovery = VaultRecoveryConfig {
        custody: VaultSigners::single(VaultMember::recovery(BlsPair::new(9).pk)),
        wait: 60,
        version: VaultVersion::Legacy,
        target: config(),
        amount: 3,
        is_sealed: true,
    };

    assert_eq!(db.vault_layout(hash(1)).await?, None);

    let mut tx = db.tx().await?;
    tx.insert_vault_recovery_config(hash(1), hash(2), &recovery, VaultConfigSource::Memo)
        .await?;
    // Finding the same layout again changes nothing.
    tx.insert_vault_recovery_config(hash(1), hash(2), &recovery, VaultConfigSource::Kit)
        .await?;
    tx.insert_vault_config(hash(2), &config(), VaultConfigSource::Sage)
        .await?;
    tx.commit().await?;

    assert_eq!(
        db.vault_layout(hash(1)).await?,
        Some(VaultLayout::Recovering(Box::new(recovery)))
    );
    assert_eq!(
        db.vault_layout(hash(2)).await?,
        Some(VaultLayout::Active(config()))
    );

    Ok(())
}

#[tokio::test]
async fn test_recovery_origin() -> anyhow::Result<()> {
    let db = database().await?;
    let row = |byte, origin| VaultRecoveryRow {
        inner_puzzle_hash: hash(byte),
        custody_side_hash: hash(20),
        finish_hash: hash(21),
        origin,
    };

    let mut tx = db.tx().await?;
    tx.upsert_vault_recovery(row(1, VaultRecoveryOrigin::Sage))
        .await?;
    // It's found on chain after this wallet started it.
    tx.upsert_vault_recovery(row(1, VaultRecoveryOrigin::Unknown))
        .await?;
    tx.upsert_vault_recovery(row(2, VaultRecoveryOrigin::Unknown))
        .await?;
    tx.commit().await?;

    db.acknowledge_vault_recovery(hash(1)).await?;
    db.acknowledge_vault_recovery(hash(2)).await?;

    assert_eq!(
        db.vault_recovery(hash(1)).await?,
        Some(row(1, VaultRecoveryOrigin::Sage))
    );
    assert_eq!(
        db.vault_recovery(hash(2)).await?,
        Some(row(2, VaultRecoveryOrigin::Acknowledged))
    );
    assert_eq!(db.vault_recovery(hash(3)).await?, None);

    Ok(())
}

#[tokio::test]
async fn test_markers() -> anyhow::Result<()> {
    let db = database().await?;
    let pair = BlsPair::new(1);
    let signature = sign(&pair.sk, b"marker");

    let mut tx = db.tx().await?;
    tx.insert_vault_marker(pair.pk, &signature).await?;
    tx.commit().await?;

    let mut marker = VaultMarkerRow {
        public_key: pair.pk,
        signature: Some(signature),
        coin_id: None,
        is_checked: false,
    };
    assert_eq!(db.vault_marker(pair.pk).await?, Some(marker.clone()));
    assert_eq!(db.vault_marker(BlsPair::new(2).pk).await?, None);

    for coin in [Some((hash(4), 10)), None] {
        let mut tx = db.tx().await?;
        assert!(tx.set_vault_marker_coin(pair.pk, coin).await?);
        assert!(!tx.set_vault_marker_coin(pair.pk, coin).await?);
        tx.commit().await?;

        marker.is_checked = true;
        marker.coin_id = coin.map(|(coin_id, _)| coin_id);
        assert_eq!(db.vault_marker(pair.pk).await?, Some(marker.clone()));
    }

    // The key can also turn up after its marker has been looked for.
    let other = BlsPair::new(3);
    let signature = sign(&other.sk, b"other");
    let mut tx = db.tx().await?;
    tx.set_vault_marker_coin(other.pk, None).await?;
    tx.commit().await?;
    let row = db.vault_marker(other.pk).await?.expect("checked");
    assert!(row.is_checked && row.signature.is_none());

    let mut tx = db.tx().await?;
    tx.insert_vault_marker(other.pk, &signature).await?;
    tx.commit().await?;
    let row = db.vault_marker(other.pk).await?.expect("checked");
    assert!(row.is_checked && row.signature == Some(signature));

    Ok(())
}

#[tokio::test]
async fn test_operations() -> anyhow::Result<()> {
    let db = database().await?;
    let operation = VaultOperation {
        kind: VaultOperationKind::StartRecovery,
        inner_puzzle_hash: hash(1),
        spend_bundle: SpendBundle::new(
            vec![CoinSpend::new(
                launcher(),
                Program::default(),
                Program::default(),
            )],
            Signature::default(),
        ),
        payer: Some(u32::MAX),
        fee: u64::MAX,
        expiration_timestamp: Some(100),
    };

    let mut tx = db.tx().await?;
    let id = tx.insert_vault_operation(&operation).await?;
    tx.commit().await?;
    assert_eq!(db.vault_operations().await?[0].operation, operation);

    let retry = SpendBundle::new(vec![], Signature::default());
    let mut tx = db.tx().await?;

    // Every attempt could be confirmed until it expires, and so could what's about to be replaced.
    let last = |rows: Vec<VaultOperationRow>| rows.last().expect("saved").last_expiration_timestamp;
    tx.update_vault_operation(id, &retry, Some(1), 5, Some(50))
        .await?;
    assert_eq!(last(tx.vault_operations().await?), Some(100));
    let shorter = VaultOperation {
        expiration_timestamp: Some(60),
        ..operation.clone()
    };
    let shorter_id = tx.insert_vault_operation(&shorter).await?;
    assert_eq!(last(tx.vault_operations().await?), Some(100));
    tx.delete_vault_operation(shorter_id).await?;
    let endless = VaultOperation {
        expiration_timestamp: None,
        ..operation.clone()
    };
    let endless_id = tx.insert_vault_operation(&endless).await?;
    assert!(endless_id > shorter_id, "an ID isn't used again");
    assert_eq!(last(tx.vault_operations().await?), None);
    tx.delete_vault_operation(endless_id).await?;

    tx.update_vault_operation(id, &retry, Some(1), 5, None)
        .await?;
    let operations = tx.vault_operations().await?;
    assert_eq!(
        operations[0].operation,
        VaultOperation {
            spend_bundle: retry,
            payer: Some(1),
            fee: 5,
            expiration_timestamp: None,
            ..operation
        }
    );
    assert_eq!(operations[0].last_expiration_timestamp, None);
    tx.delete_vault_operation(id).await?;
    assert!(tx.vault_operations().await?.is_empty());

    Ok(())
}

/// Whoever looked at an operation before it changed doesn't know what became of it.
#[tokio::test]
async fn test_progress_of_a_changed_operation() -> anyhow::Result<()> {
    let db = database().await?;
    let mut tx = db.tx().await?;
    let id = tx
        .insert_vault_operation(&VaultOperation {
            kind: VaultOperationKind::FinishRecovery,
            inner_puzzle_hash: hash(1),
            spend_bundle: SpendBundle::new(vec![], Signature::default()),
            payer: None,
            fee: 0,
            expiration_timestamp: None,
        })
        .await?;
    let row = tx.vault_operations().await?.remove(0);

    assert!(
        tx.set_vault_operation_progress(&row, None, false, Some("It can't be paid"))
            .await?
    );
    let failed = tx.vault_operations().await?.remove(0);
    assert_eq!(failed.error.as_deref(), Some("It can't be paid"));

    assert!(
        !tx.set_vault_operation_progress(&row, Some(5), true, None)
            .await?
    );
    assert_eq!(tx.vault_operations().await?, slice::from_ref(&failed));

    // Signing it again is what solves that.
    let retry = SpendBundle::new(
        vec![CoinSpend::new(
            launcher(),
            Program::default(),
            Program::default(),
        )],
        Signature::default(),
    );
    tx.update_vault_operation(id, &retry, None, 0, None).await?;
    assert!(
        !tx.set_vault_operation_progress(&failed, None, false, Some("Turned down"))
            .await?
    );
    assert_eq!(tx.vault_operations().await?[0].error, None);
    Ok(())
}

#[tokio::test]
async fn test_vault_p2_puzzles() -> anyhow::Result<()> {
    let db = database().await?;
    let reserved = VaultReservedP2 {
        nonce: 1,
        version: P2ConditionsOrSingletonVersion::FixedPuzzleMember,
        fixed_conditions_hash: hash(9),
    };
    let conditions = Program::from(vec![0x80]);

    let mut tx = db.tx().await?;
    assert_eq!(tx.vault_address_count().await?, 0);
    assert_eq!(tx.vault_launcher_id().await?, None);
    for nonce in 0..3u32 {
        tx.insert_vault_address(VaultAddressRow {
            p2_puzzle_hash: hash(u8::try_from(nonce)?),
            launcher_id: hash(40),
            nonce,
        })
        .await?;
    }
    tx.insert_vault_reserved_p2_puzzle(hash(8), reserved, &conditions)
        .await?;
    assert_eq!(tx.vault_address_count().await?, 3);
    assert_eq!(tx.vault_launcher_id().await?, Some(hash(40)));
    assert_eq!(tx.max_used_vault_nonce().await?, None);

    let coin = Coin::new(hash(30), hash(1), 5);
    tx.insert_height(1).await?;
    tx.insert_coin(CoinState::new(coin, None, Some(1))).await?;
    tx.update_coin(coin.coin_id(), Bytes32::default(), hash(1))
        .await?;
    assert_eq!(tx.max_used_vault_nonce().await?, Some(1));
    tx.commit().await?;

    assert!(matches!(
        db.p2_puzzle(hash(2)).await?,
        P2Puzzle::Vault { nonce: 2 }
    ));
    assert!(matches!(
        db.p2_puzzle(hash(8)).await?,
        P2Puzzle::VaultReserved(row) if row == reserved
    ));

    // Its addresses are the wallet's own, but coins for an offer aren't at an address.
    assert!(db.is_custody_p2_puzzle_hash(hash(2)).await?);
    assert!(!db.is_custody_p2_puzzle_hash(hash(8)).await?);
    assert!(db.is_p2_puzzle_hash(hash(8)).await?);

    let nonces: Vec<u32> = db
        .vault_addresses(2, 1)
        .await?
        .iter()
        .map(|address| address.nonce)
        .collect();
    assert_eq!(nonces, [1, 2]);

    Ok(())
}

#[tokio::test]
async fn test_held_coins_expire_last() -> anyhow::Result<()> {
    let db = database().await?;
    let [first, second] = [1, 2].map(|id| Bytes32::new([id; 32]));
    let vault = Bytes32::new([3; 32]);

    for (coin_ids, expires_at, expected) in [
        (vec![first], None, None),
        (vec![first], Some(20), Some(20)),
        (vec![first, second], Some(10), Some(20)),
        (vec![first], None, Some(20)),
        (vec![second], Some(30), Some(30)),
    ] {
        let mut tx = db.tx().await?;
        tx.hold_coins(vault, &coin_ids, expires_at).await?;
        tx.commit().await?;
        assert_eq!(db.held_coins_expiration(vault).await?, expected);
    }

    assert_eq!(db.held_coin_ids(vault).await?, [first, second]);
    assert_eq!(db.held_coins_expiration(first).await?, None);

    // They're still needed if something was signed with them in the meantime.
    for (expires_at, held) in [(None, 2), (Some(20), 2), (Some(30), 0)] {
        let mut tx = db.tx().await?;
        tx.release_held_coins(vault, expires_at).await?;
        tx.commit().await?;
        assert_eq!(db.held_coin_ids(vault).await?.len(), held, "{expires_at:?}");
    }

    Ok(())
}
