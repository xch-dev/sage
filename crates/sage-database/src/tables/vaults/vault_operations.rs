use chia_wallet_sdk::{chia::traits::Streamable, prelude::*};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};

use crate::{Convert, Database, DatabaseError, DatabaseTx, Result};

/// A transaction that decides who controls a vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VaultOperationKind {
    Create = 0,
    ChangeKeys = 1,
    StartRecovery = 2,
    StopRecovery = 3,
    FinishRecovery = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultOperation {
    pub kind: VaultOperationKind,
    /// What the vault has once the operation is done.
    pub inner_puzzle_hash: Bytes32,
    /// The latest attempt.
    pub spend_bundle: SpendBundle,
    /// The wallet that pays for it, if it isn't the vault itself.
    pub payer: Option<u32>,
    pub fee: u64,
    pub expiration_timestamp: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultOperationRow {
    pub id: i64,
    pub operation: VaultOperation,
    /// When the last of all attempts expires, unless one of them doesn't.
    pub last_expiration_timestamp: Option<u64>,
    /// Whether it was cancelled, though it could still be confirmed.
    pub is_cancelled: bool,
    /// What's submitted instead, so that the operation can never happen.
    pub cancel_spend_bundle: Option<SpendBundle>,
    /// Whether it doesn't have to be checked again first, as it does once a recovery's wait is over. It
    /// isn't submitted before that.
    pub is_ready: bool,
    pub confirmed_height: Option<u32>,
    /// Whether it can never happen anymore.
    pub is_failed: bool,
    /// Why it was turned down the last time that it was submitted.
    pub error: Option<String>,
    pub inserted_timestamp: u64,
}

impl VaultOperationRow {
    /// What has to be submitted.
    pub fn spend_bundle(&self) -> &SpendBundle {
        self.cancel_spend_bundle
            .as_ref()
            .unwrap_or(&self.operation.spend_bundle)
    }
}

impl Database {
    /// Whether this is the wallet of a vault that's yet to be created, or never will be.
    pub async fn is_vault_missing(&self) -> Result<bool> {
        Ok(sqlx::query(
            "SELECT 1 FROM vault_operations WHERE kind = ? AND confirmed_height IS NULL",
        )
        .bind(VaultOperationKind::Create as u8)
        .fetch_optional(&self.pool)
        .await?
        .is_some())
    }

    /// Whether something that changes who controls the vault is waiting to be confirmed.
    pub async fn is_vault_changing(&self) -> Result<bool> {
        Ok(sqlx::query(
            "
            SELECT 1 FROM vault_operations
            WHERE kind != ? AND confirmed_height IS NULL
                AND is_failed = FALSE AND is_cancelled = FALSE
            ",
        )
        .bind(VaultOperationKind::Create as u8)
        .fetch_optional(&self.pool)
        .await?
        .is_some())
    }

    pub async fn vault_operations(&self) -> Result<Vec<VaultOperationRow>> {
        vault_operations(&self.pool).await
    }
}

impl DatabaseTx<'_> {
    pub async fn vault_operations(&mut self) -> Result<Vec<VaultOperationRow>> {
        vault_operations(&mut *self.tx).await
    }

    /// Saves an operation. It isn't over before the ones that are already here have expired, since it
    /// may be about to take their place.
    pub async fn insert_vault_operation(&mut self, operation: &VaultOperation) -> Result<i64> {
        let row = sqlx::query(
            "
            INSERT INTO vault_operations (
                kind, inner_puzzle_hash, spend_bundle, payer, fee, expiration_timestamp,
                last_expiration_timestamp
            )
            VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                MAX(?6, COALESCE((SELECT MAX(last_expiration_timestamp) FROM vault_operations), 0))
            )
            RETURNING id
            ",
        )
        .bind(operation.kind as u8)
        .bind(operation.inner_puzzle_hash.as_ref())
        .bind(operation.spend_bundle.to_bytes()?)
        .bind(operation.payer)
        .bind(operation.fee.to_be_bytes().as_slice())
        .bind(
            operation
                .expiration_timestamp
                .map(i64::try_from)
                .transpose()?,
        )
        .fetch_one(&mut *self.tx)
        .await?;

        Ok(row.get("id"))
    }

    /// Replaces the saved transaction with a newer attempt at the same operation.
    pub async fn update_vault_operation(
        &mut self,
        id: i64,
        spend_bundle: &SpendBundle,
        payer: Option<u32>,
        fee: u64,
        expiration_timestamp: Option<u64>,
    ) -> Result<()> {
        sqlx::query(
            "
            UPDATE vault_operations SET
                spend_bundle = ?1, fee = ?2, expiration_timestamp = ?3, error = NULL,
                last_expiration_timestamp = MAX(last_expiration_timestamp, ?3), payer = ?5
            WHERE id = ?4
            ",
        )
        .bind(spend_bundle.to_bytes()?)
        .bind(fee.to_be_bytes().as_slice())
        .bind(expiration_timestamp.map(i64::try_from).transpose()?)
        .bind(id)
        .bind(payer)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    pub async fn set_vault_operation_ready(&mut self, id: i64, is_ready: bool) -> Result<()> {
        sqlx::query("UPDATE vault_operations SET is_ready = ? WHERE id = ?")
            .bind(is_ready)
            .bind(id)
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }

    /// Stops submitting the operation. If something else can keep it from ever happening, that's
    /// submitted from now on.
    pub async fn cancel_vault_operation(
        &mut self,
        id: i64,
        cancel_spend_bundle: Option<&SpendBundle>,
    ) -> Result<()> {
        sqlx::query(
            "
            UPDATE vault_operations
            SET is_cancelled = TRUE, cancel_spend_bundle = ?, error = NULL
            WHERE id = ?
            ",
        )
        .bind(cancel_spend_bundle.map(Streamable::to_bytes).transpose()?)
        .bind(id)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    /// Records how the operation is doing, and returns whether anything about that is new.
    ///
    /// Finding that out takes a while, so if the operation has changed since `row` was read, nothing
    /// is recorded.
    pub async fn set_vault_operation_progress(
        &mut self,
        row: &VaultOperationRow,
        confirmed_height: Option<u32>,
        is_failed: bool,
        error: Option<&str>,
    ) -> Result<bool> {
        if self
            .vault_operations()
            .await?
            .iter()
            .all(|current| current != row)
        {
            return Ok(false);
        }

        let result = sqlx::query(
            "
            UPDATE vault_operations SET confirmed_height = ?1, is_failed = ?2, error = ?3
            WHERE id = ?4 AND (
                confirmed_height IS NOT ?1 OR is_failed IS NOT ?2 OR error IS NOT ?3
            )
            ",
        )
        .bind(confirmed_height)
        .bind(is_failed)
        .bind(error)
        .bind(row.id)
        .execute(&mut *self.tx)
        .await?;

        Ok(result.rows_affected() > 0)
    }

    pub async fn delete_vault_operation(&mut self, id: i64) -> Result<()> {
        sqlx::query("DELETE FROM vault_operations WHERE id = ?")
            .bind(id)
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }
}

async fn vault_operations(conn: impl SqliteExecutor<'_>) -> Result<Vec<VaultOperationRow>> {
    sqlx::query("SELECT * FROM vault_operations ORDER BY id")
        .fetch_all(conn)
        .await?
        .iter()
        .map(vault_operation_from_row)
        .collect()
}

fn vault_operation_from_row(row: &SqliteRow) -> Result<VaultOperationRow> {
    Ok(VaultOperationRow {
        id: row.get("id"),
        operation: VaultOperation {
            kind: match row.get::<i64, _>("kind") {
                0 => VaultOperationKind::Create,
                1 => VaultOperationKind::ChangeKeys,
                2 => VaultOperationKind::StartRecovery,
                3 => VaultOperationKind::StopRecovery,
                4 => VaultOperationKind::FinishRecovery,
                _ => return Err(DatabaseError::InvalidEnumVariant),
            },
            inner_puzzle_hash: row.get::<Vec<u8>, _>("inner_puzzle_hash").convert()?,
            spend_bundle: SpendBundle::from_bytes(row.get("spend_bundle"))?,
            payer: row.get::<Option<i64>, _>("payer").convert()?,
            fee: row.get::<Vec<u8>, _>("fee").convert()?,
            expiration_timestamp: row
                .get::<Option<i64>, _>("expiration_timestamp")
                .convert()?,
        },
        last_expiration_timestamp: row
            .get::<Option<i64>, _>("last_expiration_timestamp")
            .convert()?,
        is_cancelled: row.get("is_cancelled"),
        cancel_spend_bundle: row
            .get::<Option<&[u8]>, _>("cancel_spend_bundle")
            .map(SpendBundle::from_bytes)
            .transpose()?,
        is_ready: row.get("is_ready"),
        confirmed_height: row.get("confirmed_height"),
        is_failed: row.get("is_failed"),
        error: row.get("error"),
        inserted_timestamp: row.get::<i64, _>("inserted_timestamp").convert()?,
    })
}
