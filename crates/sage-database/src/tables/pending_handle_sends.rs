use chia_wallet_sdk::prelude::*;

use crate::{Convert, Database, DatabaseTx, Result};

impl DatabaseTx<'_> {
    /// Identical spends can be built more than once, even via different
    /// handles for the same address. Keep every distinct recipient check.
    pub async fn insert_pending_handle_send(
        &mut self,
        key: Bytes32,
        handle: &str,
        puzzle_hash: Bytes32,
    ) -> Result<()> {
        let key = key.as_ref();
        let puzzle_hash = puzzle_hash.as_ref();
        sqlx::query!(
            "INSERT INTO pending_handle_sends (spend_key, handle, puzzle_hash)
             VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
            key,
            handle,
            puzzle_hash
        )
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
}

impl Database {
    pub async fn pending_handle_sends(&self, key: Bytes32) -> Result<Vec<(String, Bytes32)>> {
        let key = key.as_ref();
        sqlx::query!(
            "SELECT handle, puzzle_hash FROM pending_handle_sends WHERE spend_key = ? ORDER BY rowid",
            key
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| Ok((row.handle, row.puzzle_hash.convert()?)))
        .collect()
    }

    pub async fn remove_pending_handle_sends(&self, key: Bytes32) -> Result<()> {
        let key = key.as_ref();
        sqlx::query!("DELETE FROM pending_handle_sends WHERE spend_key = ?", key)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
