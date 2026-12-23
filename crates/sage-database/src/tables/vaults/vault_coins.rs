use std::collections::HashMap;

use chia_wallet_sdk::{
    chia::puzzle_types::{EveProof, LineageProof, Proof},
    prelude::*,
};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};

use crate::{Convert, Database, DatabaseTx, Result};

/// A coin in a vault's history, which starts with its launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultCoin {
    pub coin: Coin,
    /// `None` for the launcher, and for a coin whose inner puzzle isn't known yet.
    pub inner_puzzle_hash: Option<Bytes32>,
    /// `None` if the coin isn't on chain, such as after a reorg.
    pub created_height: Option<u32>,
    pub spent_height: Option<u32>,
    /// Whether the coin's spend ended the vault.
    pub is_melted: bool,
    /// Whether peers agree that whatever the vault was before this coin is final.
    pub is_settled: bool,
    pub created_timestamp: Option<u64>,
}

/// A vault's coins from its launcher to the newest one that has been followed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VaultHistory {
    pub coins: Vec<VaultCoin>,
}

impl VaultHistory {
    /// Puts the coins that are on chain in order. Each spend of a singleton creates at most one
    /// more, so there's only one way to do it.
    fn new(launcher_id: Bytes32, coins: Vec<VaultCoin>) -> Self {
        let mut launcher = None;
        let mut children = HashMap::new();

        for coin in coins {
            if coin.created_height.is_none() {
                continue;
            }

            if coin.coin.coin_id() == launcher_id {
                launcher = Some(coin);
            } else {
                children.insert(coin.coin.parent_coin_info, coin);
            }
        }

        let mut coins = Vec::new();
        let mut next = launcher;

        while let Some(coin) = next {
            next = children.remove(&coin.coin.coin_id());
            coins.push(coin);
        }

        Self { coins }
    }

    /// The newest coin that has been followed. It's the launcher if nothing after that has been.
    pub fn tip(&self) -> Option<&VaultCoin> {
        self.coins.last()
    }

    /// The vault's current coin, if the vault has been followed all the way to it.
    pub fn current(&self) -> Option<&VaultCoin> {
        self.tip()
            .filter(|tip| self.coins.len() > 1 && tip.spent_height.is_none())
    }

    pub fn is_melted(&self) -> bool {
        self.tip().is_some_and(|tip| tip.is_melted)
    }

    /// Everything a spend needs to prove that the coin at this index belongs to the vault.
    pub fn proof(&self, index: usize) -> Option<Proof> {
        let parent = self.coins.get(index.checked_sub(1)?)?;

        if index == 1 {
            return Some(Proof::Eve(EveProof {
                parent_parent_coin_info: parent.coin.parent_coin_info,
                parent_amount: parent.coin.amount,
            }));
        }

        Some(Proof::Lineage(LineageProof {
            parent_parent_coin_info: parent.coin.parent_coin_info,
            parent_inner_puzzle_hash: parent.inner_puzzle_hash?,
            parent_amount: parent.coin.amount,
        }))
    }

    pub fn current_proof(&self) -> Option<Proof> {
        self.current()?;
        self.proof(self.coins.len() - 1)
    }

    /// The last coin from before the vault became what it is now, if that's different.
    pub fn replaced(&self) -> Option<&VaultCoin> {
        let current = self.current()?;

        self.coins
            .iter()
            .rfind(|coin| coin.inner_puzzle_hash != current.inner_puzzle_hash)
    }

    /// Whether every coin's inner puzzle is known, all the way from the launcher.
    pub fn is_complete(&self) -> bool {
        self.current().is_some()
            && self.coins[1..]
                .iter()
                .all(|coin| coin.inner_puzzle_hash.is_some())
    }

    /// Whether the vault has ever had this inner puzzle.
    pub fn has_had(&self, inner_puzzle_hash: Bytes32) -> bool {
        self.coins
            .iter()
            .any(|coin| coin.inner_puzzle_hash == Some(inner_puzzle_hash))
    }
}

impl Database {
    pub async fn vault_history(&self, launcher_id: Bytes32) -> Result<VaultHistory> {
        vault_history(&self.pool, launcher_id).await
    }

    pub async fn vault_coin(&self, coin_id: Bytes32) -> Result<Option<VaultCoin>> {
        vault_coin(&self.pool, coin_id).await
    }

    /// The vault's newest coin, and all that were created or spent from this height on. These are
    /// the ones that a reorg could still change.
    pub async fn recent_vault_coin_ids(&self, height: u32) -> Result<Vec<Bytes32>> {
        recent_vault_coin_ids(&self.pool, height).await
    }
}

impl DatabaseTx<'_> {
    pub async fn vault_history(&mut self, launcher_id: Bytes32) -> Result<VaultHistory> {
        vault_history(&mut *self.tx, launcher_id).await
    }

    pub async fn vault_coin(&mut self, coin_id: Bytes32) -> Result<Option<VaultCoin>> {
        vault_coin(&mut *self.tx, coin_id).await
    }

    /// Whether a coin is the vault itself. That includes the next one, before it's been followed.
    /// Every odd output of a singleton is its next coin.
    pub async fn is_vault_coin(&mut self, coin: Coin) -> Result<bool> {
        Ok(
            sqlx::query("SELECT 1 FROM vault_coins WHERE hash = ?1 OR (hash = ?2 AND ?3) LIMIT 1")
                .bind(coin.coin_id().as_ref())
                .bind(coin.parent_coin_info.as_ref())
                .bind(coin.amount % 2 == 1)
                .fetch_optional(&mut *self.tx)
                .await?
                .is_some(),
        )
    }

    /// Adds a vault coin, or updates where it is on chain. An inner puzzle hash that's already
    /// known is kept.
    pub async fn upsert_vault_coin(
        &mut self,
        coin_state: CoinState,
        inner_puzzle_hash: Option<Bytes32>,
    ) -> Result<()> {
        let coin = coin_state.coin;

        for height in [coin_state.created_height, coin_state.spent_height]
            .into_iter()
            .flatten()
        {
            self.insert_height(height).await?;
        }

        sqlx::query(
            "
            INSERT INTO vault_coins (
                hash, parent_coin_hash, puzzle_hash, amount, inner_puzzle_hash,
                created_height, spent_height
            )
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT (hash) DO UPDATE SET
                inner_puzzle_hash = COALESCE(inner_puzzle_hash, excluded.inner_puzzle_hash),
                created_height = excluded.created_height,
                spent_height = excluded.spent_height,
                is_melted = is_melted AND excluded.spent_height IS NOT NULL,
                is_settled = is_settled AND excluded.created_height IS NOT NULL
            ",
        )
        .bind(coin.coin_id().as_ref())
        .bind(coin.parent_coin_info.as_ref())
        .bind(coin.puzzle_hash.as_ref())
        .bind(coin.amount.to_be_bytes().as_slice())
        .bind(inner_puzzle_hash.as_ref().map(AsRef::<[u8]>::as_ref))
        .bind(coin_state.created_height)
        .bind(coin_state.spent_height)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    /// Records that a vault coin's spend ended the vault, or that it didn't.
    pub async fn set_vault_melted(&mut self, coin_id: Bytes32, is_melted: bool) -> Result<()> {
        sqlx::query("UPDATE vault_coins SET is_melted = ? WHERE hash = ?")
            .bind(is_melted)
            .bind(coin_id.as_ref())
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }

    /// Records that whatever the vault was before this coin is final.
    pub async fn settle_vault_coin(&mut self, coin_id: Bytes32) -> Result<()> {
        sqlx::query("UPDATE vault_coins SET is_settled = TRUE WHERE hash = ?")
            .bind(coin_id.as_ref())
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }
}

fn vault_coin_from_row(row: &SqliteRow) -> Result<VaultCoin> {
    Ok(VaultCoin {
        coin: Coin::new(
            row.get::<Vec<u8>, _>("parent_coin_hash").convert()?,
            row.get::<Vec<u8>, _>("puzzle_hash").convert()?,
            row.get::<Vec<u8>, _>("amount").convert()?,
        ),
        inner_puzzle_hash: row
            .get::<Option<Vec<u8>>, _>("inner_puzzle_hash")
            .convert()?,
        created_height: row.get::<Option<i64>, _>("created_height").convert()?,
        spent_height: row.get::<Option<i64>, _>("spent_height").convert()?,
        is_melted: row.get("is_melted"),
        is_settled: row.get("is_settled"),
        created_timestamp: row.get::<Option<i64>, _>("timestamp").convert()?,
    })
}

async fn vault_history(
    conn: impl SqliteExecutor<'_>,
    launcher_id: Bytes32,
) -> Result<VaultHistory> {
    let coins = sqlx::query(
        "
        SELECT vault_coins.*, blocks.timestamp FROM vault_coins
        LEFT JOIN blocks ON blocks.height = vault_coins.created_height
        ",
    )
    .fetch_all(conn)
    .await?
    .iter()
    .map(vault_coin_from_row)
    .collect::<Result<_>>()?;

    Ok(VaultHistory::new(launcher_id, coins))
}

async fn vault_coin(conn: impl SqliteExecutor<'_>, coin_id: Bytes32) -> Result<Option<VaultCoin>> {
    sqlx::query(
        "
        SELECT vault_coins.*, blocks.timestamp FROM vault_coins
        LEFT JOIN blocks ON blocks.height = vault_coins.created_height
        WHERE hash = ?
        ",
    )
    .bind(coin_id.as_ref())
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(vault_coin_from_row)
    .transpose()
}

async fn recent_vault_coin_ids(conn: impl SqliteExecutor<'_>, height: u32) -> Result<Vec<Bytes32>> {
    sqlx::query(
        "
        SELECT hash FROM vault_coins
        WHERE created_height IS NOT NULL
        AND (spent_height IS NULL OR created_height >= ?1 OR spent_height >= ?1)
        ORDER BY created_height, id
        ",
    )
    .bind(height)
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| row.get::<Vec<u8>, _>("hash").convert())
    .collect()
}
