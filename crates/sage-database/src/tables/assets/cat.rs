use chia_wallet_sdk::prelude::Bytes32;
use sqlx::{QueryBuilder, query};

use crate::{Asset, AssetKind, Convert, Database, Result};

impl Database {
    /// Read only the saved names and tickers, in request order. Missing tokens and
    /// non-token assets have neither, even if a DID or NFT has a name of its own.
    pub async fn token_names(
        &self,
        hashes: &[Bytes32],
    ) -> Result<Vec<(Option<String>, Option<String>)>> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }

        let mut query = QueryBuilder::new("WITH requested(position, hash) AS (");
        query.push_values((0_i64..).zip(hashes), |mut row, (position, hash)| {
            row.push_bind(position).push_bind(hash.as_ref());
        });
        query.push(
            ")
            SELECT assets.name, assets.ticker FROM requested
            LEFT JOIN assets ON assets.hash = requested.hash AND assets.kind = 0
            ORDER BY requested.position",
        );

        // Each batch length produces a different statement.
        Ok(query
            .build_query_as()
            .persistent(false)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn all_cats(&self) -> Result<Vec<Asset>> {
        query!(
            "
            SELECT
                hash, name, icon_url, description, ticker, precision,
                is_visible, is_sensitive_content, hidden_puzzle_hash
            FROM assets
            WHERE assets.kind = 0 AND assets.id != 0
            ORDER BY name ASC
            "
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(Asset {
                hash: row.hash.convert()?,
                name: row.name,
                ticker: row.ticker,
                precision: row.precision.convert()?,
                icon_url: row.icon_url,
                description: row.description,
                is_visible: row.is_visible,
                is_sensitive_content: row.is_sensitive_content,
                hidden_puzzle_hash: row.hidden_puzzle_hash.convert()?,
                kind: AssetKind::Token,
            })
        })
        .collect()
    }

    pub async fn owned_cats(&self) -> Result<Vec<Asset>> {
        query!(
            "
            SELECT
                hash, name, icon_url, description, ticker, precision,
                is_visible, is_sensitive_content, hidden_puzzle_hash
            FROM assets
            WHERE assets.kind = 0 AND assets.id != 0
            AND EXISTS (
                SELECT 1 FROM coins
                INNER JOIN p2_puzzles ON p2_puzzles.id = coins.p2_puzzle_id
                WHERE coins.asset_id = assets.id
            )
            ORDER BY name ASC
            "
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(Asset {
                hash: row.hash.convert()?,
                name: row.name,
                ticker: row.ticker,
                precision: row.precision.convert()?,
                icon_url: row.icon_url,
                description: row.description,
                is_visible: row.is_visible,
                is_sensitive_content: row.is_sensitive_content,
                hidden_puzzle_hash: row.hidden_puzzle_hash.convert()?,
                kind: AssetKind::Token,
            })
        })
        .collect()
    }
}
