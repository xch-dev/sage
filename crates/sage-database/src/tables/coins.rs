use std::collections::HashSet;

use chia_wallet_sdk::{
    chia::puzzle_types::{LineageProof, Proof},
    prelude::*,
};
use sqlx::{
    QueryBuilder, Row, Sqlite, SqliteConnection, SqliteExecutor, SqlitePool, query, query_scalar,
};

use crate::{
    AssetKind, Convert, Database, DatabaseError, DatabaseTx, PARTIAL_OFFER_RECLAIM_GRACE_SECONDS,
    Result, SerializedDid, SerializedDidInfo, SerializedNft, SerializedNftInfo,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoinHeights {
    pub created_height: Option<u32>,
    pub spent_height: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoinKind {
    Xch,
    Cat,
    Did,
    Nft,
    Option,
}

impl CoinKind {
    /// The kind of a coin of the given asset. XCH is the token whose hash is all zeros.
    pub fn from_asset(kind: AssetKind, asset_hash: Bytes32) -> Self {
        match kind {
            AssetKind::Token if asset_hash == Bytes32::default() => Self::Xch,
            AssetKind::Token => Self::Cat,
            AssetKind::Nft => Self::Nft,
            AssetKind::Did => Self::Did,
            AssetKind::Option => Self::Option,
        }
    }

    pub fn asset_kind(self) -> AssetKind {
        match self {
            Self::Xch | Self::Cat => AssetKind::Token,
            Self::Nft => AssetKind::Nft,
            Self::Did => AssetKind::Did,
            Self::Option => AssetKind::Option,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoinSortMode {
    CoinId,
    Amount,
    CreatedHeight,
    SpentHeight,
    ClawbackTimestamp,
    ClawbackVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoinFilterMode {
    All,
    Selectable,
    /// The selectable coins, without those of expired partial offers. Those can only be spent
    /// through the maker's leaf of their puzzle, which is how the wallet reclaims them, so they
    /// stay locked for anything that builds its own spends from the coins it's given.
    Unlocked,
    Owned,
    Spent,
    Clawback,
}

#[derive(Debug, Clone, Copy)]
pub enum AssetFilter {
    Id(Bytes32),
    /// The token (XCH or CAT) with this asset ID. An NFT, DID or option with the ID matches
    /// nothing.
    Token(Bytes32),
    Nfts,
    Dids,
}

/// What the wallet holds of an asset, or of every asset of a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetBalance {
    /// The total of the coins the wallet owns, including those locked in offers and those a
    /// pending transaction is creating.
    pub owned: u128,
    /// The total of the coins that can be selected for a new transaction or offer, other than
    /// those of expired partial offers. Those are selectable too, but only the wallet can spend
    /// them, through the maker's leaf of their puzzle. See [`CoinFilterMode::Unlocked`].
    pub unlocked: u128,
    pub unlocked_coin_count: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct CoinRow {
    pub coin: Coin,
    pub p2_puzzle_hash: Bytes32,
    /// The hash of the coin's asset, which is all zeros for XCH
    pub asset_hash: Bytes32,
    pub kind: CoinKind,
    pub mempool_item_hash: Option<Bytes32>,
    pub offer_hash: Option<Bytes32>,
    /// Whether `offer_hash` is a partial offer that has expired, whose coin this is, and which
    /// can be selected, which reclaims it. It's false while the coin is also locked in an open
    /// normal offer, since `offer_hash` is that offer's hash then.
    pub offer_expired: bool,
    pub clawback_timestamp: Option<u64>,
    pub clawback_version: Option<u8>,
    pub clawback_is_sender: bool,
    pub clawback_is_receiver: bool,
    pub created_height: Option<u32>,
    pub spent_height: Option<u32>,
    pub created_timestamp: Option<u64>,
    pub spent_timestamp: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct UnsyncedCoin {
    pub coin_state: CoinState,
    pub is_asset_unsynced: bool,
    pub is_children_unsynced: bool,
}

impl Database {
    pub async fn coins_by_ids(&self, coin_ids: &[Bytes32]) -> Result<Vec<CoinRow>> {
        coins_by_ids(&self.pool, coin_ids).await
    }

    pub async fn coin_records(
        &self,
        asset_filter: AssetFilter,
        limit: u32,
        offset: u32,
        sort_mode: CoinSortMode,
        ascending: bool,
        filter_mode: CoinFilterMode,
    ) -> Result<(Vec<CoinRow>, u32)> {
        coin_records(
            &self.pool,
            asset_filter,
            limit,
            offset,
            sort_mode,
            ascending,
            filter_mode,
        )
        .await
    }

    pub async fn asset_balance(&self, asset_filter: AssetFilter) -> Result<AssetBalance> {
        let mut tx = self.read_tx().await?;
        asset_balance(&mut tx.tx, asset_filter).await
    }

    pub async fn are_coins_spendable(&self, coin_ids: &[Bytes32]) -> Result<bool> {
        are_coins_spendable(&self.pool, coin_ids, false).await
    }

    /// Whether the coins are spendable, and none of them is the coin of an expired partial
    /// offer, which can only be spent through the maker's leaf of its puzzle.
    pub async fn are_coins_unlocked(&self, coin_ids: &[Bytes32]) -> Result<bool> {
        are_coins_spendable(&self.pool, coin_ids, true).await
    }

    pub async fn total_coin_count(&self) -> Result<u32> {
        total_coin_count(&self.pool).await
    }

    /// The number of selectable XCH coins, other than those of expired partial offers.
    pub async fn unlocked_xch_coin_count(&self) -> Result<u32> {
        selectable_coin_count(&self.pool, Bytes32::default()).await
    }

    /// The number of selectable coins of a CAT, other than those of expired partial offers.
    pub async fn unlocked_cat_coin_count(&self, asset_id: Bytes32) -> Result<u32> {
        selectable_coin_count(&self.pool, asset_id).await
    }

    pub async fn synced_coin_count(&self) -> Result<u32> {
        synced_coin_count(&self.pool).await
    }

    pub async fn unsynced_coins(&self, limit: usize) -> Result<Vec<UnsyncedCoin>> {
        unsynced_coins(&self.pool, limit).await
    }

    pub async fn update_coin(
        &self,
        coin_id: Bytes32,
        asset_hash: Bytes32,
        p2_puzzle_hash: Bytes32,
    ) -> Result<()> {
        update_coin(&self.pool, coin_id, asset_hash, p2_puzzle_hash).await
    }

    pub async fn subscription_coin_ids(&self) -> Result<Vec<Bytes32>> {
        subscription_coin_ids(&self.pool).await
    }

    pub async fn xch_balance(&self) -> Result<u128> {
        token_balance(&self.pool, Bytes32::default()).await
    }

    pub async fn cat_balance(&self, asset_id: Bytes32) -> Result<u128> {
        token_balance(&self.pool, asset_id).await
    }

    pub async fn selectable_xch_balance(&self) -> Result<u128> {
        selectable_token_balance(&self.pool, Bytes32::default()).await
    }

    pub async fn selectable_cat_balance(&self, asset_id: Bytes32) -> Result<u128> {
        selectable_token_balance(&self.pool, asset_id).await
    }

    pub async fn selectable_xch_coins(&self) -> Result<Vec<Coin>> {
        selectable_xch_coins(&self.pool).await
    }

    pub async fn selectable_cat_coins(&self, asset_id: Bytes32) -> Result<Vec<Cat>> {
        selectable_cat_coins(&self.pool, asset_id).await
    }

    /// The ids of the selectable coins of an asset held by expired partial offers, which
    /// spending reclaims. XCH is the asset whose id is all zeros. These coins are also in
    /// [`Database::selectable_xch_coins`] or [`Database::selectable_cat_coins`].
    pub async fn reclaimable_coin_ids(&self, asset_id: Bytes32) -> Result<HashSet<Bytes32>> {
        reclaimable_coin_ids(&self.pool, asset_id).await
    }

    /// The id of the expired partial offer whose funds are in the coin, once the grace period
    /// after its expiration has passed, so that spending the coin reclaims them. It's `None`
    /// for the coin of an offer that can still be filled, or is still in the grace period. The
    /// coin may also be locked in an open normal offer, whose cancellation reclaims it too.
    pub async fn expired_partial_offer_holding_coin(
        &self,
        coin_id: Bytes32,
    ) -> Result<Option<Bytes32>> {
        expired_partial_offer_holding_coin(&self.pool, coin_id).await
    }

    /// The ids of the expired partial offers whose coins can be selected, which reclaims them.
    /// A coin that's also locked in an open normal offer, or being spent, isn't selectable.
    pub async fn reclaimable_partial_offer_ids(&self) -> Result<HashSet<Bytes32>> {
        reclaimable_partial_offer_ids(&self.pool).await
    }

    pub async fn coin_kind(&self, coin_id: Bytes32) -> Result<Option<CoinKind>> {
        coin_kind(&self.pool, coin_id).await
    }

    pub async fn xch_coin(&self, coin_id: Bytes32) -> Result<Option<Coin>> {
        xch_coin(&self.pool, coin_id).await
    }

    pub async fn cat_coin(&self, coin_id: Bytes32) -> Result<Option<Cat>> {
        cat_coin(&self.pool, coin_id).await
    }

    pub async fn did_coin(&self, coin_id: Bytes32) -> Result<Option<SerializedDid>> {
        did_coin(&self.pool, coin_id).await
    }

    pub async fn nft_coin(&self, coin_id: Bytes32) -> Result<Option<SerializedNft>> {
        nft_coin(&self.pool, coin_id).await
    }

    pub async fn option_coin(&self, coin_id: Bytes32) -> Result<Option<OptionContract>> {
        option_coin(&self.pool, coin_id).await
    }

    pub async fn did(&self, launcher_id: Bytes32) -> Result<Option<SerializedDid>> {
        did(&self.pool, launcher_id).await
    }

    pub async fn spendable_did(&self, launcher_id: Bytes32) -> Result<Option<SerializedDid>> {
        spendable_did(&self.pool, launcher_id).await
    }

    pub async fn nft(&self, launcher_id: Bytes32) -> Result<Option<SerializedNft>> {
        nft(&self.pool, launcher_id).await
    }

    pub async fn spendable_nft(&self, launcher_id: Bytes32) -> Result<Option<SerializedNft>> {
        spendable_nft(&self.pool, launcher_id).await
    }

    pub async fn option(&self, launcher_id: Bytes32) -> Result<Option<OptionContract>> {
        option(&self.pool, launcher_id).await
    }

    pub async fn spendable_option(&self, launcher_id: Bytes32) -> Result<Option<OptionContract>> {
        spendable_option(&self.pool, launcher_id).await
    }

    pub async fn underlying_coin_kind(&self, launcher_id: Bytes32) -> Result<Option<CoinKind>> {
        let launcher_id_ref = launcher_id.as_ref();

        let Some(row) = query!(
            "
            SELECT
                underlying_assets.kind, underlying_assets.id
            FROM coins
            INNER JOIN p2_options ON p2_options.p2_puzzle_id = coins.p2_puzzle_id
            INNER JOIN assets AS option_assets ON option_assets.id = p2_options.option_asset_id
            INNER JOIN assets AS underlying_assets ON underlying_assets.id = coins.asset_id
            WHERE option_assets.hash = ?
            ",
            launcher_id_ref
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };

        let kind: AssetKind = row.kind.convert()?;

        Ok(Some(match kind {
            AssetKind::Token => {
                if row.id == 0 {
                    CoinKind::Xch
                } else {
                    CoinKind::Cat
                }
            }
            AssetKind::Nft => CoinKind::Nft,
            AssetKind::Did => CoinKind::Did,
            AssetKind::Option => CoinKind::Option,
        }))
    }
}

impl DatabaseTx<'_> {
    pub async fn insert_coin(&mut self, coin_state: CoinState) -> Result<()> {
        insert_coin(&mut *self.tx, coin_state).await
    }

    pub async fn mark_coin_spent(&mut self, coin_id: Bytes32, spent_height: u32) -> Result<()> {
        mark_coin_spent(&mut *self.tx, coin_id, spent_height).await
    }

    pub async fn is_known_coin(&mut self, coin_id: Bytes32) -> Result<bool> {
        is_known_coin(&mut *self.tx, coin_id).await
    }

    /// The heights a coin was created and spent at, if the wallet knows about it. A coin which
    /// hasn't been created yet is one that a pending transaction will create.
    pub async fn coin_heights(&mut self, coin_id: Bytes32) -> Result<Option<CoinHeights>> {
        coin_heights(&mut *self.tx, coin_id).await
    }

    /// Whether the coin is known to be spent on chain, with the coins that its spend created
    /// looked up since.
    pub async fn is_coin_spent_with_children_synced(&mut self, coin_id: Bytes32) -> Result<bool> {
        let is_synced: Option<bool> = sqlx::query_scalar(
            "SELECT spent_height IS NOT NULL AND is_children_synced FROM coins WHERE hash = ?",
        )
        .bind(coin_id.as_ref())
        .fetch_optional(&mut *self.tx)
        .await?;

        Ok(is_synced.unwrap_or(false))
    }

    pub async fn update_coin(
        &mut self,
        coin_id: Bytes32,
        asset_hash: Bytes32,
        p2_puzzle_hash: Bytes32,
    ) -> Result<()> {
        update_coin(&mut *self.tx, coin_id, asset_hash, p2_puzzle_hash).await
    }

    pub async fn set_children_synced(&mut self, coin_id: Bytes32) -> Result<()> {
        set_children_synced(&mut *self.tx, coin_id).await
    }

    pub async fn set_transaction_children_unsynced(
        &mut self,
        mempool_item_id: Bytes32,
    ) -> Result<()> {
        set_transaction_children_unsynced(&mut *self.tx, mempool_item_id).await
    }

    pub async fn delete_coin(&mut self, coin_id: Bytes32) -> Result<()> {
        delete_coin(&mut *self.tx, coin_id).await
    }

    pub async fn insert_lineage_proof(
        &mut self,
        coin_id: Bytes32,
        lineage_proof: LineageProof,
    ) -> Result<()> {
        insert_lineage_proof(&mut *self.tx, coin_id, lineage_proof).await
    }
}

async fn are_coins_spendable(
    conn: impl SqliteExecutor<'_>,
    coin_ids: &[Bytes32],
    unlocked_only: bool,
) -> Result<bool> {
    if coin_ids.is_empty() {
        return Ok(false);
    }

    let mut query = sqlx::QueryBuilder::new(
        "
        SELECT COUNT(*) AS count
        FROM spendable_coins
        WHERE 1=1
        ",
    );

    if unlocked_only {
        query.push(" AND expired_partial_offer_hash IS NULL");
    }

    query.push(" AND coin_hash IN (");

    let mut separated = query.separated(", ");
    for coin_id in coin_ids {
        separated.push_bind(coin_id.to_vec());
    }
    separated.push_unseparated(")");

    let count: i64 = query.build().fetch_one(conn).await?.get("count");

    #[allow(clippy::cast_possible_wrap)]
    Ok(count == coin_ids.len() as i64)
}

async fn insert_coin(conn: impl SqliteExecutor<'_>, coin_state: CoinState) -> Result<()> {
    let hash = coin_state.coin.coin_id();
    let hash = hash.as_ref();
    let parent_coin_hash = coin_state.coin.parent_coin_info.as_ref();
    let puzzle_hash = coin_state.coin.puzzle_hash.as_ref();
    let amount = coin_state.coin.amount.to_be_bytes().to_vec();

    query!(
        "
        INSERT INTO coins
            (hash, parent_coin_hash, puzzle_hash, amount, created_height, spent_height)
        VALUES
            (?, ?, ?, ?, ?, ?)
        ON CONFLICT(hash) DO UPDATE SET
            created_height = excluded.created_height,
            spent_height = excluded.spent_height
        ",
        hash,
        parent_coin_hash,
        puzzle_hash,
        amount,
        coin_state.created_height,
        coin_state.spent_height,
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn mark_coin_spent(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
    spent_height: u32,
) -> Result<()> {
    let coin_id = coin_id.as_ref();

    query!(
        "UPDATE coins SET spent_height = ? WHERE hash = ? AND spent_height IS NULL",
        spent_height,
        coin_id
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn coin_heights(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<CoinHeights>> {
    let row = sqlx::query("SELECT created_height, spent_height FROM coins WHERE hash = ?")
        .bind(coin_id.as_ref())
        .fetch_optional(conn)
        .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let created_height: Option<i64> = row.try_get("created_height")?;
    let spent_height: Option<i64> = row.try_get("spent_height")?;

    Ok(Some(CoinHeights {
        created_height: created_height.map(u32::try_from).transpose()?,
        spent_height: spent_height.map(u32::try_from).transpose()?,
    }))
}

async fn is_known_coin(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<bool> {
    let coin_id_ref = coin_id.as_ref();

    let row = query!(
        "SELECT COUNT(*) AS count FROM coins WHERE hash = ?",
        coin_id_ref
    )
    .fetch_one(conn)
    .await?;

    Ok(row.count > 0)
}

async fn unsynced_coins(conn: impl SqliteExecutor<'_>, limit: usize) -> Result<Vec<UnsyncedCoin>> {
    let limit = i64::try_from(limit)?;

    query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, created_height, spent_height,
            (asset_id IS NULL) AS is_asset_unsynced,
            (spent_height IS NOT NULL AND is_children_synced = FALSE) AS is_children_unsynced
        FROM coins
        WHERE asset_id IS NULL OR (spent_height IS NOT NULL AND is_children_synced = FALSE)
        LIMIT ?
        ",
        limit
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(UnsyncedCoin {
            coin_state: CoinState::new(
                Coin::new(
                    row.parent_coin_hash.convert()?,
                    row.puzzle_hash.convert()?,
                    row.amount.convert()?,
                ),
                row.spent_height.convert()?,
                row.created_height.convert()?,
            ),
            is_asset_unsynced: row.is_asset_unsynced != 0,
            is_children_unsynced: row.is_children_unsynced != 0,
        })
    })
    .collect()
}

async fn delete_coin(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<()> {
    let coin_id_ref = coin_id.as_ref();

    query!("DELETE FROM coins WHERE hash = ?", coin_id_ref)
        .execute(conn)
        .await?;

    Ok(())
}

async fn update_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
    asset_hash: Bytes32,
    p2_puzzle_hash: Bytes32,
) -> Result<()> {
    let coin_id = coin_id.as_ref();
    let asset_hash = asset_hash.as_ref();
    let p2_puzzle_hash = p2_puzzle_hash.as_ref();

    query!(
        "
        UPDATE coins SET
            asset_id = (SELECT id FROM assets WHERE hash = ?),
            p2_puzzle_id = (SELECT id FROM p2_puzzles WHERE hash = ?)
        WHERE hash = ?
        ",
        asset_hash,
        p2_puzzle_hash,
        coin_id,
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn set_children_synced(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<()> {
    let coin_id = coin_id.as_ref();

    query!(
        "UPDATE coins SET is_children_synced = TRUE WHERE hash = ?",
        coin_id
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn set_transaction_children_unsynced(
    conn: impl SqliteExecutor<'_>,
    mempool_item_id: Bytes32,
) -> Result<()> {
    let mempool_item_id = mempool_item_id.as_ref();

    query!(
        "
        UPDATE coins SET is_children_synced = FALSE WHERE id IN (
            SELECT coin_id FROM mempool_coins
            INNER JOIN mempool_items ON mempool_items.id = mempool_coins.mempool_item_id
            WHERE mempool_items.hash = ? AND is_input = TRUE
        )
        ",
        mempool_item_id
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn insert_lineage_proof(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
    lineage_proof: LineageProof,
) -> Result<()> {
    let coin_id = coin_id.as_ref();
    let parent_parent_coin_hash = lineage_proof.parent_parent_coin_info.as_ref();
    let parent_inner_puzzle_hash = lineage_proof.parent_inner_puzzle_hash.as_ref();
    let parent_amount = lineage_proof.parent_amount.to_be_bytes().to_vec();

    query!(
        "INSERT OR IGNORE INTO lineage_proofs
            (coin_id, parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount)
        VALUES
            ((SELECT id FROM coins WHERE hash = ?), ?, ?, ?)
        ",
        coin_id,
        parent_parent_coin_hash,
        parent_inner_puzzle_hash,
        parent_amount,
    )
    .execute(conn)
    .await?;

    Ok(())
}

/// Unspent coins that are subscribed to by coin ID. XCH coins at public key (0), arbor (3) and
/// external (4) puzzles are left out, since sync subscribes to those puzzle hashes.
///
/// The current coins of partial offers are included even when their puzzle hasn't been
/// verified, which keeps them out of `wallet_coins`, since their spends are how fills and
/// claw backs are found.
async fn subscription_coin_ids(conn: impl SqliteExecutor<'_>) -> Result<Vec<Bytes32>> {
    sqlx::query(
        "
        SELECT coin_hash FROM wallet_coins
        WHERE spent_height IS NULL
        AND (asset_id != 0 OR p2_puzzle_kind NOT IN (0, 3, 4))
        UNION
        SELECT coins.hash AS coin_hash FROM partial_offers
        INNER JOIN coins ON coins.hash = partial_offers.coin_hash
        WHERE coins.spent_height IS NULL
        ",
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| row.get::<Vec<u8>, _>("coin_hash").convert())
    .collect()
}

async fn selectable_coin_count(conn: impl SqliteExecutor<'_>, asset_id: Bytes32) -> Result<u32> {
    let asset_id_ref = asset_id.as_ref();

    query!(
        "
        SELECT COUNT(*) AS count FROM selectable_coins
        WHERE asset_hash = ? AND expired_partial_offer_hash IS NULL
        ",
        asset_id_ref
    )
    .fetch_one(conn)
    .await?
    .count
    .convert()
}

async fn total_coin_count(conn: impl SqliteExecutor<'_>) -> Result<u32> {
    query!("SELECT COUNT(*) AS count FROM coins")
        .fetch_one(conn)
        .await?
        .count
        .convert()
}

async fn synced_coin_count(conn: impl SqliteExecutor<'_>) -> Result<u32> {
    query!(
        "
        SELECT COUNT(*) AS count FROM coins
        WHERE asset_id IS NOT NULL
        AND (spent_height IS NULL OR is_children_synced = TRUE)
        "
    )
    .fetch_one(conn)
    .await?
    .count
    .convert()
}

async fn token_balance(conn: impl SqliteExecutor<'_>, asset_id: Bytes32) -> Result<u128> {
    let (total, _) = coin_amounts(conn, "owned_coins", AssetFilter::Id(asset_id)).await?;
    Ok(total)
}

async fn selectable_token_balance(
    conn: impl SqliteExecutor<'_>,
    asset_id: Bytes32,
) -> Result<u128> {
    let (total, _) = coin_amounts(conn, "selectable_coins", AssetFilter::Id(asset_id)).await?;
    Ok(total)
}

async fn asset_balance(
    conn: &mut SqliteConnection,
    asset_filter: AssetFilter,
) -> Result<AssetBalance> {
    // Both views compare clawback and option expirations with the time each statement starts,
    // and every unlocked coin is also owned. Reading the unlocked coins first means a coin that
    // unlocks between the two statements, including the coin of an expired partial offer, is
    // counted in neither or only in owned, so the spendable total never exceeds the owned one.
    let (unlocked, unlocked_coin_count) =
        coin_amounts(&mut *conn, UNLOCKED_COINS, asset_filter).await?;
    let (owned, _) = coin_amounts(&mut *conn, "owned_coins", asset_filter).await?;

    Ok(AssetBalance {
        owned,
        unlocked,
        unlocked_coin_count,
    })
}

/// The selectable coins without those of expired partial offers. See [`CoinFilterMode::Unlocked`].
const UNLOCKED_COINS: &str = "(
    SELECT * FROM selectable_coins WHERE expired_partial_offer_hash IS NULL
) AS unlocked_coins";

/// The total amount and the number of the coins in a coin view that match the filter. Amounts
/// are stored as blobs, so they are added up here rather than in SQL.
async fn coin_amounts(
    conn: impl SqliteExecutor<'_>,
    table: &'static str,
    asset_filter: AssetFilter,
) -> Result<(u128, u32)> {
    let mut query = QueryBuilder::new(format!("SELECT amount FROM {table}"));
    push_asset_filter(&mut query, asset_filter);

    let rows = query.build().fetch_all(conn).await?;
    let count = rows.len().try_into()?;
    let mut total = 0u128;

    for row in rows {
        let amount: u64 = row.get::<Vec<u8>, _>("amount").convert()?;
        total += u128::from(amount);
    }

    Ok((total, count))
}

async fn coins_by_ids(conn: impl SqliteExecutor<'_>, coin_ids: &[Bytes32]) -> Result<Vec<CoinRow>> {
    let mut query = sqlx::QueryBuilder::new(
        "
       SELECT
            parent_coin_hash, puzzle_hash, amount, spent_height, created_height, p2_puzzle_hash,
            asset_hash, asset_kind, mempool_item_hash, offer_hash, created_timestamp, spent_timestamp,
            COALESCE(offer_hash = expired_partial_offer_hash, FALSE) AS offer_expired,
            clawback_expiration_seconds AS clawback_timestamp, clawback_version,
            clawback_sender_p2_puzzle_id, clawback_receiver_p2_puzzle_id
        FROM wallet_coins
        WHERE coin_hash IN (",
    );
    let mut separated = query.separated(", ");

    for coin_id in coin_ids {
        separated.push_bind(coin_id.to_vec());
    }
    separated.push_unseparated(")");

    let rows = query.build().fetch_all(conn).await?;

    let coins = rows
        .into_iter()
        .map(|row| {
            let asset_hash: Bytes32 = row.get::<Vec<u8>, _>("asset_hash").convert()?;
            let asset_kind: AssetKind = row.get::<i64, _>("asset_kind").convert()?;

            Ok(CoinRow {
                coin: Coin::new(
                    row.get::<Vec<u8>, _>("parent_coin_hash").convert()?,
                    row.get::<Vec<u8>, _>("puzzle_hash").convert()?,
                    row.get::<Vec<u8>, _>("amount").convert()?,
                ),
                p2_puzzle_hash: row.get::<Vec<u8>, _>("p2_puzzle_hash").convert()?,
                asset_hash,
                mempool_item_hash: row
                    .get::<Option<Vec<u8>>, _>("mempool_item_hash")
                    .map(Convert::convert)
                    .transpose()?,
                offer_hash: row
                    .get::<Option<Vec<u8>>, _>("offer_hash")
                    .map(Convert::convert)
                    .transpose()?,
                offer_expired: row.get::<bool, _>("offer_expired"),
                kind: CoinKind::from_asset(asset_kind, asset_hash),
                clawback_timestamp: row.get::<Option<i64>, _>("clawback_timestamp").convert()?,
                clawback_version: row.get::<Option<u8>, _>("clawback_version"),
                clawback_is_sender: row
                    .get::<Option<i64>, _>("clawback_sender_p2_puzzle_id")
                    .is_some(),
                clawback_is_receiver: row
                    .get::<Option<i64>, _>("clawback_receiver_p2_puzzle_id")
                    .is_some(),
                created_height: row.get::<Option<u32>, _>("created_height"),
                spent_height: row.get::<Option<u32>, _>("spent_height"),
                created_timestamp: row.get::<Option<i64>, _>("created_timestamp").convert()?,
                spent_timestamp: row.get::<Option<i64>, _>("spent_timestamp").convert()?,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(coins)
}

/// V1 stores a relative timelock and V2 an absolute expiration, so normalize both to the
/// unix time at which the clawback unlocks for sorting.
const CLAWBACK_UNLOCK_TIMESTAMP: &str = "CASE WHEN clawback_version = 1
    THEN created_timestamp + clawback_expiration_seconds
    ELSE clawback_expiration_seconds END";

async fn coin_records(
    conn: &SqlitePool,
    asset_filter: AssetFilter,
    limit: u32,
    offset: u32,
    sort_mode: CoinSortMode,
    ascending: bool,
    filter_mode: CoinFilterMode,
) -> Result<(Vec<CoinRow>, u32)> {
    let table = match filter_mode {
        CoinFilterMode::All => "wallet_coins",
        CoinFilterMode::Selectable => "selectable_coins",
        CoinFilterMode::Unlocked => UNLOCKED_COINS,
        CoinFilterMode::Owned => "owned_coins",
        CoinFilterMode::Spent => "spent_coins",
        CoinFilterMode::Clawback => "clawback_coins",
    };

    let mut query = QueryBuilder::new(format!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount,
            spent_height, created_height, p2_puzzle_hash,
            asset_hash, asset_kind, mempool_item_hash, offer_hash, created_timestamp, spent_timestamp,
            COALESCE(offer_hash = expired_partial_offer_hash, FALSE) AS offer_expired,
            clawback_expiration_seconds AS clawback_timestamp,
            clawback_version,
            clawback_sender_p2_puzzle_id, clawback_receiver_p2_puzzle_id,
            COUNT(*) OVER () AS total_count
        FROM {table}
        ",
    ));

    push_asset_filter(&mut query, asset_filter);

    query.push(" ORDER BY ");
    match sort_mode {
        CoinSortMode::CoinId if ascending => query.push("coin_hash ASC"),
        CoinSortMode::CoinId => query.push("coin_hash DESC"),
        CoinSortMode::Amount if ascending => query.push("amount ASC"),
        CoinSortMode::Amount => query.push("amount DESC"),
        CoinSortMode::CreatedHeight if ascending => query.push("created_height ASC NULLS LAST"),
        CoinSortMode::CreatedHeight => query.push("created_height DESC NULLS FIRST"),
        CoinSortMode::SpentHeight if ascending => query.push("spent_height ASC NULLS LAST"),
        CoinSortMode::SpentHeight => query.push("spent_height DESC NULLS FIRST"),
        CoinSortMode::ClawbackTimestamp if ascending => {
            query.push(format!("{CLAWBACK_UNLOCK_TIMESTAMP} ASC NULLS LAST"))
        }
        CoinSortMode::ClawbackTimestamp => {
            query.push(format!("{CLAWBACK_UNLOCK_TIMESTAMP} DESC NULLS FIRST"))
        }
        CoinSortMode::ClawbackVersion if ascending => query.push("clawback_version ASC"),
        CoinSortMode::ClawbackVersion => query.push("clawback_version DESC"),
    };

    // Ensure a stable order between pages when the sort column has ties
    query.push(", coin_hash ASC");

    query.push(" LIMIT ");
    query.push_bind(limit as i64);
    query.push(" OFFSET ");
    query.push_bind(offset as i64);

    let rows = query.build().fetch_all(conn).await?;
    let total_count = if let Some(row) = rows.first() {
        row.get::<i64, _>("total_count").try_into()?
    } else {
        // COUNT(*) OVER() has no row from which to read the total when the
        // requested offset is beyond the end of the filtered result set.
        // Run the equivalent count query so callers can recover to the last
        // available page.
        let mut count_query =
            QueryBuilder::new(format!("SELECT COUNT(*) AS total_count FROM {table}"));
        push_asset_filter(&mut count_query, asset_filter);

        count_query
            .build()
            .fetch_one(conn)
            .await?
            .get::<i64, _>("total_count")
            .try_into()?
    };
    let coins = rows
        .into_iter()
        .map(|row| {
            let asset_hash: Bytes32 = row.get::<Vec<u8>, _>("asset_hash").convert()?;
            let asset_kind: AssetKind = row.get::<i64, _>("asset_kind").convert()?;

            Ok(CoinRow {
                coin: Coin::new(
                    row.get::<Vec<u8>, _>("parent_coin_hash").convert()?,
                    row.get::<Vec<u8>, _>("puzzle_hash").convert()?,
                    row.get::<Vec<u8>, _>("amount").convert()?,
                ),
                p2_puzzle_hash: row.get::<Vec<u8>, _>("p2_puzzle_hash").convert()?,
                asset_hash,
                mempool_item_hash: row
                    .get::<Option<Vec<u8>>, _>("mempool_item_hash")
                    .map(Convert::convert)
                    .transpose()?,
                offer_hash: row
                    .get::<Option<Vec<u8>>, _>("offer_hash")
                    .map(Convert::convert)
                    .transpose()?,
                offer_expired: row.get::<bool, _>("offer_expired"),
                kind: CoinKind::from_asset(asset_kind, asset_hash),
                clawback_timestamp: row.get::<Option<i64>, _>("clawback_timestamp").convert()?,
                clawback_version: row.get::<Option<u8>, _>("clawback_version"),
                clawback_is_sender: row
                    .get::<Option<i64>, _>("clawback_sender_p2_puzzle_id")
                    .is_some(),
                clawback_is_receiver: row
                    .get::<Option<i64>, _>("clawback_receiver_p2_puzzle_id")
                    .is_some(),
                created_height: row.get::<Option<u32>, _>("created_height"),
                spent_height: row.get::<Option<u32>, _>("spent_height"),
                created_timestamp: row
                    .get::<Option<i64>, _>("created_timestamp")
                    .map(TryInto::try_into)
                    .transpose()?,
                spent_timestamp: row
                    .get::<Option<i64>, _>("spent_timestamp")
                    .map(TryInto::try_into)
                    .transpose()?,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok((coins, total_count))
}

fn push_asset_filter(query: &mut QueryBuilder<Sqlite>, asset_filter: AssetFilter) {
    match asset_filter {
        AssetFilter::Id(asset_id) => {
            query.push(" WHERE asset_hash = ");
            query.push_bind(asset_id.to_vec());
        }
        AssetFilter::Token(asset_id) => {
            query.push(" WHERE asset_kind = 0 AND asset_hash = ");
            query.push_bind(asset_id.to_vec());
        }
        AssetFilter::Nfts => {
            query.push(" WHERE asset_kind = 1");
        }
        AssetFilter::Dids => {
            query.push(" WHERE asset_kind = 2");
        }
    }
}

async fn selectable_xch_coins(conn: impl SqliteExecutor<'_>) -> Result<Vec<Coin>> {
    query!("SELECT parent_coin_hash, puzzle_hash, amount FROM selectable_coins WHERE asset_id = 0")
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|row| {
            Ok(Coin::new(
                row.parent_coin_hash.convert()?,
                row.puzzle_hash.convert()?,
                row.amount.convert()?,
            ))
        })
        .collect()
}

async fn selectable_cat_coins(
    conn: impl SqliteExecutor<'_>,
    asset_id: Bytes32,
) -> Result<Vec<Cat>> {
    let asset_id_ref = asset_id.as_ref();

    query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, asset_hidden_puzzle_hash,
            p2_puzzle_hash, parent_parent_coin_hash, parent_inner_puzzle_hash,
            parent_amount
        FROM selectable_coins
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = selectable_coins.coin_id
        WHERE asset_hash = ?
        ",
        asset_id_ref
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Cat::new(
            Coin::new(
                row.parent_coin_hash.convert()?,
                row.puzzle_hash.convert()?,
                row.amount.convert()?,
            ),
            Some(LineageProof {
                parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
                parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
                parent_amount: row.parent_amount.convert()?,
            }),
            CatInfo::new(
                asset_id,
                row.asset_hidden_puzzle_hash.convert()?,
                row.p2_puzzle_hash.convert()?,
            ),
        ))
    })
    .collect()
}

async fn reclaimable_coin_ids(
    conn: impl SqliteExecutor<'_>,
    asset_id: Bytes32,
) -> Result<HashSet<Bytes32>> {
    let asset_id_ref = asset_id.as_ref();

    query!(
        "
        SELECT coin_hash FROM selectable_coins
        WHERE asset_hash = ? AND expired_partial_offer_hash IS NOT NULL
        ",
        asset_id_ref
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| row.coin_hash.convert())
    .collect()
}

async fn expired_partial_offer_holding_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<Bytes32>> {
    let coin_id_ref = coin_id.as_ref();

    query_scalar!(
        "SELECT expired_partial_offer_hash FROM wallet_coins WHERE coin_hash = ? LIMIT 1",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    .flatten()
    .map(Convert::convert)
    .transpose()
}

async fn reclaimable_partial_offer_ids(conn: &SqlitePool) -> Result<HashSet<Bytes32>> {
    let grace_seconds = i64::try_from(PARTIAL_OFFER_RECLAIM_GRACE_SECONDS)?;

    // The offer queue calls this every few seconds, so it first checks the partial offers table
    // for offers whose coins could be reclaimed by now, and usually stops there, without
    // touching the coin views.
    let any_candidates = query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM partial_offers
            WHERE coin_hash IS NOT NULL
            AND price_numerator IS NOT NULL
            AND expiration_timestamp IS NOT NULL
            AND unixepoch() - ? >= expiration_timestamp
        ) AS "any_candidates!: bool"
        "#,
        grace_seconds
    )
    .fetch_one(conn)
    .await?;

    if !any_candidates {
        return Ok(HashSet::new());
    }

    // The coin views decide which of those coins are reclaimable. The subquery only narrows
    // the coins they're asked about.
    query_scalar!(
        r#"
        SELECT DISTINCT expired_partial_offer_hash AS "expired_partial_offer_hash!"
        FROM selectable_coins
        WHERE expired_partial_offer_hash IS NOT NULL
        AND coin_hash IN (
            SELECT coin_hash FROM partial_offers
            WHERE coin_hash IS NOT NULL
            AND expiration_timestamp IS NOT NULL
            AND unixepoch() - ? >= expiration_timestamp
        )
        "#,
        grace_seconds
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Convert::convert)
    .collect()
}

async fn coin_kind(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<Option<CoinKind>> {
    let coin_id_ref = coin_id.as_ref();

    let Some(row) = query!(
        "SELECT asset_id, kind FROM coins INNER JOIN assets ON assets.id = asset_id WHERE coins.hash = ?",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    let Some(asset_id) = row.asset_id else {
        return Err(DatabaseError::InvalidEnumVariant);
    };

    let kind: AssetKind = row.kind.convert()?;

    Ok(Some(match kind {
        AssetKind::Token => {
            if asset_id == 0 {
                CoinKind::Xch
            } else {
                CoinKind::Cat
            }
        }
        AssetKind::Nft => CoinKind::Nft,
        AssetKind::Did => CoinKind::Did,
        AssetKind::Option => CoinKind::Option,
    }))
}

async fn xch_coin(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<Option<Coin>> {
    let coin_id_ref = coin_id.as_ref();

    let Some(row) = query!(
        "
        SELECT parent_coin_hash, puzzle_hash, amount
        FROM wallet_coins
        WHERE coin_hash = ? AND asset_id = 0
        ",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(Coin::new(
        row.parent_coin_hash.convert()?,
        row.puzzle_hash.convert()?,
        row.amount.convert()?,
    )))
}

async fn cat_coin(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<Option<Cat>> {
    let coin_id_ref = coin_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, asset_hidden_puzzle_hash,
            p2_puzzle_hash, parent_parent_coin_hash, parent_inner_puzzle_hash,
            parent_amount, asset_hash AS asset_id
        FROM wallet_coins
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE coin_hash = ?
        ",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(Cat::new(
        Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        Some(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        CatInfo::new(
            row.asset_id.convert()?,
            row.asset_hidden_puzzle_hash.convert()?,
            row.p2_puzzle_hash.convert()?,
        ),
    )))
}

async fn did_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<SerializedDid>> {
    let coin_id_ref = coin_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id, recovery_list_hash, num_verifications_required, metadata
        FROM wallet_coins
        INNER JOIN dids ON dids.asset_id = wallet_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE coin_hash = ?
        ",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SerializedDid {
        coin: Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        info: SerializedDidInfo {
            launcher_id: row.launcher_id.convert()?,
            recovery_list_hash: row.recovery_list_hash.convert()?,
            num_verifications_required: row.num_verifications_required.convert()?,
            metadata: row.metadata.into(),
            p2_puzzle_hash: row.p2_puzzle_hash.convert()?,
        },
    }))
}

async fn nft_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<SerializedNft>> {
    let coin_id_ref = coin_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id, metadata, metadata_updater_puzzle_hash,
            owner_hash, royalty_puzzle_hash, royalty_basis_points
        FROM wallet_coins
        INNER JOIN nfts ON nfts.asset_id = wallet_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE coin_hash = ?
        ",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SerializedNft {
        coin: Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        info: SerializedNftInfo {
            launcher_id: row.launcher_id.convert()?,
            metadata: row.metadata.into(),
            metadata_updater_puzzle_hash: row.metadata_updater_puzzle_hash.convert()?,
            current_owner: row.owner_hash.convert()?,
            royalty_puzzle_hash: row.royalty_puzzle_hash.convert()?,
            royalty_basis_points: row.royalty_basis_points.convert()?,
            p2_puzzle_hash: row.p2_puzzle_hash.convert()?,
        },
    }))
}

async fn option_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<OptionContract>> {
    let coin_id_ref = coin_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id,
            (SELECT hash FROM coins WHERE id = underlying_coin_id) AS underlying_coin_hash,
            underlying_delegated_puzzle_hash
        FROM wallet_coins
        INNER JOIN options ON options.asset_id = wallet_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE coin_hash = ?
        ",
        coin_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(OptionContract::new(
        Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        OptionInfo::new(
            row.launcher_id.convert()?,
            row.underlying_coin_hash.convert()?,
            row.underlying_delegated_puzzle_hash.convert()?,
            row.p2_puzzle_hash.convert()?,
        ),
    )))
}

async fn did(conn: impl SqliteExecutor<'_>, launcher_id: Bytes32) -> Result<Option<SerializedDid>> {
    let launcher_id_ref = launcher_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id, recovery_list_hash, num_verifications_required, metadata
        FROM wallet_coins
        INNER JOIN dids ON dids.asset_id = wallet_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE asset_hash = ? AND spent_height IS NULL
        ",
        launcher_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SerializedDid {
        coin: Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        info: SerializedDidInfo {
            launcher_id: row.launcher_id.convert()?,
            recovery_list_hash: row.recovery_list_hash.convert()?,
            num_verifications_required: row.num_verifications_required.convert()?,
            metadata: row.metadata.into(),
            p2_puzzle_hash: row.p2_puzzle_hash.convert()?,
        },
    }))
}

async fn spendable_did(
    conn: impl SqliteExecutor<'_>,
    launcher_id: Bytes32,
) -> Result<Option<SerializedDid>> {
    let launcher_id_ref = launcher_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id, recovery_list_hash, num_verifications_required, metadata
        FROM spendable_coins
        INNER JOIN dids ON dids.asset_id = spendable_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = spendable_coins.coin_id
        WHERE asset_hash = ?
        ",
        launcher_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SerializedDid {
        coin: Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        info: SerializedDidInfo {
            launcher_id: row.launcher_id.convert()?,
            recovery_list_hash: row.recovery_list_hash.convert()?,
            num_verifications_required: row.num_verifications_required.convert()?,
            metadata: row.metadata.into(),
            p2_puzzle_hash: row.p2_puzzle_hash.convert()?,
        },
    }))
}

async fn nft(conn: impl SqliteExecutor<'_>, launcher_id: Bytes32) -> Result<Option<SerializedNft>> {
    let launcher_id_ref = launcher_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id, metadata, metadata_updater_puzzle_hash,
            owner_hash, royalty_puzzle_hash, royalty_basis_points
        FROM wallet_coins
        INNER JOIN nfts ON nfts.asset_id = wallet_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE asset_hash = ? AND spent_height IS NULL
        ",
        launcher_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SerializedNft {
        coin: Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        info: SerializedNftInfo {
            launcher_id: row.launcher_id.convert()?,
            metadata: row.metadata.into(),
            metadata_updater_puzzle_hash: row.metadata_updater_puzzle_hash.convert()?,
            current_owner: row.owner_hash.convert()?,
            royalty_puzzle_hash: row.royalty_puzzle_hash.convert()?,
            royalty_basis_points: row.royalty_basis_points.convert()?,
            p2_puzzle_hash: row.p2_puzzle_hash.convert()?,
        },
    }))
}

async fn spendable_nft(
    conn: impl SqliteExecutor<'_>,
    launcher_id: Bytes32,
) -> Result<Option<SerializedNft>> {
    let launcher_id_ref = launcher_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id, metadata, metadata_updater_puzzle_hash,
            owner_hash, royalty_puzzle_hash, royalty_basis_points
        FROM spendable_coins
        INNER JOIN nfts ON nfts.asset_id = spendable_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = spendable_coins.coin_id
        WHERE asset_hash = ?
        ",
        launcher_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SerializedNft {
        coin: Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        proof: Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        info: SerializedNftInfo {
            launcher_id: row.launcher_id.convert()?,
            metadata: row.metadata.into(),
            metadata_updater_puzzle_hash: row.metadata_updater_puzzle_hash.convert()?,
            current_owner: row.owner_hash.convert()?,
            royalty_puzzle_hash: row.royalty_puzzle_hash.convert()?,
            royalty_basis_points: row.royalty_basis_points.convert()?,
            p2_puzzle_hash: row.p2_puzzle_hash.convert()?,
        },
    }))
}

async fn option(
    conn: impl SqliteExecutor<'_>,
    launcher_id: Bytes32,
) -> Result<Option<OptionContract>> {
    let launcher_id_ref = launcher_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id,
            (SELECT hash FROM coins WHERE id = underlying_coin_id) AS underlying_coin_hash,
            underlying_delegated_puzzle_hash
        FROM wallet_coins
        INNER JOIN options ON options.asset_id = wallet_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = wallet_coins.coin_id
        WHERE asset_hash = ? AND spent_height IS NULL
        ",
        launcher_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(OptionContract::new(
        Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        OptionInfo::new(
            row.launcher_id.convert()?,
            row.underlying_coin_hash.convert()?,
            row.underlying_delegated_puzzle_hash.convert()?,
            row.p2_puzzle_hash.convert()?,
        ),
    )))
}

async fn spendable_option(
    conn: impl SqliteExecutor<'_>,
    launcher_id: Bytes32,
) -> Result<Option<OptionContract>> {
    let launcher_id_ref = launcher_id.as_ref();

    let Some(row) = query!(
        "
        SELECT
            parent_coin_hash, puzzle_hash, amount, p2_puzzle_hash,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount,
            asset_hash AS launcher_id,
            (SELECT hash FROM coins WHERE id = underlying_coin_id) AS underlying_coin_hash,
            underlying_delegated_puzzle_hash
        FROM spendable_coins
        INNER JOIN options ON options.asset_id = spendable_coins.asset_id
        INNER JOIN lineage_proofs ON lineage_proofs.coin_id = spendable_coins.coin_id
        WHERE asset_hash = ?
        ",
        launcher_id_ref
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(OptionContract::new(
        Coin::new(
            row.parent_coin_hash.convert()?,
            row.puzzle_hash.convert()?,
            row.amount.convert()?,
        ),
        Proof::Lineage(LineageProof {
            parent_parent_coin_info: row.parent_parent_coin_hash.convert()?,
            parent_inner_puzzle_hash: row.parent_inner_puzzle_hash.convert()?,
            parent_amount: row.parent_amount.convert()?,
        }),
        OptionInfo::new(
            row.launcher_id.convert()?,
            row.underlying_coin_hash.convert()?,
            row.underlying_delegated_puzzle_hash.convert()?,
            row.p2_puzzle_hash.convert()?,
        ),
    )))
}
