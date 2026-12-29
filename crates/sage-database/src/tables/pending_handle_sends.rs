use std::collections::BTreeSet;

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
        // An address-only draft can match a previously reviewed handle payment.
        // Avoid a write transaction for unrelated payments.
        if recipients.is_empty() {
            let key = key.as_ref();
            let matching = sqlx::query_scalar!(
                "SELECT EXISTS(SELECT 1 FROM pending_handle_sends
                 WHERE spend_key = ? AND record_sent) AS \"matching!: bool\"",
                key
            )
            .fetch_one(&self.pool)
            .await?;
            if matching {
                sqlx::query!(
                    "UPDATE pending_handle_sends SET record_sent = FALSE
                     WHERE spend_key = ? AND record_sent",
                    key
                )
                .execute(&self.pool)
                .await?;
            }
            return Ok(());
        }

        let mut tx = self.tx().await?;
        let previous = pending_handle_sends(&mut *tx.tx, key).await?;
        let mut changes: BTreeSet<_> = recipients.iter().copied().collect();
        for send in &previous {
            let recipient = (send.handle.as_str(), send.puzzle_hash);
            if !changes.remove(&recipient) && send.record_sent {
                changes.insert(recipient);
            }
        }

        // After the first draft, the only changes are new aliases and recipients
        // missing from a later draft. Neither can safely be marked as paid.
        let record_sent = previous.is_empty();
        let key = key.as_ref();
        for (handle, puzzle_hash) in changes {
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
