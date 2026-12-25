use chia_wallet_sdk::prelude::*;
use sqlx::Row;

use crate::{Convert, Database, DatabaseTx, Result};

impl Database {
    /// The vaults that this wallet holds coins for.
    pub async fn held_coin_launcher_ids(&self) -> Result<Vec<Bytes32>> {
        sqlx::query("SELECT DISTINCT launcher_id FROM held_coins")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| row.get::<Vec<u8>, _>("launcher_id").convert())
            .collect()
    }

    /// The coins that are held for a vault.
    pub async fn held_coin_ids(&self, launcher_id: Bytes32) -> Result<Vec<Bytes32>> {
        sqlx::query("SELECT coin_hash FROM held_coins WHERE launcher_id = ? ORDER BY id")
            .bind(launcher_id.as_ref())
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| row.get::<Vec<u8>, _>("coin_hash").convert())
            .collect()
    }

    /// How much XCH is held for a vault and hasn't been spent yet. Amounts are stored as blobs, so
    /// they're added up here rather than in SQL.
    pub async fn held_xch_balance(&self, launcher_id: Bytes32) -> Result<u128> {
        let rows = sqlx::query(
            "
            SELECT amount FROM wallet_coins
            WHERE spent_height IS NULL AND asset_id = 0
                AND coin_hash IN (SELECT coin_hash FROM held_coins WHERE launcher_id = ?)
            ",
        )
        .bind(launcher_id.as_ref())
        .fetch_all(&self.pool)
        .await?;
        let mut balance = 0;

        for row in rows {
            let amount: u64 = row.get::<Vec<u8>, _>("amount").convert()?;
            balance += u128::from(amount);
        }

        Ok(balance)
    }

    /// The vault that a coin is held for.
    pub async fn held_coin_launcher_id(&self, coin_id: Bytes32) -> Result<Option<Bytes32>> {
        sqlx::query("SELECT launcher_id FROM held_coins WHERE coin_hash = ?")
            .bind(coin_id.as_ref())
            .fetch_optional(&self.pool)
            .await?
            .map(|row| row.get::<Vec<u8>, _>("launcher_id").convert())
            .transpose()
    }

    /// When the last thing expires that was signed with the coins that are held for a vault, if any of
    /// that does.
    pub async fn held_coins_expiration(&self, launcher_id: Bytes32) -> Result<Option<u64>> {
        sqlx::query("SELECT MAX(expires_at) AS expires_at FROM held_coins WHERE launcher_id = ?")
            .bind(launcher_id.as_ref())
            .fetch_one(&self.pool)
            .await?
            .get::<Option<i64>, _>("expires_at")
            .convert()
    }

    pub async fn is_held_coin(&self, coin_id: Bytes32) -> Result<bool> {
        Ok(sqlx::query("SELECT 1 FROM held_coins WHERE coin_hash = ?")
            .bind(coin_id.as_ref())
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }
}

impl DatabaseTx<'_> {
    /// Keeps coins from being used for anything other than what they pay for, which can expire. What
    /// was signed with them before could still be confirmed until it does too.
    pub async fn hold_coins(
        &mut self,
        launcher_id: Bytes32,
        coin_ids: &[Bytes32],
        expires_at: Option<u64>,
    ) -> Result<()> {
        let expires_at = expires_at.map(i64::try_from).transpose()?;

        for coin_id in coin_ids {
            sqlx::query(
                "
                INSERT INTO held_coins (coin_hash, launcher_id, expires_at) VALUES (?, ?, ?)
                ON CONFLICT (coin_hash) DO UPDATE SET
                    launcher_id = excluded.launcher_id,
                    expires_at = COALESCE(
                        MAX(expires_at, excluded.expires_at), expires_at, excluded.expires_at
                    )
                ",
            )
            .bind(coin_id.as_ref())
            .bind(launcher_id.as_ref())
            .bind(expires_at)
            .execute(&mut *self.tx)
            .await?;
        }

        Ok(())
    }

    /// Lets the coins be used for anything else, unless something was signed with them since then that
    /// expires at another time.
    pub async fn release_held_coins(
        &mut self,
        launcher_id: Bytes32,
        expires_at: Option<u64>,
    ) -> Result<()> {
        let expires_at = expires_at.map(i64::try_from).transpose()?;

        sqlx::query(
            "
            DELETE FROM held_coins
            WHERE launcher_id = ?1
                AND (SELECT MAX(expires_at) FROM held_coins WHERE launcher_id = ?1) IS ?2
            ",
        )
        .bind(launcher_id.as_ref())
        .bind(expires_at)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }
}
