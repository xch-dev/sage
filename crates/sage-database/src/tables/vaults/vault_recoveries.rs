use chia_wallet_sdk::prelude::*;
use sqlx::{Row, SqliteExecutor};

use crate::{Convert, Database, DatabaseError, DatabaseTx, Result};

/// Who started a recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VaultRecoveryOrigin {
    /// The user has to be warned about it.
    Unknown = 0,
    /// This wallet did.
    Sage = 1,
    /// The user says that they did, on another device.
    Acknowledged = 2,
}

/// What's known about a recovery from the spend that started it, even if its memo can't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultRecoveryRow {
    /// The vault's inner puzzle hash while it's being recovered.
    pub inner_puzzle_hash: Bytes32,
    /// The side that can stop the recovery.
    pub custody_side_hash: Bytes32,
    /// The side that finishes the recovery.
    pub finish_hash: Bytes32,
    pub origin: VaultRecoveryOrigin,
}

/// A recovery that the user started, whether or not it's over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpectedVaultRecovery {
    /// The vault's inner puzzle hash while it's being recovered.
    pub inner_puzzle_hash: Bytes32,
    /// What finishing it leads to, if that's known.
    pub target_inner_puzzle_hash: Option<Bytes32>,
}

/// Something that this wallet signed to stop a recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedVaultStop {
    /// The coin of the vault that it spends.
    pub coin_id: Bytes32,
    /// What the vault has after that.
    pub inner_puzzle_hash: Bytes32,
    /// When the last of these expires.
    pub expiration_timestamp: u64,
}

impl Database {
    pub async fn expected_vault_recoveries(&self) -> Result<Vec<ExpectedVaultRecovery>> {
        sqlx::query(
            "
            SELECT inner_puzzle_hash, target_inner_puzzle_hash
            FROM vault_recoveries LEFT JOIN vault_configs USING (inner_puzzle_hash)
            WHERE origin != ?
            ",
        )
        .bind(VaultRecoveryOrigin::Unknown as u8)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ExpectedVaultRecovery {
                inner_puzzle_hash: row.get::<Vec<u8>, _>("inner_puzzle_hash").convert()?,
                target_inner_puzzle_hash: row
                    .get::<Option<Vec<u8>>, _>("target_inner_puzzle_hash")
                    .convert()?,
            })
        })
        .collect()
    }

    pub async fn signed_vault_stops(&self) -> Result<Vec<SignedVaultStop>> {
        sqlx::query("SELECT * FROM vault_recovery_stops")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| {
                Ok(SignedVaultStop {
                    coin_id: row.get::<Vec<u8>, _>("coin_hash").convert()?,
                    inner_puzzle_hash: row.get::<Vec<u8>, _>("inner_puzzle_hash").convert()?,
                    expiration_timestamp: row.get::<i64, _>("expiration_timestamp").convert()?,
                })
            })
            .collect()
    }

    pub async fn vault_recovery(
        &self,
        inner_puzzle_hash: Bytes32,
    ) -> Result<Option<VaultRecoveryRow>> {
        vault_recovery(&self.pool, inner_puzzle_hash).await
    }

    /// Marks a recovery as one that the user started elsewhere, so that they aren't warned about it.
    pub async fn acknowledge_vault_recovery(&self, inner_puzzle_hash: Bytes32) -> Result<()> {
        sqlx::query(
            "UPDATE vault_recoveries SET origin = ? WHERE inner_puzzle_hash = ? AND origin = ?",
        )
        .bind(VaultRecoveryOrigin::Acknowledged as u8)
        .bind(inner_puzzle_hash.as_ref())
        .bind(VaultRecoveryOrigin::Unknown as u8)
        .execute(&self.pool)
        .await?;

        Ok(())
    }
}

impl DatabaseTx<'_> {
    pub async fn vault_recovery(
        &mut self,
        inner_puzzle_hash: Bytes32,
    ) -> Result<Option<VaultRecoveryRow>> {
        vault_recovery(&mut *self.tx, inner_puzzle_hash).await
    }

    /// Saves a recovery. If it's already known, who started it is only updated if it was unknown,
    /// so that finding it on chain doesn't forget that this wallet started it.
    pub async fn upsert_vault_recovery(&mut self, recovery: VaultRecoveryRow) -> Result<()> {
        sqlx::query(
            "
            INSERT INTO vault_recoveries (inner_puzzle_hash, custody_side_hash, finish_hash, origin)
            VALUES (?, ?, ?, ?)
            ON CONFLICT (inner_puzzle_hash) DO UPDATE SET origin = excluded.origin
            WHERE origin = 0
            ",
        )
        .bind(recovery.inner_puzzle_hash.as_ref())
        .bind(recovery.custody_side_hash.as_ref())
        .bind(recovery.finish_hash.as_ref())
        .bind(recovery.origin as u8)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }
}

impl DatabaseTx<'_> {
    /// Remembers that this wallet signed something to stop a recovery.
    pub async fn insert_signed_vault_stop(&mut self, stop: SignedVaultStop) -> Result<()> {
        sqlx::query(
            "
            INSERT INTO vault_recovery_stops (coin_hash, inner_puzzle_hash, expiration_timestamp)
            VALUES (?, ?, ?)
            ON CONFLICT (coin_hash, inner_puzzle_hash) DO UPDATE SET
                expiration_timestamp = MAX(expiration_timestamp, excluded.expiration_timestamp)
            ",
        )
        .bind(stop.coin_id.as_ref())
        .bind(stop.inner_puzzle_hash.as_ref())
        .bind(i64::try_from(stop.expiration_timestamp)?)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }
}

async fn vault_recovery(
    conn: impl SqliteExecutor<'_>,
    inner_puzzle_hash: Bytes32,
) -> Result<Option<VaultRecoveryRow>> {
    let Some(row) = sqlx::query("SELECT * FROM vault_recoveries WHERE inner_puzzle_hash = ?")
        .bind(inner_puzzle_hash.as_ref())
        .fetch_optional(conn)
        .await?
    else {
        return Ok(None);
    };

    Ok(Some(VaultRecoveryRow {
        inner_puzzle_hash,
        custody_side_hash: row.get::<Vec<u8>, _>("custody_side_hash").convert()?,
        finish_hash: row.get::<Vec<u8>, _>("finish_hash").convert()?,
        origin: match row.get::<i64, _>("origin") {
            0 => VaultRecoveryOrigin::Unknown,
            1 => VaultRecoveryOrigin::Sage,
            2 => VaultRecoveryOrigin::Acknowledged,
            _ => return Err(DatabaseError::InvalidEnumVariant),
        },
    }))
}
