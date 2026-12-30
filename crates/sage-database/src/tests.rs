use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    prelude::*,
    puzzles::NFT_METADATA_UPDATER_DEFAULT_HASH,
    types::puzzles::{ANY_METADATA_UPDATER_HASH, HandleNftMetadata},
};
use sqlx::{SqlitePool, migrate, raw_sql};

use crate::{AssetKind, Database, NftUpdaterKind, PendingHandleSend};

fn encode<T: ToClvm<Allocator>>(value: &T) -> Vec<u8> {
    let mut allocator = Allocator::new();
    let ptr = value.to_clvm(&mut allocator).unwrap();
    Program::from_clvm(&allocator, ptr).unwrap().to_vec()
}

async fn insert_legacy_nft(
    pool: &SqlitePool,
    launcher_id: Bytes32,
    metadata_updater_puzzle_hash: Bytes32,
    metadata: Vec<u8>,
) -> anyhow::Result<()> {
    let launcher_id = launcher_id.to_vec();
    let metadata_updater_puzzle_hash = metadata_updater_puzzle_hash.to_vec();

    sqlx::query("INSERT INTO assets (hash, kind, precision, is_visible) VALUES (?, 1, 1, TRUE)")
        .bind(&launcher_id)
        .execute(pool)
        .await?;

    // Before the backfill, every NFT was parsed as CHIP-7, which defaults the edition to 1 of 1.
    sqlx::query(
        "
        INSERT INTO nfts (
            asset_id, metadata, metadata_updater_puzzle_hash, royalty_puzzle_hash,
            royalty_basis_points, edition_number, edition_total
        )
        VALUES ((SELECT id FROM assets WHERE hash = ?), ?, ?, ?, 0, 1, 1)
        ",
    )
    .bind(&launcher_id)
    .bind(metadata)
    .bind(metadata_updater_puzzle_hash)
    .bind(vec![0u8; 32])
    .execute(pool)
    .await?;

    Ok(())
}

async fn nft_columns(
    pool: &SqlitePool,
    launcher_id: Bytes32,
) -> anyhow::Result<(i64, Option<String>, Option<String>, Option<i64>)> {
    Ok(sqlx::query_as(
        "
        SELECT metadata_updater_kind, display_name, name, edition_number FROM nfts
        INNER JOIN assets ON assets.id = nfts.asset_id
        WHERE hash = ?
        ",
    )
    .bind(launcher_id.to_vec())
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn token_names_exclude_other_asset_kinds() -> anyhow::Result<()> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool);
    assert!(db.token_names(&[]).await?.is_empty());

    let mut asset = db.asset(Bytes32::default()).await?.unwrap();
    for kind in [AssetKind::Did, AssetKind::Nft, AssetKind::Option] {
        asset.kind = kind;
        asset.hash = Bytes32::new([kind as u8; 32]);
        db.insert_asset(asset.clone()).await?;
        assert_eq!(db.token_names(&[asset.hash]).await?, vec![(None, None)]);
    }
    Ok(())
}

#[tokio::test]
async fn latest_coin_height_includes_creations_and_spends_without_checkpoints() -> anyhow::Result<()>
{
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool);
    assert_eq!(db.latest_coin_height().await?, 0);

    let coin = Coin::new(Bytes32::default(), Bytes32::default(), 10);
    let mut tx = db.tx().await?;
    tx.insert_height(1).await?;
    tx.insert_height(2).await?;
    tx.insert_coin(CoinState::new(coin, Some(2), Some(1)))
        .await?;
    tx.commit().await?;
    assert_eq!(db.latest_coin_height().await?, 2);

    let child = Coin::new(coin.coin_id(), coin.puzzle_hash, 5);
    let mut tx = db.tx().await?;
    tx.insert_height(3).await?;
    tx.insert_coin(CoinState::new(child, None, Some(3))).await?;
    tx.commit().await?;
    assert_eq!(db.latest_coin_height().await?, 3);
    Ok(())
}

#[tokio::test]
async fn pending_handle_sends_are_scoped_to_the_draft_after_migration() -> anyhow::Result<()> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    let migrator = migrate!("../../migrations");
    for migration in migrator.iter().filter(|m| m.version < 14) {
        raw_sql(migration.sql.clone()).execute(&pool).await?;
    }
    let db = Database::new(pool.clone());
    let mut tx = db.tx().await?;
    tx.insert_height(1).await?;
    tx.commit().await?;
    for migration in migrator.iter().filter(|m| m.version >= 14) {
        raw_sql(migration.sql.clone()).execute(&pool).await?;
    }

    let height: i64 = sqlx::query_scalar("SELECT height FROM blocks WHERE height = 1")
        .fetch_one(&pool)
        .await?;
    assert_eq!(height, 1);

    let key = Bytes32::new([1; 32]);
    let other = Bytes32::new([2; 32]);
    let address = Bytes32::new([3; 32]);
    db.save_pending_handle_sends(key, &[]).await?;
    assert!(db.pending_handle_sends(key).await?.is_empty());
    db.save_pending_handle_sends(key, &[("alice", address), ("bob", address)])
        .await?;
    db.save_pending_handle_sends(key, &[("bob", address), ("carol", address)])
        .await?;
    // Rebuilding an earlier draft cannot make its unique aliases unambiguous again.
    db.save_pending_handle_sends(key, &[("alice", address), ("bob", address)])
        .await?;
    db.save_pending_handle_sends(other, &[("alice", address)])
        .await?;
    let send = |handle: &str, record_sent| PendingHandleSend {
        handle: handle.to_string(),
        puzzle_hash: address,
        record_sent,
    };
    assert_eq!(
        db.pending_handle_sends(key).await?,
        vec![
            send("alice", false),
            send("bob", true),
            send("carol", false)
        ]
    );
    db.remove_pending_handle_sends(key).await?;
    assert!(db.pending_handle_sends(key).await?.is_empty());
    assert_eq!(
        db.pending_handle_sends(other).await?,
        vec![send("alice", true)]
    );
    Ok(())
}

#[tokio::test]
async fn backfills_nft_metadata_updater_kinds() -> anyhow::Result<()> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    let migrator = migrate!("../../migrations");

    for migration in migrator.iter().filter(|m| m.version < 7) {
        raw_sql(migration.sql.clone()).execute(&pool).await?;
    }

    let default_nft = Bytes32::new([1; 32]);
    let any_nft = Bytes32::new([2; 32]);
    let malformed_any_nft = Bytes32::new([3; 32]);
    let unknown_nft = Bytes32::new([4; 32]);

    let handle_metadata = encode(&HandleNftMetadata {
        display_name: Some("@alice".to_string()),
        image_uris: vec!["https://example.com/alice.png".to_string()],
        image_hash: Some(Bytes32::new([9; 32])),
        ..Default::default()
    });

    insert_legacy_nft(
        &pool,
        default_nft,
        NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
        encode(&NftMetadata::default()),
    )
    .await?;
    insert_legacy_nft(
        &pool,
        any_nft,
        ANY_METADATA_UPDATER_HASH.into(),
        handle_metadata.clone(),
    )
    .await?;
    insert_legacy_nft(
        &pool,
        malformed_any_nft,
        ANY_METADATA_UPDATER_HASH.into(),
        encode(&vec![("dn", vec![1u8, 2, 3])]),
    )
    .await?;
    insert_legacy_nft(&pool, unknown_nft, Bytes32::new([5; 32]), handle_metadata).await?;

    for migration in migrator.iter().filter(|m| m.version >= 7) {
        raw_sql(migration.sql.clone()).execute(&pool).await?;
    }

    let db = Database::new(pool.clone());
    db.run_rust_migrations("XCH".to_string()).await?;

    assert_eq!(
        nft_columns(&pool, default_nft).await?,
        (NftUpdaterKind::Default as i64, None, None, Some(1))
    );
    assert_eq!(
        nft_columns(&pool, any_nft).await?,
        (
            NftUpdaterKind::Any as i64,
            Some("@alice".to_string()),
            Some("@alice".to_string()),
            None
        )
    );
    assert_eq!(
        nft_columns(&pool, malformed_any_nft).await?,
        (NftUpdaterKind::Any as i64, None, None, Some(1))
    );
    // Unknown updaters keep CHIP-7 parsing and never get a display name or name from it.
    assert_eq!(
        nft_columns(&pool, unknown_nft).await?,
        (NftUpdaterKind::Unknown as i64, None, None, Some(1))
    );

    Ok(())
}

#[tokio::test]
async fn mempool_items_to_submit_puts_the_longest_waiting_first() -> anyhow::Result<()> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool.clone());

    let hashes: Vec<Bytes32> = (1..=4).map(|i| Bytes32::new([i; 32])).collect();

    let mut tx = db.tx().await?;
    for &hash in &hashes {
        tx.insert_mempool_item(hash, Signature::default(), 0)
            .await?;
    }
    tx.commit().await?;

    // Item 1 was submitted most recently, item 3 the longest ago, and items 2 and 4
    // never, so those come first in insertion order.
    for (hash, seconds_ago) in [(hashes[0], 200), (hashes[2], 500)] {
        sqlx::query(
            "UPDATE mempool_items SET submitted_timestamp = unixepoch() - ? WHERE hash = ?",
        )
        .bind(seconds_ago)
        .bind(hash.to_vec())
        .execute(&pool)
        .await?;
    }

    let order: Vec<Bytes32> = db
        .mempool_items_to_submit(120)
        .await?
        .into_iter()
        .map(|item| item.hash)
        .collect();
    assert_eq!(order, vec![hashes[1], hashes[3], hashes[2], hashes[0]]);

    db.update_mempool_item_time(hashes[1]).await?;

    let order: Vec<Bytes32> = db
        .mempool_items_to_submit(120)
        .await?
        .into_iter()
        .map(|item| item.hash)
        .collect();
    assert_eq!(order, vec![hashes[3], hashes[2], hashes[0]]);

    Ok(())
}

#[tokio::test]
async fn orphan_cleanup_preserves_a_linked_pending_output() -> anyhow::Result<()> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool);
    let mut tx = db.tx().await?;
    let parent = Coin::new(Bytes32::default(), Bytes32::default(), 10);
    let child = Coin::new(parent.coin_id(), parent.puzzle_hash, 5);
    tx.insert_height(1).await?;
    tx.insert_height(2).await?;
    tx.insert_coin(CoinState::new(parent, None, Some(1)))
        .await?;
    tx.insert_coin(CoinState::new(child, None, Some(2))).await?;
    let item = Bytes32::new([7; 32]);
    tx.insert_mempool_item(item, Signature::default(), 0)
        .await?;
    tx.insert_mempool_coin(item, child.coin_id(), false, true)
        .await?;
    tx.remove_orphaned_change(child.coin_id()).await?;
    assert!(tx.is_known_coin(child.coin_id()).await?);
    assert_eq!(tx.mempool_items_for_output(child.coin_id()).await?, [item]);
    Ok(())
}

#[tokio::test]
async fn moved_spend_invalidates_processed_children() -> anyhow::Result<()> {
    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool);
    let mut tx = db.tx().await?;
    let coin = Coin::new(Bytes32::default(), Bytes32::default(), 10);
    for height in 1..=3 {
        tx.insert_height(height).await?;
    }
    let original = CoinState::new(coin, Some(2), Some(1));
    assert!(!tx.matches_coin_state(original).await?);
    tx.insert_coin(original).await?;
    assert!(tx.matches_coin_state(original).await?);
    tx.set_children_synced(coin.coin_id()).await?;
    tx.insert_coin(original).await?;
    assert!(
        tx.is_coin_spent_with_children_synced(coin.coin_id())
            .await?
    );
    tx.insert_coin(CoinState::new(coin, Some(3), Some(1)))
        .await?;
    assert!(
        !tx.is_coin_spent_with_children_synced(coin.coin_id())
            .await?
    );
    assert!(!tx.matches_coin_state(original).await?);
    tx.insert_coin(CoinState::new(coin, None, Some(1))).await?;
    assert!(!tx.matches_coin_state(original).await?);
    Ok(())
}
