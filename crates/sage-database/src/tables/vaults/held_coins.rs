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

    /// The vault that a coin is held for.
    pub async fn held_coin_launcher_id(&self, coin_id: Bytes32) -> Result<Option<Bytes32>> {
        sqlx::query("SELECT launcher_id FROM held_coins WHERE coin_hash = ?")
            .bind(coin_id.as_ref())
            .fetch_optional(&self.pool)
            .await?
            .map(|row| row.get::<Vec<u8>, _>("launcher_id").convert())
            .transpose()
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
    /// Keeps coins from being used for anything other than creating a vault.
    pub async fn hold_coins(&mut self, launcher_id: Bytes32, coin_ids: &[Bytes32]) -> Result<()> {
        for coin_id in coin_ids {
            sqlx::query("INSERT OR REPLACE INTO held_coins (coin_hash, launcher_id) VALUES (?, ?)")
                .bind(coin_id.as_ref())
                .bind(launcher_id.as_ref())
                .execute(&mut *self.tx)
                .await?;
        }

        Ok(())
    }

    pub async fn release_held_coins(&mut self, launcher_id: Bytes32) -> Result<()> {
        sqlx::query("DELETE FROM held_coins WHERE launcher_id = ?")
            .bind(launcher_id.as_ref())
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }
}
