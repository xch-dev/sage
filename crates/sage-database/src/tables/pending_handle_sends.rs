use std::collections::BTreeMap;

use chia_wallet_sdk::prelude::*;
use sqlx::SqliteExecutor;

use crate::{Convert, Database, Result};

#[derive(Debug, PartialEq, Eq)]
pub struct PendingHandleSend {
    pub handle: String,
    pub puzzle_hash: Bytes32,
    pub record_sent: bool,
}

async fn pending_handle_sends(
    executor: impl SqliteExecutor<'_>,
    key: Bytes32,
) -> Result<Vec<PendingHandleSend>> {
    let key = key.as_ref();
    sqlx::query!(
        "SELECT handle, puzzle_hash, record_sent FROM pending_handle_sends
         WHERE spend_key = ? ORDER BY rowid",
        key
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        Ok(PendingHandleSend {
            handle: row.handle,
            puzzle_hash: row.puzzle_hash.convert()?,
            record_sent: row.record_sent,
        })
    })
    .collect()
}

impl Database {
    pub async fn pending_handle_sends(&self, key: Bytes32) -> Result<Vec<PendingHandleSend>> {
        pending_handle_sends(&self.pool, key).await
    }

    /// Different handles for the same address can produce identical spends. Check
    /// every handle, but only acknowledge recipients present in every such draft.
    pub async fn save_pending_handle_sends(
        &self,
        key: Bytes32,
        recipients: &[(&str, Bytes32)],
    ) -> Result<()> {
        let mut tx = self.tx().await?;
        let previous = pending_handle_sends(&mut *tx.tx, key).await?;
        let mut sends: BTreeMap<_, _> = recipients
            .iter()
            .map(|&recipient| (recipient, previous.is_empty()))
            .collect();
        for send in &previous {
            let recipient = (send.handle.as_str(), send.puzzle_hash);
            let record_sent = send.record_sent && sends.contains_key(&recipient);
            sends.insert(recipient, record_sent);
        }

        let key = key.as_ref();
        for ((handle, puzzle_hash), record_sent) in sends {
            let puzzle_hash = puzzle_hash.as_ref();
            sqlx::query!(
                "INSERT INTO pending_handle_sends (spend_key, handle, puzzle_hash, record_sent)
                 VALUES (?, ?, ?, ?) ON CONFLICT (spend_key, handle, puzzle_hash)
                 DO UPDATE SET record_sent = excluded.record_sent",
                key,
                handle,
                puzzle_hash,
                record_sent
            )
            .execute(&mut *tx.tx)
            .await?;
        }
        tx.commit().await
    }

    pub async fn remove_pending_handle_sends(&self, key: Bytes32) -> Result<()> {
        let key = key.as_ref();
        sqlx::query!("DELETE FROM pending_handle_sends WHERE spend_key = ?", key)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
