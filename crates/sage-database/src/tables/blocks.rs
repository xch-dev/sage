use crate::{Convert, Database, DatabaseTx, Result};
use chia_wallet_sdk::prelude::*;
use sqlx::SqliteExecutor;

impl Database {
    pub async fn unsynced_blocks(&self, limit: u32) -> Result<Vec<u32>> {
        unsynced_blocks(&self.pool, limit).await
    }

    pub async fn insert_block(
        &self,
        height: u32,
        header_hash: Bytes32,
        timestamp: Option<i64>,
        is_peak: bool,
    ) -> Result<()> {
        insert_block(&self.pool, height, header_hash, timestamp, is_peak).await
    }

    pub async fn latest_peak(&self) -> Result<Option<(u32, Bytes32)>> {
        latest_peak_below(&self.pool, i64::from(u32::MAX) + 1).await
    }

    /// The highest block for which we have a coin creation or spend, even during a full
    /// replay when there is no checkpoint. Both height columns are indexed.
    pub async fn latest_coin_height(&self) -> Result<u32> {
        let height: i64 = sqlx::query_scalar!(
            r#"SELECT MAX(COALESCE((SELECT MAX(created_height) FROM coins), 0),
                        COALESCE((SELECT MAX(spent_height) FROM coins), 0),
                        COALESCE((SELECT MAX(created_height) FROM vault_coins), 0),
                        COALESCE((SELECT MAX(spent_height) FROM vault_coins), 0)) AS "height!: i64""#,
        )
        .fetch_one(&self.pool)
        .await?;
        height.convert()
    }

    /// What time it is on chain, as far as this wallet knows. That's what time locks go by, rather
    /// than this device's clock.
    pub async fn chain_timestamp(&self) -> Result<Option<u64>> {
        sqlx::query_scalar::<_, i64>(
            "SELECT timestamp FROM blocks WHERE timestamp IS NOT NULL ORDER BY height DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?
        .convert()
    }

    /// Invalidate checkpoints before replay can change any coins they covered. Keep the
    /// blocks themselves since coins may refer to them.
    pub async fn remove_peaks_from(&self, height: u32) -> Result<()> {
        sqlx::query!(
            "UPDATE blocks SET is_peak = FALSE WHERE is_peak AND height >= ?",
            height
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The highest peak below a height, such as when the peak at that height was reorged out.
    pub async fn latest_peak_below(&self, height: u32) -> Result<Option<(u32, Bytes32)>> {
        latest_peak_below(&self.pool, height.into()).await
    }
}

impl DatabaseTx<'_> {
    pub async fn insert_height(&mut self, height: u32) -> Result<()> {
        insert_height(&mut *self.tx, height).await
    }
}

async fn insert_height(conn: impl SqliteExecutor<'_>, height: u32) -> Result<()> {
    sqlx::query!(
        "INSERT OR IGNORE INTO blocks (height, is_peak) VALUES (?, FALSE)",
        height
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn unsynced_blocks(conn: impl SqliteExecutor<'_>, limit: u32) -> Result<Vec<u32>> {
    let row = sqlx::query!(
        "
        SELECT created_height AS height FROM coins
        INNER JOIN blocks ON blocks.height = coins.created_height
        WHERE blocks.timestamp IS NULL
        UNION
        SELECT spent_height AS height FROM coins
        INNER JOIN blocks ON blocks.height = coins.spent_height
        WHERE blocks.timestamp IS NULL
        UNION
        SELECT created_height AS height FROM vault_coins
        INNER JOIN blocks ON blocks.height = vault_coins.created_height
        WHERE blocks.timestamp IS NULL
        ORDER BY height DESC
        LIMIT ?
        ",
        limit
    )
    .fetch_all(conn)
    .await?;

    row.into_iter()
        .filter_map(|r| r.height.convert().transpose())
        .collect()
}

async fn insert_block(
    conn: impl SqliteExecutor<'_>,
    height: u32,
    header_hash: Bytes32,
    unix_timestamp: Option<i64>,
    is_peak: bool,
) -> Result<()> {
    let header_hash = header_hash.as_ref();
    sqlx::query!(
        "
        INSERT INTO blocks (height, timestamp, header_hash, is_peak) VALUES (?, ?, ?, ?)
        ON CONFLICT (height) DO UPDATE SET
            timestamp = COALESCE(excluded.timestamp, timestamp),
            header_hash = excluded.header_hash,
            is_peak = (excluded.is_peak OR is_peak)
        ",
        height,
        unix_timestamp,
        header_hash,
        is_peak
    )
    .execute(conn)
    .await?;

    Ok(())
}

async fn latest_peak_below(
    conn: impl SqliteExecutor<'_>,
    height: i64,
) -> Result<Option<(u32, Bytes32)>> {
    sqlx::query!(
        "
        SELECT height AS 'height!', header_hash
        FROM blocks
        WHERE header_hash IS NOT NULL AND is_peak = TRUE AND height < ?
        ORDER BY height DESC
        LIMIT 1
        ",
        height
    )
    .fetch_optional(conn)
    .await?
    .and_then(|row| {
        row.header_hash
            .map(|hash| Ok((row.height.convert()?, hash.convert()?)))
    })
    .transpose()
}
