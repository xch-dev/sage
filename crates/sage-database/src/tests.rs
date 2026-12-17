use std::collections::HashSet;

use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    prelude::*,
    puzzles::NFT_METADATA_UPDATER_DEFAULT_HASH,
    types::puzzles::{ANY_METADATA_UPDATER_HASH, HandleNftMetadata},
};
use sqlx::{AssertSqlSafe, SqlitePool, migrate, raw_sql, sqlite::SqlitePoolOptions};

use crate::{
    AssetFilter, CoinFilterMode, CoinSortMode, Database, NftUpdaterKind, OfferStatus,
    PARTIAL_OFFER_RECLAIM_GRACE_SECONDS,
};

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

/// A partial offer coin of 1000 mojos of XCH, made to test which coin views it's in.
#[derive(Debug, Clone, Copy)]
struct PartialOfferCoin {
    /// How many seconds before now the offer expired, if it expires.
    expired_ago: Option<i64>,
    known_terms: bool,
    maker_key: bool,
    /// The status of a normal offer the coin is also in, if any.
    normal_offer_status: Option<OfferStatus>,
}

impl PartialOfferCoin {
    /// An offer whose coin can be reclaimed: it expired well before the grace period ended.
    fn reclaimable() -> Self {
        Self {
            expired_ago: Some(grace_seconds() + 60),
            known_terms: true,
            maker_key: true,
            normal_offer_status: None,
        }
    }
}

fn grace_seconds() -> i64 {
    i64::try_from(PARTIAL_OFFER_RECLAIM_GRACE_SECONDS).unwrap()
}

/// Inserts a partial offer and its current coin, with the tables as they've been since
/// migration 0012, and returns the coin's id, which is also the offer's.
async fn insert_partial_offer_coin(
    pool: &SqlitePool,
    id: u8,
    coin: PartialOfferCoin,
) -> anyhow::Result<Bytes32> {
    let coin_id = Coin::new(Bytes32::default(), Bytes32::new([id; 32]), 1000).coin_id();
    let p2_puzzle_hash = vec![id; 32];
    let maker_puzzle_hash = vec![id.wrapping_add(100); 32];
    let amount = 1000u64.to_be_bytes().to_vec();
    let now: i64 = sqlx::query_scalar("SELECT unixepoch()")
        .fetch_one(pool)
        .await?;

    sqlx::query("INSERT INTO p2_puzzles (hash, kind) VALUES (?, 0)")
        .bind(&maker_puzzle_hash)
        .execute(pool)
        .await?;

    if coin.maker_key {
        sqlx::query(
            "
            INSERT INTO public_keys (p2_puzzle_id, is_hardened, derivation_index, key)
            VALUES ((SELECT id FROM p2_puzzles WHERE hash = ?), FALSE, ?, ?)
            ",
        )
        .bind(&maker_puzzle_hash)
        .bind(i64::from(id))
        .bind(vec![id; 48])
        .execute(pool)
        .await?;
    }

    sqlx::query("INSERT INTO p2_puzzles (hash, kind) VALUES (?, 5)")
        .bind(&p2_puzzle_hash)
        .execute(pool)
        .await?;

    sqlx::query(
        "
        INSERT INTO p2_partial_offers (p2_puzzle_id, partial_puzzle_hash, maker_puzzle_hash)
        VALUES ((SELECT id FROM p2_puzzles WHERE hash = ?), ?, ?)
        ",
    )
    .bind(&p2_puzzle_hash)
    .bind(vec![id.wrapping_add(200); 32])
    .bind(&maker_puzzle_hash)
    .execute(pool)
    .await?;

    sqlx::query("INSERT OR IGNORE INTO blocks (height, is_peak) VALUES (1, FALSE)")
        .execute(pool)
        .await?;

    sqlx::query(
        "
        INSERT INTO coins (
            hash, asset_id, parent_coin_hash, puzzle_hash, amount, p2_puzzle_id, created_height
        )
        VALUES (?, 0, ?, ?, ?, (SELECT id FROM p2_puzzles WHERE hash = ?), 1)
        ",
    )
    .bind(coin_id.to_vec())
    .bind(vec![0u8; 32])
    .bind(&p2_puzzle_hash)
    .bind(&amount)
    .bind(&p2_puzzle_hash)
    .execute(pool)
    .await?;

    let terms = coin.known_terms.then(|| 1u64.to_be_bytes().to_vec());

    sqlx::query(
        "
        INSERT INTO partial_offers (
            hash, coin_hash, offered_asset_hash, requested_asset_hash, maker_puzzle_hash,
            initial_amount, price_numerator, price_denominator, min_requested_amount,
            expiration_timestamp, status
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 4)
        ",
    )
    .bind(coin_id.to_vec())
    .bind(coin_id.to_vec())
    .bind(vec![0u8; 32])
    .bind(vec![3u8; 32])
    .bind(&maker_puzzle_hash)
    .bind(&amount)
    .bind(&terms)
    .bind(&terms)
    .bind(&terms)
    .bind(coin.expired_ago.map(|ago| now - ago))
    .execute(pool)
    .await?;

    if let Some(status) = coin.normal_offer_status {
        sqlx::query("INSERT INTO offers (hash, encoded_offer, fee, status) VALUES (?, '', ?, ?)")
            .bind(vec![id.wrapping_add(50); 32])
            .bind(0u64.to_be_bytes().to_vec())
            .bind(status as i64)
            .execute(pool)
            .await?;

        sqlx::query(
            "
            INSERT INTO offer_coins (offer_id, coin_id)
            VALUES (
                (SELECT id FROM offers WHERE hash = ?),
                (SELECT id FROM coins WHERE hash = ?)
            )
            ",
        )
        .bind(vec![id.wrapping_add(50); 32])
        .bind(coin_id.to_vec())
        .execute(pool)
        .await?;
    }

    Ok(coin_id)
}

/// Inserts an ordinary XCH coin of 500 mojos, and returns its id.
async fn insert_ordinary_coin(pool: &SqlitePool, id: u8) -> anyhow::Result<Bytes32> {
    let coin_id = Coin::new(Bytes32::default(), Bytes32::new([id; 32]), 500).coin_id();
    let p2_puzzle_hash = vec![id; 32];

    sqlx::query("INSERT INTO p2_puzzles (hash, kind) VALUES (?, 0)")
        .bind(&p2_puzzle_hash)
        .execute(pool)
        .await?;

    sqlx::query(
        "
        INSERT INTO coins (
            hash, asset_id, parent_coin_hash, puzzle_hash, amount, p2_puzzle_id, created_height
        )
        VALUES (?, 0, ?, ?, ?, (SELECT id FROM p2_puzzles WHERE hash = ?), 1)
        ",
    )
    .bind(coin_id.to_vec())
    .bind(vec![0u8; 32])
    .bind(&p2_puzzle_hash)
    .bind(500u64.to_be_bytes().to_vec())
    .bind(&p2_puzzle_hash)
    .execute(pool)
    .await?;

    Ok(coin_id)
}

async fn coin_ids_in(pool: &SqlitePool, view: &str) -> anyhow::Result<Vec<Bytes32>> {
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT coin_hash FROM {view} ORDER BY coin_hash"
    )))
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|hash| Bytes32::try_from(hash).unwrap())
        .collect())
}

/// The coin of an expired partial offer is only selectable once the grace period after the
/// expiration has passed, the terms are known, the wallet has the maker's key, and it isn't
/// locked in an open normal offer. This also checks that the migration that makes it so
/// applies to a database that already holds partial offers.
#[tokio::test]
async fn coin_views_unlock_expired_partial_offers() -> anyhow::Result<()> {
    // One connection, so that every query sees the same in-memory database.
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    let migrator = migrate!("../../migrations");

    for migration in migrator.iter().filter(|m| m.version < 13) {
        raw_sql(migration.sql.clone()).execute(&pool).await?;
    }

    let grace = grace_seconds();
    let reclaimable = PartialOfferCoin::reclaimable();

    let in_grace_period = insert_partial_offer_coin(
        &pool,
        1,
        PartialOfferCoin {
            expired_ago: Some(grace - 5),
            ..reclaimable
        },
    )
    .await?;
    let after_grace_period = insert_partial_offer_coin(
        &pool,
        2,
        PartialOfferCoin {
            expired_ago: Some(grace + 5),
            ..reclaimable
        },
    )
    .await?;
    let no_expiration = insert_partial_offer_coin(
        &pool,
        3,
        PartialOfferCoin {
            expired_ago: None,
            ..reclaimable
        },
    )
    .await?;
    let unknown_terms = insert_partial_offer_coin(
        &pool,
        4,
        PartialOfferCoin {
            known_terms: false,
            ..reclaimable
        },
    )
    .await?;
    let no_maker_key = insert_partial_offer_coin(
        &pool,
        5,
        PartialOfferCoin {
            maker_key: false,
            ..reclaimable
        },
    )
    .await?;
    let in_normal_offer = insert_partial_offer_coin(
        &pool,
        6,
        PartialOfferCoin {
            normal_offer_status: Some(OfferStatus::Active),
            ..reclaimable
        },
    )
    .await?;
    // A normal offer that's no longer open doesn't lock its coins.
    let in_expired_normal_offer = insert_partial_offer_coin(
        &pool,
        7,
        PartialOfferCoin {
            normal_offer_status: Some(OfferStatus::Expired),
            ..reclaimable
        },
    )
    .await?;
    let in_cancelled_normal_offer = insert_partial_offer_coin(
        &pool,
        8,
        PartialOfferCoin {
            normal_offer_status: Some(OfferStatus::Cancelled),
            ..reclaimable
        },
    )
    .await?;
    // A coin that was never in an offer, which is unlocked either way.
    let ordinary = insert_ordinary_coin(&pool, 9).await?;

    for migration in migrator.iter().filter(|m| m.version >= 13) {
        raw_sql(migration.sql.clone()).execute(&pool).await?;
    }

    let mut all = vec![
        in_grace_period,
        after_grace_period,
        no_expiration,
        unknown_terms,
        no_maker_key,
        in_normal_offer,
        in_expired_normal_offer,
        in_cancelled_normal_offer,
    ];
    all.sort();

    let mut reclaimable_coins = vec![
        after_grace_period,
        in_expired_normal_offer,
        in_cancelled_normal_offer,
    ];
    reclaimable_coins.sort();

    let mut owned = all.clone();
    owned.push(ordinary);
    owned.sort();
    assert_eq!(coin_ids_in(&pool, "owned_coins").await?, owned);

    let mut selectable = reclaimable_coins.clone();
    selectable.push(ordinary);
    selectable.sort();
    assert_eq!(coin_ids_in(&pool, "selectable_coins").await?, selectable);

    // Like any coin in an open offer, the one in a normal offer can still be spent, which is
    // how such an offer is cancelled.
    let mut spendable = selectable.clone();
    spendable.push(in_normal_offer);
    spendable.sort();
    assert_eq!(coin_ids_in(&pool, "spendable_coins").await?, spendable);

    let db = Database::new(pool);

    let balance = db
        .asset_balance(AssetFilter::Id(Bytes32::default()))
        .await?;
    assert_eq!(balance.owned, 8500);
    assert_eq!(balance.unlocked, 500);
    assert_eq!(balance.unlocked_coin_count, 1);

    assert_eq!(
        db.reclaimable_coin_ids(Bytes32::default()).await?,
        reclaimable_coins.iter().copied().collect::<HashSet<_>>()
    );
    assert!(
        db.reclaimable_coin_ids(Bytes32::new([3; 32]))
            .await?
            .is_empty()
    );
    assert_eq!(db.selectable_xch_coins().await?.len(), 4);
    assert_eq!(db.unlocked_xch_coin_count().await?, 1);

    // Each coin is its offer's id, so these are the offers that can be reclaimed.
    assert_eq!(
        db.reclaimable_partial_offer_ids().await?,
        reclaimable_coins.iter().copied().collect::<HashSet<_>>()
    );

    // Cancelling the open normal offer would reclaim the partial offer's funds as well.
    for &coin_id in &owned {
        assert_eq!(
            db.expired_partial_offer_holding_coin(coin_id).await?,
            (reclaimable_coins.contains(&coin_id) || coin_id == in_normal_offer).then_some(coin_id),
        );
    }

    assert!(db.are_coins_spendable(&[after_grace_period]).await?);
    assert!(!db.are_coins_unlocked(&[after_grace_period]).await?);
    assert!(db.are_coins_unlocked(&[ordinary]).await?);
    assert!(!db.are_coins_spendable(&[in_grace_period]).await?);

    let records = |filter_mode| {
        db.coin_records(
            AssetFilter::Id(Bytes32::default()),
            20,
            0,
            CoinSortMode::CoinId,
            true,
            filter_mode,
        )
    };

    let (unlocked, total) = records(CoinFilterMode::Unlocked).await?;
    assert_eq!(
        unlocked
            .iter()
            .map(|row| row.coin.coin_id())
            .collect::<Vec<_>>(),
        vec![ordinary]
    );
    assert_eq!(total, 1);

    // The coin list says which coins are in an expired offer whose funds they reclaim.
    let (owned_rows, total) = records(CoinFilterMode::Owned).await?;
    assert_eq!(total, 9);
    assert_eq!(owned_rows.len(), 9);

    for row in owned_rows {
        let coin_id = row.coin.coin_id();
        assert_eq!(
            row.offer_expired,
            reclaimable_coins.contains(&coin_id),
            "{coin_id}"
        );
    }

    // The coin still links to its offer, and says that the offer has expired, unless it's
    // locked in an open normal offer.
    for row in db.coins_by_ids(&all).await? {
        let coin_id = row.coin.coin_id();

        assert_eq!(row.offer_expired, reclaimable_coins.contains(&coin_id));

        if coin_id == in_normal_offer {
            assert_eq!(row.offer_hash, Some(Bytes32::new([56; 32])));
        } else {
            assert_eq!(row.offer_hash, Some(coin_id));
        }
    }

    Ok(())
}

/// The views compare with the grace period as a literal, which must be the Rust constant.
#[test]
fn partial_offer_reclaim_grace_period_matches_the_migration() {
    let migration = include_str!("../../../migrations/0013_expired_partial_offer_coins.sql");
    let comparisons = migration.matches("unixepoch() - ").collect::<Vec<_>>();

    assert_eq!(comparisons.len(), 1);
    assert!(migration.contains(&format!(
        "unixepoch() - {PARTIAL_OFFER_RECLAIM_GRACE_SECONDS} >= partial_offers.expiration_timestamp"
    )));
}
