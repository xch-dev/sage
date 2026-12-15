use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    prelude::*,
    puzzles::NFT_METADATA_UPDATER_DEFAULT_HASH,
    types::puzzles::{ANY_METADATA_UPDATER_HASH, HandleNftMetadata},
};
use sqlx::{SqlitePool, migrate, raw_sql};

use crate::{Database, NftUpdaterKind};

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
async fn owned_nft_lookup_tracks_the_current_coin() -> anyhow::Result<()> {
    use crate::{NftFilter, NftSortMode};

    let pool = SqlitePool::connect("sqlite::memory:").await?;
    migrate!("../../migrations").run(&pool).await?;
    let db = Database::new(pool.clone());
    let launcher = Bytes32::new([7; 32]);
    insert_legacy_nft(
        &pool,
        launcher,
        NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
        vec![0x80],
    )
    .await?;
    raw_sql(
        "INSERT INTO blocks (height, is_peak) VALUES (1, FALSE), (2, FALSE), (3, TRUE);
         INSERT INTO p2_puzzles (hash, kind) VALUES (zeroblob(32), 0);",
    )
    .execute(&pool)
    .await?;

    let insert_coin = async |coin: Coin, created, spent| -> anyhow::Result<()> {
        let mut tx = db.tx().await?;
        tx.insert_coin(CoinState::new(coin, spent, Some(created)))
            .await?;
        tx.update_coin(coin.coin_id(), launcher, Bytes32::default())
            .await?;
        tx.commit().await?;
        Ok(())
    };
    let lookup = |id| {
        db.owned_nfts(
            NftFilter {
                launcher_id: Some(id),
                ..Default::default()
            },
            NftSortMode::Name,
            false,
            10,
            0,
        )
    };

    let old = Coin::new(launcher, Bytes32::new([8; 32]), 1);
    insert_coin(old, 1, Some(2)).await?;
    assert_eq!(db.wallet_nft(launcher).await?.unwrap().coin_row.coin, old);
    let (rows, total) = lookup(launcher).await?;
    assert!(rows.is_empty());
    assert_eq!(total, 0);

    let current = Coin::new(Bytes32::new([9; 32]), old.puzzle_hash, 1);
    insert_coin(current, 3, None).await?;
    let (rows, total) = lookup(launcher).await?;
    assert_eq!(total, 1);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].coin_row.coin.coin_id(), current.coin_id());
    assert!(lookup(Bytes32::default()).await?.0.is_empty());
    Ok(())
}
