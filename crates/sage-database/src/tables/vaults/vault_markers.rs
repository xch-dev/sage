use chia_wallet_sdk::prelude::*;
use sqlx::Row;

use crate::{Convert, Database, DatabaseTx, Result};

/// A recovery key's marker, which may not be on chain yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultMarkerRow {
    pub public_key: PublicKey,
    pub signature: Signature,
    /// The marker itself, once it's on chain.
    pub coin_id: Option<Bytes32>,
}

impl Database {
    pub async fn vault_marker(&self, public_key: PublicKey) -> Result<Option<VaultMarkerRow>> {
        let Some(row) = sqlx::query("SELECT * FROM vault_markers WHERE public_key = ?")
            .bind(public_key.to_bytes().as_slice())
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };

        Ok(Some(VaultMarkerRow {
            public_key,
            signature: row.get::<Vec<u8>, _>("signature").convert()?,
            coin_id: row.get::<Option<Vec<u8>>, _>("coin_hash").convert()?,
        }))
    }
}

impl DatabaseTx<'_> {
    /// Keeps a marker's signature, so that it can be put on chain without the key.
    pub async fn insert_vault_marker(
        &mut self,
        public_key: PublicKey,
        signature: &Signature,
    ) -> Result<()> {
        sqlx::query("INSERT OR IGNORE INTO vault_markers (public_key, signature) VALUES (?, ?)")
            .bind(public_key.to_bytes().as_slice())
            .bind(signature.to_bytes().as_slice())
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }

    /// Records where a marker is on chain, or that it isn't there anymore.
    pub async fn set_vault_marker_coin(
        &mut self,
        public_key: PublicKey,
        coin: Option<(Bytes32, u32)>,
    ) -> Result<()> {
        let (coin_id, height) = coin.unzip();

        sqlx::query(
            "UPDATE vault_markers SET coin_hash = ?, created_height = ? WHERE public_key = ?",
        )
        .bind(coin_id.as_ref().map(AsRef::<[u8]>::as_ref))
        .bind(height)
        .bind(public_key.to_bytes().as_slice())
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }
}
