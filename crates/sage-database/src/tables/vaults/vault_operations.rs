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
    pub inserted_timestamp: u64,
}

impl Database {
    pub async fn vault_operations(&self) -> Result<Vec<VaultOperationRow>> {
        vault_operations(&self.pool).await
    }
}

impl DatabaseTx<'_> {
    pub async fn vault_operations(&mut self) -> Result<Vec<VaultOperationRow>> {
        vault_operations(&mut *self.tx).await
    }

    pub async fn insert_vault_operation(&mut self, operation: &VaultOperation) -> Result<i64> {
        let row = sqlx::query(
            "
            INSERT INTO vault_operations (
                kind, inner_puzzle_hash, spend_bundle, payer, fee, expiration_timestamp
            )
            VALUES (?, ?, ?, ?, ?, ?)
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
        fee: u64,
        expiration_timestamp: Option<u64>,
    ) -> Result<()> {
        sqlx::query(
            "
            UPDATE vault_operations SET spend_bundle = ?, fee = ?, expiration_timestamp = ?
            WHERE id = ?
            ",
        )
        .bind(spend_bundle.to_bytes()?)
        .bind(fee.to_be_bytes().as_slice())
        .bind(expiration_timestamp.map(i64::try_from).transpose()?)
        .bind(id)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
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
        inserted_timestamp: row.get::<i64, _>("inserted_timestamp").convert()?,
    })
}
