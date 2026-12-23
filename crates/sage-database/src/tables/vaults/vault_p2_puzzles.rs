use std::collections::HashMap;

use chia_wallet_sdk::{driver::P2ConditionsOrSingletonVersion, prelude::*};
use sqlx::{Row, SqliteExecutor};

use crate::{Convert, Database, DatabaseError, DatabaseTx, Result};

/// The puzzle of coins that a vault has reserved for an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultReservedP2 {
    /// The nonce of the vault's side, which can take the coins back.
    pub nonce: u32,
    pub version: P2ConditionsOrSingletonVersion,
    /// The hash of the side with the fixed conditions.
    pub fixed_conditions_hash: Bytes32,
}

/// A coin that a vault has reserved for an offer, and hasn't been used yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultReservedCoinRow {
    pub coin_id: Bytes32,
    pub amount: u64,
    pub asset_hash: Bytes32,
    /// The offer that it's for, if the wallet has it.
    pub offer_id: Option<Bytes32>,
}

/// An address of the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultAddressRow {
    pub p2_puzzle_hash: Bytes32,
    pub launcher_id: Bytes32,
    pub nonce: u32,
}

impl Database {
    pub async fn vault_addresses(&self, limit: u32, offset: u32) -> Result<Vec<VaultAddressRow>> {
        sqlx::query(
            "
            SELECT hash, launcher_id, nonce FROM p2_singletons
            INNER JOIN p2_puzzles ON p2_puzzles.id = p2_singletons.p2_puzzle_id
            ORDER BY nonce LIMIT ? OFFSET ?
            ",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(VaultAddressRow {
                p2_puzzle_hash: row.get::<Vec<u8>, _>("hash").convert()?,
                launcher_id: row.get::<Vec<u8>, _>("launcher_id").convert()?,
                nonce: row.get::<i64, _>("nonce").convert()?,
            })
        })
        .collect()
    }

    /// The address nonces are always used in order, so this is also the next one.
    pub async fn vault_address_count(&self) -> Result<u32> {
        vault_address_count(&self.pool).await
    }

    /// The coins that are reserved, except for those that are being spent already.
    pub async fn vault_reserved_coins(&self) -> Result<Vec<VaultReservedCoinRow>> {
        sqlx::query(
            "
            SELECT coin_hash, amount, asset_hash, (
                SELECT offers.hash FROM offers
                INNER JOIN offer_coins ON offer_coins.offer_id = offers.id
                WHERE offer_coins.coin_id = wallet_coins.coin_id
                LIMIT 1
            ) AS reserved_for
            FROM wallet_coins
            WHERE p2_puzzle_kind = 7 AND created_height IS NOT NULL AND spent_height IS NULL
            AND mempool_item_hash IS NULL
            ORDER BY created_height, coin_hash
            ",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(VaultReservedCoinRow {
                coin_id: row.get::<Vec<u8>, _>("coin_hash").convert()?,
                amount: row.get::<Vec<u8>, _>("amount").convert()?,
                asset_hash: row.get::<Vec<u8>, _>("asset_hash").convert()?,
                offer_id: row.get::<Option<Vec<u8>>, _>("reserved_for").convert()?,
            })
        })
        .collect()
    }

    /// What each of the coins that are reserved is reserved for, for as long as an offer could still
    /// take it.
    pub async fn vault_reserved_conditions_by_coin(&self) -> Result<HashMap<Bytes32, Program>> {
        sqlx::query(
            "
            SELECT coins.hash AS coin_hash, fixed_conditions FROM coins
            INNER JOIN p2_conditions_or_singletons
            ON p2_conditions_or_singletons.p2_puzzle_id = coins.p2_puzzle_id
            WHERE coins.spent_height IS NULL
            ",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                row.get::<Vec<u8>, _>("coin_hash").convert()?,
                Program::from(row.get::<Vec<u8>, _>("fixed_conditions")),
            ))
        })
        .collect()
    }

    /// The fixed conditions of reserved coins, which taking the offer runs.
    pub async fn vault_reserved_conditions(
        &self,
        p2_puzzle_hash: Bytes32,
    ) -> Result<Option<Program>> {
        Ok(sqlx::query(
            "
            SELECT fixed_conditions FROM p2_conditions_or_singletons
            INNER JOIN p2_puzzles ON p2_puzzles.id = p2_conditions_or_singletons.p2_puzzle_id
            WHERE hash = ?
            ",
        )
        .bind(p2_puzzle_hash.as_ref())
        .fetch_optional(&self.pool)
        .await?
        .map(|row| Program::from(row.get::<Vec<u8>, _>("fixed_conditions"))))
    }
}

impl DatabaseTx<'_> {
    /// The vault that the wallet is for. Its addresses are saved before anything is synced, so this
    /// is known even if the vault itself hasn't been found yet.
    pub async fn vault_launcher_id(&mut self) -> Result<Option<Bytes32>> {
        sqlx::query("SELECT launcher_id FROM p2_singletons LIMIT 1")
            .fetch_optional(&mut *self.tx)
            .await?
            .map(|row| row.get::<Vec<u8>, _>("launcher_id").convert())
            .transpose()
    }

    pub async fn vault_address_count(&mut self) -> Result<u32> {
        vault_address_count(&mut *self.tx).await
    }

    /// The highest nonce of an address that has ever received something.
    pub async fn max_used_vault_nonce(&mut self) -> Result<Option<u32>> {
        sqlx::query(
            "
            SELECT MAX(nonce) AS nonce FROM p2_singletons
            WHERE EXISTS (
                SELECT 1 FROM coins WHERE coins.p2_puzzle_id = p2_singletons.p2_puzzle_id
            )
            ",
        )
        .fetch_one(&mut *self.tx)
        .await?
        .get::<Option<i64>, _>("nonce")
        .convert()
    }

    pub async fn insert_vault_address(&mut self, address: VaultAddressRow) -> Result<()> {
        sqlx::query("INSERT OR IGNORE INTO p2_puzzles (hash, kind) VALUES (?, 6)")
            .bind(address.p2_puzzle_hash.as_ref())
            .execute(&mut *self.tx)
            .await?;

        sqlx::query(
            "
            INSERT OR IGNORE INTO p2_singletons (p2_puzzle_id, launcher_id, nonce)
            VALUES ((SELECT id FROM p2_puzzles WHERE hash = ? AND kind = 6), ?, ?)
            ",
        )
        .bind(address.p2_puzzle_hash.as_ref())
        .bind(address.launcher_id.as_ref())
        .bind(address.nonce)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    pub async fn insert_vault_reserved_p2_puzzle(
        &mut self,
        p2_puzzle_hash: Bytes32,
        reserved: VaultReservedP2,
        fixed_conditions: &Program,
    ) -> Result<()> {
        sqlx::query("INSERT OR IGNORE INTO p2_puzzles (hash, kind) VALUES (?, 7)")
            .bind(p2_puzzle_hash.as_ref())
            .execute(&mut *self.tx)
            .await?;

        sqlx::query(
            "
            INSERT OR IGNORE INTO p2_conditions_or_singletons (
                p2_puzzle_id, nonce, version, fixed_conditions_hash, fixed_conditions
            )
            VALUES ((SELECT id FROM p2_puzzles WHERE hash = ? AND kind = 7), ?, ?, ?, ?)
            ",
        )
        .bind(p2_puzzle_hash.as_ref())
        .bind(reserved.nonce)
        .bind(match reserved.version {
            P2ConditionsOrSingletonVersion::Legacy => 0,
            P2ConditionsOrSingletonVersion::FixedPuzzleMember => 1,
        })
        .bind(reserved.fixed_conditions_hash.as_ref())
        .bind(fixed_conditions.as_ref())
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }
}

async fn vault_address_count(conn: impl SqliteExecutor<'_>) -> Result<u32> {
    sqlx::query("SELECT COALESCE(MAX(nonce) + 1, 0) AS count FROM p2_singletons")
        .fetch_one(conn)
        .await?
        .get::<i64, _>("count")
        .convert()
}

pub(crate) async fn vault_address_nonce(
    conn: impl SqliteExecutor<'_>,
    p2_puzzle_hash: Bytes32,
) -> Result<Option<u32>> {
    sqlx::query(
        "
        SELECT nonce FROM p2_singletons
        INNER JOIN p2_puzzles ON p2_puzzles.id = p2_singletons.p2_puzzle_id
        WHERE hash = ?
        ",
    )
    .bind(p2_puzzle_hash.as_ref())
    .fetch_optional(conn)
    .await?
    .map(|row| row.get::<i64, _>("nonce").convert())
    .transpose()
}

pub(crate) async fn vault_reserved_p2(
    conn: impl SqliteExecutor<'_>,
    p2_puzzle_hash: Bytes32,
) -> Result<VaultReservedP2> {
    let row = sqlx::query(
        "
        SELECT nonce, version, fixed_conditions_hash FROM p2_conditions_or_singletons
        INNER JOIN p2_puzzles ON p2_puzzles.id = p2_conditions_or_singletons.p2_puzzle_id
        WHERE hash = ?
        ",
    )
    .bind(p2_puzzle_hash.as_ref())
    .fetch_one(conn)
    .await?;

    Ok(VaultReservedP2 {
        nonce: row.get::<i64, _>("nonce").convert()?,
        version: match row.get::<i64, _>("version") {
            0 => P2ConditionsOrSingletonVersion::Legacy,
            1 => P2ConditionsOrSingletonVersion::FixedPuzzleMember,
            _ => return Err(DatabaseError::InvalidEnumVariant),
        },
        fixed_conditions_hash: row.get::<Vec<u8>, _>("fixed_conditions_hash").convert()?,
    })
}
