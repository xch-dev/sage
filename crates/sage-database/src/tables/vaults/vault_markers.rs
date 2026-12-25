use chia_wallet_sdk::prelude::*;
use sqlx::Row;

use crate::{Convert, Database, DatabaseTx, Result};

/// A recovery key's marker, which may not be on chain yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultMarkerRow {
    pub public_key: PublicKey,
    /// `None` if this wallet never had the key, so it can't make the marker.
    pub signature: Option<Signature>,
    /// The marker itself, once it's on chain.
    pub coin_id: Option<Bytes32>,
    /// Whether the marker has been looked for. Until then, not having a coin doesn't mean anything.
    pub is_checked: bool,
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
            signature: row.get::<Option<Vec<u8>>, _>("signature").convert()?,
            coin_id: row.get::<Option<Vec<u8>>, _>("coin_hash").convert()?,
            is_checked: row.get("is_checked"),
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
        sqlx::query(
            "
            INSERT INTO vault_markers (public_key, signature) VALUES (?, ?)
            ON CONFLICT (public_key) DO UPDATE SET signature = excluded.signature
            WHERE signature IS NULL
            ",
        )
        .bind(public_key.to_bytes().as_slice())
        .bind(signature.to_bytes().as_slice())
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    /// Records where a marker is on chain, or that it isn't there. Returns whether that's new.
    pub async fn set_vault_marker_coin(
        &mut self,
        public_key: PublicKey,
        coin: Option<(Bytes32, u32)>,
    ) -> Result<bool> {
        let (coin_id, height) = coin.unzip();

        let result = sqlx::query(
            "
            INSERT INTO vault_markers (public_key, coin_hash, created_height, is_checked)
            VALUES (?, ?, ?, TRUE)
            ON CONFLICT (public_key) DO UPDATE SET
                coin_hash = excluded.coin_hash,
                created_height = excluded.created_height,
                is_checked = TRUE
            WHERE coin_hash IS NOT excluded.coin_hash
                OR created_height IS NOT excluded.created_height
                OR is_checked = FALSE
            ",
        )
        .bind(public_key.to_bytes().as_slice())
        .bind(coin_id.as_ref().map(AsRef::<[u8]>::as_ref))
        .bind(height)
        .execute(&mut *self.tx)
        .await?;

        Ok(result.rows_affected() > 0)
    }
}
