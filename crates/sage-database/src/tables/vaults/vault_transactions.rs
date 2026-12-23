use chia_wallet_sdk::{chia::traits::Streamable, prelude::*};
use sqlx::Row;

use crate::{Convert, Database, DatabaseTx, Result};

/// A transaction that the vault signed, which could still be confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultTransaction {
    pub hash: Bytes32,
    /// It's as it was signed, though the vault may have moved on to a newer coin since.
    pub spend_bundle: SpendBundle,
    pub expiration_timestamp: u64,
    /// The coins that the vault approved the spends of.
    pub coin_ids: Vec<Bytes32>,
    /// Whether it's this wallet that submits it, rather than whoever asked for it to be signed.
    pub is_submitted: bool,
}

impl Database {
    pub async fn vault_transactions(&self) -> Result<Vec<VaultTransaction>> {
        let mut transactions = Vec::new();

        let rows = sqlx::query(
            "
            SELECT id, hash, spend_bundle, expiration_timestamp, is_submitted
            FROM vault_transactions
            ORDER BY id
            ",
        )
        .fetch_all(&self.pool)
        .await?;

        for row in rows {
            let coin_ids = sqlx::query(
                "SELECT coin_hash FROM vault_transaction_coins WHERE vault_transaction_id = ?",
            )
            .bind(row.get::<i64, _>("id"))
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| row.get::<Vec<u8>, _>("coin_hash").convert())
            .collect::<Result<_>>()?;

            transactions.push(VaultTransaction {
                hash: row.get::<Vec<u8>, _>("hash").convert()?,
                spend_bundle: SpendBundle::from_bytes(row.get("spend_bundle"))?,
                expiration_timestamp: row.get::<i64, _>("expiration_timestamp").try_into()?,
                coin_ids,
                is_submitted: row.get("is_submitted"),
            });
        }

        Ok(transactions)
    }

    /// Whether this wallet submits a transaction for the vault until it can't be confirmed anymore.
    pub async fn is_vault_transaction(&self, hash: Bytes32) -> Result<bool> {
        Ok(
            sqlx::query("SELECT 1 FROM vault_transactions WHERE hash = ? AND is_submitted")
                .bind(hash.as_ref())
                .fetch_optional(&self.pool)
                .await?
                .is_some(),
        )
    }

    /// Whether anything that the vault signed is being submitted, and isn't in a block yet.
    pub async fn is_vault_transaction_pending(&self) -> Result<bool> {
        Ok(sqlx::query(
            "
            SELECT 1 FROM vault_transactions
            WHERE is_submitted AND hash IN (SELECT hash FROM mempool_items)
            ",
        )
        .fetch_optional(&self.pool)
        .await?
        .is_some())
    }
}

impl DatabaseTx<'_> {
    pub async fn insert_vault_transaction(&mut self, transaction: &VaultTransaction) -> Result<()> {
        // Once it was submitted, signing it again doesn't change that.
        let is_submitted = transaction.is_submitted
            || sqlx::query("SELECT 1 FROM vault_transactions WHERE hash = ? AND is_submitted")
                .bind(transaction.hash.as_ref())
                .fetch_optional(&mut *self.tx)
                .await?
                .is_some();

        self.delete_vault_transaction(transaction.hash).await?;

        // An offer can be made to last for longer than what fits.
        let expiration = i64::try_from(transaction.expiration_timestamp).unwrap_or(i64::MAX);

        let id: i64 = sqlx::query(
            "
            INSERT INTO vault_transactions (hash, spend_bundle, expiration_timestamp, is_submitted)
            VALUES (?, ?, ?, ?)
            RETURNING id
            ",
        )
        .bind(transaction.hash.as_ref())
        .bind(transaction.spend_bundle.to_bytes()?)
        .bind(expiration)
        .bind(is_submitted)
        .fetch_one(&mut *self.tx)
        .await?
        .get("id");

        for coin_id in &transaction.coin_ids {
            sqlx::query(
                "
                INSERT INTO vault_transaction_coins (vault_transaction_id, coin_hash) VALUES (?, ?)
                ",
            )
            .bind(id)
            .bind(coin_id.as_ref())
            .execute(&mut *self.tx)
            .await?;
        }

        Ok(())
    }

    pub async fn delete_vault_transaction(&mut self, hash: Bytes32) -> Result<()> {
        sqlx::query("DELETE FROM vault_transactions WHERE hash = ?")
            .bind(hash.as_ref())
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }
}
