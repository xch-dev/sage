use chia_wallet_sdk::prelude::*;
use sqlx::{QueryBuilder, Row, Sqlite, SqliteExecutor, SqlitePool};

use crate::{Asset, Convert, Database, DatabaseTx, PartialOfferRow, Result, partial_offer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum OfferStatus {
    Pending = 0,
    Active = 1,
    Completed = 2,
    Cancelled = 3,
    Expired = 4,
}

#[derive(Debug, Clone)]
pub struct OfferRow {
    pub offer_id: Bytes32,
    pub encoded_offer: String,
    pub expiration_height: Option<u32>,
    pub expiration_timestamp: Option<u64>,
    pub fee: u64,
    pub status: OfferStatus,
    pub inserted_timestamp: u64,
}

#[derive(Debug, Clone)]
pub struct OfferedAsset {
    pub offer_id: Bytes32,
    pub asset: Asset,
    pub is_requested: bool,
    pub amount: u64,
    pub royalty: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OfferSearchSide {
    #[default]
    Any,
    Offered,
    Requested,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OfferSortColumn {
    #[default]
    Created,
    Expiration,
}

/// Whether an offer is a normal offer, or a CHIP-0052 partial offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferKind {
    Normal,
    Partial,
}

/// An offer of either kind, as listed on a page of offers.
#[derive(Debug, Clone)]
pub enum OfferListRow {
    Normal(OfferRow),
    Partial(Box<PartialOfferRow>),
}

impl OfferListRow {
    pub fn offer_id(&self) -> Bytes32 {
        match self {
            Self::Normal(offer) => offer.offer_id,
            Self::Partial(offer) => offer.offer_id,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OffersPageParams {
    pub kind: Option<OfferKind>,
    pub status: Option<OfferStatus>,
    pub find_text: Option<String>,
    pub find_id: Option<Bytes32>,
    pub side: OfferSearchSide,
    pub sort: OfferSortColumn,
    pub ascending: bool,
    pub limit: Option<u32>,
    pub offset: u32,
}

impl Database {
    pub async fn offer(&self, offer_id: Bytes32) -> Result<Option<OfferRow>> {
        offer(&self.pool, offer_id).await
    }

    pub async fn offer_assets(&self, offer_id: Bytes32) -> Result<Vec<OfferedAsset>> {
        offer_assets(&self.pool, offer_id).await
    }

    pub async fn delete_offer(&self, offer_id: Bytes32) -> Result<()> {
        delete_offer(&self.pool, offer_id).await
    }

    pub async fn offers(&self, status: Option<OfferStatus>) -> Result<Vec<OfferRow>> {
        offers(&self.pool, status, None).await
    }

    /// A page of the wallet's offers of both kinds, in one list.
    pub async fn offers_page(&self, params: OffersPageParams) -> Result<(Vec<OfferListRow>, u32)> {
        offers_page(&self.pool, params).await
    }

    pub async fn update_offer_status(&self, offer_id: Bytes32, status: OfferStatus) -> Result<()> {
        update_offer_status(&self.pool, offer_id, status).await
    }

    pub async fn offers_for_asset(
        &self,
        asset_id: Bytes32,
        status: Option<OfferStatus>,
    ) -> Result<Vec<OfferRow>> {
        offers(&self.pool, status, Some(asset_id)).await
    }
}

impl DatabaseTx<'_> {
    pub async fn insert_offer(&mut self, offer: OfferRow) -> Result<()> {
        insert_offer(&mut *self.tx, offer).await
    }

    pub async fn insert_offered_coin(&mut self, offer_id: Bytes32, coin_id: Bytes32) -> Result<()> {
        insert_offered_coin(&mut *self.tx, offer_id, coin_id).await
    }

    pub async fn insert_offer_asset(
        &mut self,
        offer_id: Bytes32,
        asset_id: Bytes32,
        amount: u64,
        royalty: u64,
        is_requested: bool,
    ) -> Result<()> {
        insert_offer_asset(
            &mut *self.tx,
            offer_id,
            asset_id,
            amount,
            royalty,
            is_requested,
        )
        .await
    }

    pub async fn update_offer_status(
        &mut self,
        offer_id: Bytes32,
        status: OfferStatus,
    ) -> Result<()> {
        update_offer_status(&mut *self.tx, offer_id, status).await
    }

    pub async fn offers_for_asset(
        &mut self,
        asset_id: Bytes32,
        status: Option<OfferStatus>,
    ) -> Result<Vec<OfferRow>> {
        offers(&mut *self.tx, status, Some(asset_id)).await
    }
}

async fn offer_assets(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
) -> Result<Vec<OfferedAsset>> {
    let offer_id_ref = offer_id.as_ref();

    let rows = sqlx::query!(
        "
        SELECT
            offers.hash as offer_id, assets.hash as asset_id,
            amount, royalty, is_requested, 
            assets.description, assets.is_sensitive_content,
            assets.is_visible, assets.icon_url, assets.name,
            assets.ticker, assets.precision, assets.kind,
            assets.hidden_puzzle_hash
        FROM offer_assets 
        INNER JOIN assets ON offer_assets.asset_id = assets.id
        INNER JOIN offers ON offer_assets.offer_id = offers.id
        WHERE offers.hash = ?
        ",
        offer_id_ref
    )
    .fetch_all(conn)
    .await?;

    rows.into_iter()
        .map(|row| {
            Ok(OfferedAsset {
                offer_id: row.offer_id.convert()?,
                asset: Asset {
                    hash: row.asset_id.convert()?,
                    description: row.description,
                    is_sensitive_content: row.is_sensitive_content,
                    is_visible: row.is_visible,
                    icon_url: row.icon_url,
                    kind: row.kind.convert()?,
                    name: row.name,
                    ticker: row.ticker,
                    precision: row.precision.convert()?,
                    hidden_puzzle_hash: row.hidden_puzzle_hash.convert()?,
                },
                amount: row.amount.convert()?,
                royalty: row.royalty.convert()?,
                is_requested: row.is_requested,
            })
        })
        .collect()
}

async fn insert_offer(conn: impl SqliteExecutor<'_>, offer: OfferRow) -> Result<()> {
    let offer_id_ref = offer.offer_id.as_ref();

    let expiration_height: Option<i64> = offer.expiration_height.map(Into::into);
    let expiration_timestamp: Option<i64> = offer
        .expiration_timestamp
        .map(TryInto::try_into)
        .transpose()?;
    let inserted_timestamp: i64 = offer.inserted_timestamp.try_into()?;
    let fee = offer.fee.to_be_bytes().to_vec();

    sqlx::query(
        "
        INSERT OR IGNORE INTO offers (
            hash, encoded_offer, fee, status,
            expiration_height, expiration_timestamp, inserted_timestamp
        )
        VALUES (?, ?, ?, ?, ?, ?, ?)
        ",
    )
    .bind(offer_id_ref)
    .bind(offer.encoded_offer)
    .bind(fee)
    .bind(offer.status as u8)
    .bind(expiration_height)
    .bind(expiration_timestamp)
    .bind(inserted_timestamp)
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert_offer_asset(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
    asset_id: Bytes32,
    amount: u64,
    royalty: u64,
    is_requested: bool,
) -> Result<()> {
    let offer_id_ref = offer_id.as_ref();
    let asset_id_ref = asset_id.as_ref();

    let amount = amount.to_be_bytes().to_vec();
    let royalty = royalty.to_be_bytes().to_vec();

    sqlx::query(
        "
        INSERT OR IGNORE INTO offer_assets (offer_id, asset_id, amount, royalty, is_requested) 
        VALUES (
            (SELECT id FROM offers WHERE hash = ?), 
            (SELECT id FROM assets WHERE hash = ?), 
            ?, ?, ?
        )
        ",
    )
    .bind(offer_id_ref)
    .bind(asset_id_ref)
    .bind(amount)
    .bind(royalty)
    .bind(is_requested)
    .execute(conn)
    .await?;

    Ok(())
}

async fn insert_offered_coin(
    conn: impl SqliteExecutor<'_>,
    offer_hash: Bytes32,
    coin_hash: Bytes32,
) -> Result<()> {
    let offer_id_ref = offer_hash.as_ref();
    let coin_hash_ref = coin_hash.as_ref();
    sqlx::query(
        "INSERT OR IGNORE INTO offer_coins (offer_id, coin_id) 
        VALUES ((SELECT id FROM offers WHERE hash = ?), (SELECT id FROM coins WHERE hash = ?))",
    )
    .bind(offer_id_ref)
    .bind(coin_hash_ref)
    .execute(conn)
    .await?;

    Ok(())
}

async fn offer(conn: impl SqliteExecutor<'_>, offer_id: Bytes32) -> Result<Option<OfferRow>> {
    let offer_id_ref = offer_id.as_ref();
    let row = sqlx::query!(
        "SELECT
            hash as offer_id,
            encoded_offer,
            fee,
            status,
            expiration_height,
            expiration_timestamp,
            inserted_timestamp
        FROM offers WHERE hash = ?",
        offer_id_ref
    )
    .fetch_optional(conn)
    .await?;

    row.map(|row| {
        Ok(OfferRow {
            offer_id: row.offer_id.convert()?,
            encoded_offer: row.encoded_offer,
            expiration_height: row.expiration_height.map(|h| h as u32),
            expiration_timestamp: row.expiration_timestamp.map(|t| t as u64),
            fee: row.fee.convert()?,
            status: offer_status(row.status)?,
            inserted_timestamp: row.inserted_timestamp as u64,
        })
    })
    .transpose()
}

async fn offers(
    conn: impl SqliteExecutor<'_>,
    status: Option<OfferStatus>,
    asset_id: Option<Bytes32>,
) -> Result<Vec<OfferRow>> {
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT hash, encoded_offer, fee, status, expiration_height,
                expiration_timestamp, inserted_timestamp
         FROM offers WHERE 1=1",
    );

    // An `OR ? IS NULL` here makes SQLite scan the full history on every queue poll.
    if let Some(status) = status {
        query.push(" AND status = ").push_bind(status as u8);
    }

    if let Some(asset_id) = asset_id {
        // Start from the status index when polling active offers, or from the asset
        // index across all statuses. Both return an offer once if it has the asset twice.
        if status.is_some() {
            query.push(" AND EXISTS (SELECT 1 FROM offer_assets WHERE offer_id = offers.id AND ");
        } else {
            query.push(" AND id IN (SELECT offer_id FROM offer_assets WHERE ");
        }
        query
            .push("asset_id = (SELECT id FROM assets WHERE hash = ")
            .push_bind(asset_id.to_vec())
            .push("))");
    }

    query.push(" ORDER BY inserted_timestamp DESC, id ASC");
    let rows = query.build().fetch_all(conn).await?;
    rows.into_iter()
        .map(|row| {
            Ok(OfferRow {
                offer_id: row.try_get::<Vec<u8>, _>("hash")?.convert()?,
                encoded_offer: row.try_get("encoded_offer")?,
                expiration_height: row.try_get("expiration_height")?,
                expiration_timestamp: row.try_get("expiration_timestamp")?,
                fee: row.try_get::<Vec<u8>, _>("fee")?.convert()?,
                status: offer_status(row.try_get("status")?)?,
                inserted_timestamp: row.try_get("inserted_timestamp")?,
            })
        })
        .collect()
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub(crate) fn offer_status(value: i64) -> Result<OfferStatus> {
    Ok(match value {
        0 => OfferStatus::Pending,
        1 => OfferStatus::Active,
        2 => OfferStatus::Completed,
        3 => OfferStatus::Cancelled,
        4 => OfferStatus::Expired,
        _ => return Err(crate::DatabaseError::InvalidEnumVariant),
    })
}

/// Appends the search condition of an offers page to the normal offers branch.
fn push_offer_search(
    query: &mut QueryBuilder<Sqlite>,
    find_text: Option<&str>,
    find_id: Option<Bytes32>,
    side: OfferSearchSide,
) {
    query.push(" AND (");

    if let Some(find_id) = find_id {
        query.push("offers.hash = ");
        query.push_bind(find_id.to_vec());
        query.push(" OR ");
    }

    // Driving from offer_assets lets exact matches use the unique hash indexes.
    query.push(
        "offers.id IN (
            SELECT oa.offer_id FROM offer_assets oa
            INNER JOIN assets a ON a.id = oa.asset_id
            WHERE ",
    );

    match side {
        OfferSearchSide::Any => {}
        OfferSearchSide::Offered => {
            query.push("oa.is_requested = 0 AND ");
        }
        OfferSearchSide::Requested => {
            query.push("oa.is_requested = 1 AND ");
        }
    }

    query.push("(0");

    if let Some(find_text) = find_text {
        let pattern = format!("%{}%", escape_like(find_text));
        query.push(" OR a.name LIKE ");
        query.push_bind(pattern.clone());
        query.push(" ESCAPE '\\' OR a.ticker LIKE ");
        query.push_bind(pattern);
        query.push(" ESCAPE '\\'");
    }

    if let Some(find_id) = find_id {
        query.push(" OR a.hash = ");
        query.push_bind(find_id.to_vec());
    }

    query.push(")))");
}

/// Appends the search condition of an offers page to the partial offers branch, which has one
/// asset on each side, stored by its hash.
fn push_partial_offer_search(
    query: &mut QueryBuilder<Sqlite>,
    find_text: Option<&str>,
    find_id: Option<Bytes32>,
    side: OfferSearchSide,
) {
    query.push(" AND (0");

    if let Some(find_id) = find_id {
        query.push(" OR partial_offers.hash = ");
        query.push_bind(find_id.to_vec());
        query.push(" OR partial_offers.coin_hash = ");
        query.push_bind(find_id.to_vec());
    }

    let columns: &[&str] = match side {
        OfferSearchSide::Any => &["offered_asset_hash", "requested_asset_hash"],
        OfferSearchSide::Offered => &["offered_asset_hash"],
        OfferSearchSide::Requested => &["requested_asset_hash"],
    };

    for column in columns {
        if let Some(find_id) = find_id {
            query.push(format!(" OR partial_offers.{column} = "));
            query.push_bind(find_id.to_vec());
        }

        if let Some(find_text) = find_text {
            let pattern = format!("%{}%", escape_like(find_text));
            query.push(format!(
                " OR EXISTS (
                    SELECT 1 FROM assets a WHERE a.hash = partial_offers.{column}
                    AND (a.name LIKE "
            ));
            query.push_bind(pattern.clone());
            query.push(" ESCAPE '\\' OR a.ticker LIKE ");
            query.push_bind(pattern);
            query.push(" ESCAPE '\\'))");
        }
    }

    query.push(")");
}

async fn offers_page(
    pool: &SqlitePool,
    params: OffersPageParams,
) -> Result<(Vec<OfferListRow>, u32)> {
    let find_text = params
        .find_text
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let has_search = find_text.is_some() || params.find_id.is_some();

    // Both kinds of offer are paged together, so the page is found from the columns they share,
    // and each offer on it is then loaded from its own table.
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT kind, hash, COUNT(*) OVER() AS total_count FROM (
            SELECT
                0 AS kind, offers.id AS row_id, hash, expiration_timestamp, inserted_timestamp
            FROM offers
            WHERE 1=1",
    );

    if params.kind == Some(OfferKind::Partial) {
        query.push(" AND 0");
    }

    if let Some(status) = params.status {
        query.push(" AND status = ");
        query.push_bind(status as u8);
    }

    if has_search {
        push_offer_search(&mut query, find_text, params.find_id, params.side);
    }

    query.push(
        " UNION ALL
            SELECT
                1 AS kind, partial_offers.id AS row_id, hash, expiration_timestamp,
                COALESCE(
                    (
                        SELECT blocks.timestamp FROM coins
                        INNER JOIN blocks ON blocks.height = coins.created_height
                        WHERE coins.hash = partial_offers.hash
                    ),
                    inserted_timestamp
                ) AS inserted_timestamp
            FROM partial_offers
            WHERE 1=1",
    );

    if params.kind == Some(OfferKind::Normal) {
        query.push(" AND 0");
    }

    if let Some(status) = params.status {
        query.push(" AND status = ");
        query.push_bind(status as u8);
    }

    if has_search {
        push_partial_offer_search(&mut query, find_text, params.find_id, params.side);
    }

    query.push(")");

    let direction = if params.ascending { "ASC" } else { "DESC" };

    match params.sort {
        OfferSortColumn::Created => {
            query.push(format!(
                " ORDER BY inserted_timestamp {direction}, kind {direction}, row_id {direction}"
            ));
        }
        OfferSortColumn::Expiration => {
            query.push(format!(
                " ORDER BY expiration_timestamp IS NULL, expiration_timestamp {direction},
                  inserted_timestamp DESC, kind DESC, row_id DESC"
            ));
        }
    }

    if params.limit.is_some() || params.offset > 0 {
        // SQLite requires LIMIT before OFFSET; -1 means unlimited.
        query.push(" LIMIT ");
        query.push_bind(params.limit.map_or(-1, i64::from));
        query.push(" OFFSET ");
        query.push_bind(params.offset);
    }

    let rows = query.build().fetch_all(pool).await?;

    let total = rows
        .first()
        .map_or(Ok(0), |row| row.get::<i64, _>("total_count").try_into())?;

    let mut offers = Vec::with_capacity(rows.len());

    for row in rows {
        let offer_id: Bytes32 = row.get::<Vec<u8>, _>("hash").convert()?;

        // An offer that was deleted since the page was found is left out.
        if row.get::<i64, _>("kind") == 0 {
            if let Some(offer) = offer(pool, offer_id).await? {
                offers.push(OfferListRow::Normal(offer));
            }
        } else if let Some(offer) = partial_offer(pool, offer_id).await? {
            offers.push(OfferListRow::Partial(Box::new(offer)));
        }
    }

    Ok((offers, total))
}

async fn delete_offer(conn: impl SqliteExecutor<'_>, offer_id: Bytes32) -> Result<()> {
    let offer_id_ref = offer_id.as_ref();
    sqlx::query("DELETE FROM offers WHERE hash = ?")
        .bind(offer_id_ref)
        .execute(conn)
        .await?;
    Ok(())
}

async fn update_offer_status(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
    status: OfferStatus,
) -> Result<()> {
    let offer_id_bytes = offer_id.to_vec();
    sqlx::query("UPDATE offers SET status = ? WHERE hash = ?")
        .bind(status as u8)
        .bind(&offer_id_bytes)
        .execute(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chia_wallet_sdk::driver::PartialOfferAsset;
    use sqlx::sqlite::SqlitePoolOptions;

    use crate::PartialOfferFillRow;

    const SPACE: Bytes32 = Bytes32::new([0xa1; 32]);
    const MARMOT: Bytes32 = Bytes32::new([0xb2; 32]);
    const PURE: Bytes32 = Bytes32::new([0xc3; 32]);

    async fn setup() -> Database {
        // One connection so every query sees the same in-memory database.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("../../migrations").run(&pool).await.unwrap();
        let db = Database::new(pool);

        for (hash, name, ticker) in [
            (SPACE, "Spacebucks", "SBX"),
            (MARMOT, "Marmot Coin", "MRMT"),
            (PURE, "100%_Pure", "PURE"),
        ] {
            sqlx::query(
                "INSERT INTO assets (hash, kind, name, ticker, precision, is_visible)
                 VALUES (?, 0, ?, ?, 3, 1)",
            )
            .bind(hash.to_vec())
            .bind(name)
            .bind(ticker)
            .execute(&db.pool)
            .await
            .unwrap();
        }

        // id, status, inserted, expiration, offered, requested
        for (id, status, inserted, expiration, offered, requested) in [
            (1, OfferStatus::Active, 100, Some(5000), SPACE, MARMOT),
            (2, OfferStatus::Completed, 200, None, MARMOT, PURE),
            (3, OfferStatus::Active, 300, Some(4000), PURE, SPACE),
            (4, OfferStatus::Cancelled, 300, Some(6000), MARMOT, SPACE),
        ] {
            insert_test_offer(&db, id, status, inserted, expiration, offered, requested).await;
        }

        db
    }

    async fn insert_test_offer(
        db: &Database,
        id: u8,
        status: OfferStatus,
        inserted: u64,
        expiration: Option<u64>,
        offered: Bytes32,
        requested: Bytes32,
    ) {
        let offer_id = Bytes32::new([id; 32]);
        let mut tx = db.tx().await.unwrap();
        tx.insert_offer(OfferRow {
            offer_id,
            encoded_offer: format!("offer{id}"),
            expiration_height: None,
            expiration_timestamp: expiration,
            fee: 0,
            status,
            inserted_timestamp: inserted,
        })
        .await
        .unwrap();
        tx.insert_offer_asset(offer_id, offered, 1, 0, false)
            .await
            .unwrap();
        tx.insert_offer_asset(offer_id, requested, 1, 0, true)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn ids(db: &Database, params: OffersPageParams) -> (Vec<u8>, u32) {
        let (rows, total) = db.offers_page(params).await.unwrap();
        (rows.iter().map(|row| row.offer_id()[0]).collect(), total)
    }

    fn text(value: &str) -> OffersPageParams {
        OffersPageParams {
            find_text: Some(value.to_string()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn asset_lookup_returns_each_matching_offer_once_across_statuses() {
        let db = setup().await;
        insert_test_offer(&db, 5, OfferStatus::Pending, 400, None, MARMOT, MARMOT).await;
        let rows = db.offers_for_asset(MARMOT, None).await.unwrap();
        let ids: Vec<_> = rows.iter().map(|row| row.offer_id[0]).collect();
        assert_eq!(ids, [5, 4, 2, 1]);
        assert_eq!(db.offers(None).await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn status_lookups_keep_insertion_order_within_a_second() -> anyhow::Result<()> {
        let db = setup().await;
        let offer_id = Bytes32::new([5; 32]);
        let mut tx = db.tx().await?;
        tx.insert_offer(OfferRow {
            offer_id,
            encoded_offer: "offer5".to_string(),
            expiration_height: Some(1234),
            expiration_timestamp: None,
            fee: 500,
            status: OfferStatus::Active,
            inserted_timestamp: 300, // Same second as offer 3, which has a timestamp deadline.
        })
        .await?;
        tx.insert_offer_asset(offer_id, SPACE, 1, 0, false).await?;
        tx.commit().await?;

        let active = Some(OfferStatus::Active);
        for rows in [
            db.offers(active).await?,
            db.offers_for_asset(SPACE, active).await?,
        ] {
            let ids: Vec<_> = rows.iter().map(|row| row.offer_id[0]).collect();
            assert_eq!(ids, [3, 5, 1]);
            assert_eq!(rows[1].fee, 500);
            assert_eq!(rows[1].expiration_height, Some(1234));
            assert_eq!(rows[1].expiration_timestamp, None);
        }
        Ok(())
    }

    #[tokio::test]
    async fn active_lookups_skip_expired_history() -> anyhow::Result<()> {
        let db = setup().await;
        sqlx::query(
            "WITH RECURSIVE history(n) AS (
                VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n < 5000
            )
            INSERT INTO offers (hash, encoded_offer, fee, status)
            SELECT randomblob(32), 'expired', zeroblob(8), ? FROM history",
        )
        .bind(OfferStatus::Expired as u8)
        .execute(&db.pool)
        .await?;
        sqlx::query(
            "INSERT INTO offer_assets (offer_id, asset_id, amount, royalty, is_requested)
             SELECT offers.id, assets.id, zeroblob(8), zeroblob(8), 0
             FROM offers, assets WHERE offers.status = ? AND assets.hash = ?",
        )
        .bind(OfferStatus::Expired as u8)
        .bind(MARMOT.as_ref())
        .execute(&db.pool)
        .await?;

        // Interrupt a scan without relying on wall time or the wording of EXPLAIN.
        // An indexed lookup takes far fewer than 10,000 SQLite instructions.
        db.pool
            .acquire()
            .await?
            .lock_handle()
            .await?
            .set_progress_handler(10_000, || false);
        let active = Some(OfferStatus::Active);
        let rows = db.offers_for_asset(MARMOT, active).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].offer_id, Bytes32::new([1; 32]));
        assert_eq!(rows[0].expiration_timestamp, Some(5000));
        assert_eq!(db.offers(active).await?.len(), 2);
        assert!(db.offers(Some(OfferStatus::Pending)).await?.is_empty());
        assert_eq!(db.offers_for_asset(PURE, None).await?.len(), 2);
        let page = OffersPageParams {
            status: active,
            limit: Some(1),
            ..Default::default()
        };
        assert_eq!(ids(&db, page).await, (vec![3], 2));
        Ok(())
    }

    #[tokio::test]
    async fn defaults_return_all_newest_first() {
        let db = setup().await;
        // 4 and 3 share inserted_timestamp 300; row id breaks the tie.
        assert_eq!(
            ids(&db, OffersPageParams::default()).await,
            (vec![4, 3, 2, 1], 4)
        );
    }

    #[tokio::test]
    async fn filters_by_status() {
        let db = setup().await;
        let params = OffersPageParams {
            status: Some(OfferStatus::Active),
            ..Default::default()
        };
        assert_eq!(ids(&db, params).await, (vec![3, 1], 2));
    }

    #[tokio::test]
    async fn searches_name_and_ticker_case_insensitively() {
        let db = setup().await;
        // SPACE is offered in 1 and requested in 3 and 4.
        assert_eq!(ids(&db, text("space")).await, (vec![4, 3, 1], 3));
        assert_eq!(ids(&db, text("mrmt")).await, (vec![4, 2, 1], 3));
        assert_eq!(ids(&db, text("  space  ")).await, (vec![4, 3, 1], 3));
        assert_eq!(ids(&db, text("   ")).await, (vec![4, 3, 2, 1], 4));
    }

    /// Saves a partial offer with unknown terms, as it's found on chain.
    async fn insert_test_partial_offer(
        db: &Database,
        id: u8,
        status: OfferStatus,
        inserted: u64,
        offered: Bytes32,
        requested: Bytes32,
    ) {
        let asset = |asset_id| PartialOfferAsset::Cat {
            asset_id,
            hidden_puzzle_hash: None,
        };

        let mut tx = db.tx().await.unwrap();
        tx.insert_partial_offer(&PartialOfferRow {
            claw_back_coin_id: None,
            offer_id: Bytes32::new([id; 32]),
            coin_id: None,
            offered_asset: asset(offered),
            requested_asset: asset(requested),
            maker_puzzle_hash: Bytes32::default(),
            initial_amount: 1000,
            info: None,
            status,
            encoded_offer: None,
            inserted_timestamp: inserted,
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn pages_partial_offers_with_other_offers() {
        let db = setup().await;

        insert_test_partial_offer(&db, 5, OfferStatus::Active, 250, SPACE, PURE).await;
        insert_test_partial_offer(&db, 6, OfferStatus::Completed, 50, MARMOT, SPACE).await;

        assert_eq!(
            ids(&db, OffersPageParams::default()).await,
            (vec![4, 3, 5, 2, 1, 6], 6)
        );

        let page = OffersPageParams {
            limit: Some(2),
            offset: 2,
            ..Default::default()
        };
        assert_eq!(ids(&db, page).await, (vec![5, 2], 6));

        let partial = OffersPageParams {
            kind: Some(OfferKind::Partial),
            ..Default::default()
        };
        assert_eq!(ids(&db, partial).await, (vec![5, 6], 2));

        let normal = OffersPageParams {
            kind: Some(OfferKind::Normal),
            ..Default::default()
        };
        assert_eq!(ids(&db, normal).await, (vec![4, 3, 2, 1], 4));

        let active = OffersPageParams {
            status: Some(OfferStatus::Active),
            ..Default::default()
        };
        assert_eq!(ids(&db, active).await, (vec![3, 5, 1], 3));

        // Partial offers are searched by their two assets, and by their id.
        assert_eq!(ids(&db, text("pure")).await, (vec![3, 5, 2], 3));

        let offered = OffersPageParams {
            side: OfferSearchSide::Offered,
            ..text("space")
        };
        assert_eq!(ids(&db, offered).await, (vec![5, 1], 2));

        let by_id = OffersPageParams {
            find_id: Some(Bytes32::new([6; 32])),
            ..Default::default()
        };
        assert_eq!(ids(&db, by_id).await, (vec![6], 1));
    }

    /// Whoever fills an offer chooses where the payment goes and what its memos say, so a coin
    /// isn't part of an offer just because one of the offer's fills created it.
    #[tokio::test]
    async fn finds_a_partial_offer_by_its_own_coins_only() {
        let db = setup().await;
        let id = |byte| Bytes32::new([byte; 32]);

        insert_test_partial_offer(&db, 5, OfferStatus::Active, 250, SPACE, PURE).await;

        let mut tx = db.tx().await.unwrap();
        tx.insert_partial_offer_fill(
            id(5),
            PartialOfferFillRow {
                coin_id: id(5),
                requested_amount: 10,
                offered_amount: 20,
                height: 1,
                timestamp: None,
            },
        )
        .await
        .unwrap();
        tx.insert_partial_offer_fill(
            id(5),
            PartialOfferFillRow {
                coin_id: id(7),
                requested_amount: 10,
                offered_amount: 20,
                height: 2,
                timestamp: None,
            },
        )
        .await
        .unwrap();
        tx.set_partial_offer_coin(id(5), Some(id(8)), None, OfferStatus::Active)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // The first coin, a coin that a fill spent, and the current coin.
        for coin_id in [id(5), id(7), id(8)] {
            let row = db.partial_offer_for_coin(coin_id).await.unwrap();
            assert_eq!(row.map(|row| row.offer_id), Some(id(5)));
        }

        // Any other coin, such as the payment of a fill.
        assert!(db.partial_offer_for_coin(id(9)).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn restricts_search_to_side() {
        let db = setup().await;
        let offered = OffersPageParams {
            side: OfferSearchSide::Offered,
            ..text("space")
        };
        let requested = OffersPageParams {
            side: OfferSearchSide::Requested,
            ..text("space")
        };
        assert_eq!(ids(&db, offered).await, (vec![1], 1));
        assert_eq!(ids(&db, requested).await, (vec![4, 3], 2));
    }

    #[tokio::test]
    async fn matches_exact_asset_and_offer_ids() {
        let db = setup().await;
        let asset = OffersPageParams {
            find_text: Some(hex::encode(SPACE)),
            find_id: Some(SPACE),
            ..Default::default()
        };
        let offer = OffersPageParams {
            find_text: Some(hex::encode([2u8; 32])),
            find_id: Some(Bytes32::new([2; 32])),
            ..Default::default()
        };
        assert_eq!(ids(&db, asset).await, (vec![4, 3, 1], 3));
        assert_eq!(ids(&db, offer).await, (vec![2], 1));
    }

    #[tokio::test]
    async fn escapes_like_wildcards() {
        let db = setup().await;
        // Only "100%_Pure" contains a literal % or _.
        assert_eq!(ids(&db, text("%")).await, (vec![3, 2], 2));
        assert_eq!(ids(&db, text("_")).await, (vec![3, 2], 2));
    }

    #[tokio::test]
    async fn sorts_by_expiration_with_non_expiring_last() {
        let db = setup().await;
        let asc = OffersPageParams {
            sort: OfferSortColumn::Expiration,
            ascending: true,
            ..Default::default()
        };
        let desc = OffersPageParams {
            sort: OfferSortColumn::Expiration,
            ascending: false,
            ..Default::default()
        };
        assert_eq!(ids(&db, asc).await, (vec![3, 1, 4, 2], 4));
        assert_eq!(ids(&db, desc).await, (vec![4, 1, 3, 2], 4));
    }

    #[tokio::test]
    async fn pages_with_total() {
        let db = setup().await;
        let first = OffersPageParams {
            limit: Some(2),
            ..Default::default()
        };
        let second = OffersPageParams {
            limit: Some(2),
            offset: 2,
            ..Default::default()
        };
        let offset_only = OffersPageParams {
            offset: 3,
            ..Default::default()
        };
        assert_eq!(ids(&db, first).await, (vec![4, 3], 4));
        assert_eq!(ids(&db, second).await, (vec![2, 1], 4));
        assert_eq!(ids(&db, offset_only).await, (vec![1], 4));
    }

    #[tokio::test]
    async fn paging_is_stable_with_equal_timestamps() {
        let db = setup().await;
        for id in 10..20 {
            insert_test_offer(&db, id, OfferStatus::Active, 999, None, SPACE, MARMOT).await;
        }
        let mut seen = Vec::new();
        for page in 0..5 {
            let params = OffersPageParams {
                limit: Some(3),
                offset: page * 3,
                ..Default::default()
            };
            seen.extend(ids(&db, params).await.0);
        }
        let mut unique = seen.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(seen.len(), 14);
        assert_eq!(unique.len(), 14);
    }
}
