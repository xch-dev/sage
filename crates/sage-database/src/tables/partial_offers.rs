use std::num::NonZeroU64;

use chia_wallet_sdk::{
    chia::puzzle_types::LineageProof,
    driver::{PartialOfferAsset, PartialOfferInfo},
    prelude::*,
    types::puzzles::PartialOfferPrice,
};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};

use crate::{Convert, Database, DatabaseError, DatabaseTx, OfferStatus, Result, offer_status};

/// A CHIP-0052 partial offer that the wallet made, or found on chain with the wallet as its maker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialOfferRow {
    /// The id of the first offer coin, which identifies the offer across fills.
    pub offer_id: Bytes32,
    /// The coin that currently holds the offered funds, until the offer is completed or cancelled.
    pub coin_id: Option<Bytes32>,
    pub offered_asset: PartialOfferAsset,
    pub requested_asset: PartialOfferAsset,
    pub maker_puzzle_hash: Bytes32,
    /// The amount of the offered asset in the first offer coin.
    pub initial_amount: u64,
    /// The full terms, once they're known. The creation memos of the first coin only give the
    /// maker and the requested asset, so an offer found on chain has none until its offer string
    /// is imported or its first fill reveals them.
    pub info: Option<PartialOfferInfo>,
    pub status: OfferStatus,
    /// The latest `partial1...` string, for the current coin.
    pub encoded_offer: Option<String>,
    /// When the first coin was created if that's known, and when the offer was saved otherwise.
    pub inserted_timestamp: u64,
}

/// One fill of a partial offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartialOfferFillRow {
    /// The offer coin that the fill spent.
    pub coin_id: Bytes32,
    /// The amount of the requested asset that was paid to the maker.
    pub requested_amount: u64,
    /// The amount of the offered asset that was released to the taker.
    pub offered_amount: u64,
    pub height: u32,
    pub timestamp: Option<u64>,
}

/// The p2 puzzle of a partial offer coin, which the maker can spend to claw the coin back.
#[derive(Debug, Clone, Copy)]
pub struct PartialOfferP2 {
    /// The key of the maker's puzzle, if it belongs to this wallet.
    pub public_key: Option<PublicKey>,
    pub partial_puzzle_hash: Bytes32,
    pub maker_puzzle_hash: Bytes32,
}

const PARTIAL_OFFER_COLUMNS: &str = "
    partial_offers.hash, partial_offers.coin_hash, offered_asset_hash,
    offered_hidden_puzzle_hash, requested_asset_hash, requested_hidden_puzzle_hash,
    maker_puzzle_hash, initial_amount, price_numerator, price_denominator,
    min_requested_amount, expiration_timestamp, required_fee, status, encoded_offer,
    COALESCE(
        (
            SELECT blocks.timestamp FROM coins
            INNER JOIN blocks ON blocks.height = coins.created_height
            WHERE coins.hash = partial_offers.hash
        ),
        inserted_timestamp
    ) AS inserted_timestamp
";

impl Database {
    pub async fn partial_offer(&self, offer_id: Bytes32) -> Result<Option<PartialOfferRow>> {
        partial_offer(&self.pool, offer_id).await
    }

    /// The partial offer that a coin belongs to. See [`DatabaseTx::partial_offer_for_coin`].
    pub async fn partial_offer_for_coin(
        &self,
        coin_id: Bytes32,
    ) -> Result<Option<PartialOfferRow>> {
        partial_offer_for_coin(&self.pool, coin_id).await
    }

    pub async fn partial_offers(
        &self,
        status: Option<OfferStatus>,
    ) -> Result<Vec<PartialOfferRow>> {
        partial_offers(&self.pool, status).await
    }

    /// The partial offers which offer or request an asset.
    pub async fn partial_offers_for_asset(
        &self,
        asset_id: Bytes32,
        status: Option<OfferStatus>,
    ) -> Result<Vec<PartialOfferRow>> {
        partial_offers_for_asset(&self.pool, asset_id, status).await
    }

    /// The fills of a partial offer, oldest first.
    pub async fn partial_offer_fills(&self, offer_id: Bytes32) -> Result<Vec<PartialOfferFillRow>> {
        partial_offer_fills(&self.pool, offer_id).await
    }

    pub async fn delete_partial_offer(&self, offer_id: Bytes32) -> Result<()> {
        sqlx::query("DELETE FROM partial_offers WHERE hash = ?")
            .bind(offer_id.as_ref())
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// A partial offer coin and its lineage proof (if it's a CAT), whether or not the coin's
    /// puzzle has been verified yet.
    pub async fn partial_offer_coin(
        &self,
        coin_id: Bytes32,
    ) -> Result<Option<(Coin, Option<LineageProof>)>> {
        partial_offer_coin(&self.pool, coin_id).await
    }
}

impl DatabaseTx<'_> {
    pub async fn partial_offer(&mut self, offer_id: Bytes32) -> Result<Option<PartialOfferRow>> {
        partial_offer(&mut *self.tx, offer_id).await
    }

    pub async fn partial_offers(
        &mut self,
        status: Option<OfferStatus>,
    ) -> Result<Vec<PartialOfferRow>> {
        partial_offers(&mut *self.tx, status).await
    }

    /// The partial offer that a coin belongs to, which is the one that the coin is the first or
    /// the current coin of, or one of whose fills spent the coin.
    ///
    /// Being created by a fill isn't enough, since whoever fills an offer chooses where the
    /// payment goes and what its memos say. The coin that a fill recreates becomes the offer's
    /// current coin when the fill is recorded.
    pub async fn partial_offer_for_coin(
        &mut self,
        coin_id: Bytes32,
    ) -> Result<Option<PartialOfferRow>> {
        partial_offer_for_coin(&mut *self.tx, coin_id).await
    }

    /// Saves a partial offer, unless one with the same id is already there.
    pub async fn insert_partial_offer(&mut self, row: &PartialOfferRow) -> Result<()> {
        insert_partial_offer(&mut *self.tx, row).await
    }

    /// Fills in the terms of a partial offer, and the offer string of its current coin.
    pub async fn set_partial_offer_info(
        &mut self,
        offer_id: Bytes32,
        info: &PartialOfferInfo,
        encoded_offer: Option<String>,
    ) -> Result<()> {
        set_partial_offer_info(&mut *self.tx, offer_id, info, encoded_offer).await
    }

    /// Moves a partial offer on to the coin that now holds its funds, or to none when it's
    /// completed or cancelled. The offer string is replaced if there's a new one.
    pub async fn set_partial_offer_coin(
        &mut self,
        offer_id: Bytes32,
        coin_id: Option<Bytes32>,
        encoded_offer: Option<String>,
        status: OfferStatus,
    ) -> Result<()> {
        sqlx::query(
            "
            UPDATE partial_offers
            SET coin_hash = ?, encoded_offer = COALESCE(?, encoded_offer), status = ?
            WHERE hash = ?
            ",
        )
        .bind(coin_id.as_deref())
        .bind(encoded_offer)
        .bind(status as u8)
        .bind(offer_id.as_ref())
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    pub async fn update_partial_offer_status(
        &mut self,
        offer_id: Bytes32,
        status: OfferStatus,
    ) -> Result<()> {
        update_partial_offer_status(&mut *self.tx, offer_id, status).await
    }

    pub async fn partial_offer_coin(
        &mut self,
        coin_id: Bytes32,
    ) -> Result<Option<(Coin, Option<LineageProof>)>> {
        partial_offer_coin(&mut *self.tx, coin_id).await
    }

    /// Forgets the fill that a coin's spend was recorded as, and every fill after it, when the
    /// coin is no longer spent at the height of that fill (after a reorg). The offer goes back
    /// to the coin, and is returned so that its status can be set.
    ///
    /// The coin is looked at again if it's spent, so that the spend which replaced the fill
    /// is recorded instead.
    pub async fn rewind_partial_offer_fills(
        &mut self,
        coin_id: Bytes32,
        spent_height: Option<u32>,
    ) -> Result<Option<Bytes32>> {
        let Some(row) = sqlx::query(
            "
            SELECT partial_offer_fills.id, partial_offer_id, partial_offers.hash
            FROM partial_offer_fills
            INNER JOIN partial_offers ON partial_offers.id = partial_offer_id
            WHERE partial_offer_fills.coin_hash = ? AND height IS NOT ?
            ",
        )
        .bind(coin_id.as_ref())
        .bind(spent_height)
        .fetch_optional(&mut *self.tx)
        .await?
        else {
            return Ok(None);
        };

        sqlx::query("DELETE FROM partial_offer_fills WHERE partial_offer_id = ? AND id >= ?")
            .bind(row.get::<i64, _>("partial_offer_id"))
            .bind(row.get::<i64, _>("id"))
            .execute(&mut *self.tx)
            .await?;

        sqlx::query("UPDATE partial_offers SET coin_hash = ?, encoded_offer = NULL WHERE id = ?")
            .bind(coin_id.as_ref())
            .bind(row.get::<i64, _>("partial_offer_id"))
            .execute(&mut *self.tx)
            .await?;

        self.set_children_unsynced(coin_id).await?;

        Ok(Some(row.get::<Vec<u8>, _>("hash").convert()?))
    }

    /// Has the coins that a coin's spend created looked up again.
    pub async fn set_children_unsynced(&mut self, coin_id: Bytes32) -> Result<()> {
        sqlx::query("UPDATE coins SET is_children_synced = FALSE WHERE hash = ?")
            .bind(coin_id.as_ref())
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }

    /// Records a fill of a partial offer, or replaces the one recorded for that coin.
    pub async fn insert_partial_offer_fill(
        &mut self,
        offer_id: Bytes32,
        fill: PartialOfferFillRow,
    ) -> Result<()> {
        sqlx::query(
            "
            INSERT INTO partial_offer_fills (
                partial_offer_id, coin_hash, requested_amount, offered_amount, height
            )
            VALUES ((SELECT id FROM partial_offers WHERE hash = ?), ?, ?, ?, ?)
            ON CONFLICT(coin_hash) DO UPDATE SET
                requested_amount = excluded.requested_amount,
                offered_amount = excluded.offered_amount,
                height = excluded.height
            ",
        )
        .bind(offer_id.as_ref())
        .bind(fill.coin_id.as_ref())
        .bind(fill.requested_amount.to_be_bytes().to_vec())
        .bind(fill.offered_amount.to_be_bytes().to_vec())
        .bind(fill.height)
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }

    /// Inserts the p2 puzzle of the coins of a partial offer with these terms, so that they
    /// count as the wallet's and the maker can claw them back.
    pub async fn insert_partial_offer_p2_puzzle(&mut self, info: &PartialOfferInfo) -> Result<()> {
        let p2_puzzle_hash = info.p2_puzzle_hash();
        let partial_puzzle_hash = Bytes32::from(info.partial_puzzle_hash());

        sqlx::query("INSERT OR IGNORE INTO p2_puzzles (hash, kind) VALUES (?, 5)")
            .bind(p2_puzzle_hash.as_ref())
            .execute(&mut *self.tx)
            .await?;

        sqlx::query(
            "
            INSERT OR IGNORE INTO p2_partial_offers (
                p2_puzzle_id, partial_puzzle_hash, maker_puzzle_hash
            )
            VALUES ((SELECT id FROM p2_puzzles WHERE hash = ? AND kind = 5), ?, ?)
            ",
        )
        .bind(p2_puzzle_hash.as_ref())
        .bind(partial_puzzle_hash.as_ref())
        .bind(info.maker_puzzle_hash.as_ref())
        .execute(&mut *self.tx)
        .await?;

        Ok(())
    }
}

pub(crate) async fn partial_offer_p2(
    conn: impl SqliteExecutor<'_>,
    p2_puzzle_hash: Bytes32,
) -> Result<PartialOfferP2> {
    let row = sqlx::query(
        "
        SELECT partial_puzzle_hash, maker_puzzle_hash, public_keys.key
        FROM p2_puzzles
        INNER JOIN p2_partial_offers ON p2_partial_offers.p2_puzzle_id = p2_puzzles.id
        LEFT JOIN p2_puzzles AS maker ON maker.hash = p2_partial_offers.maker_puzzle_hash
        LEFT JOIN public_keys ON public_keys.p2_puzzle_id = maker.id
        WHERE p2_puzzles.hash = ?
        ",
    )
    .bind(p2_puzzle_hash.as_ref())
    .fetch_one(conn)
    .await?;

    Ok(PartialOfferP2 {
        public_key: row.get::<Option<Vec<u8>>, _>("key").convert()?,
        partial_puzzle_hash: row.get::<Vec<u8>, _>("partial_puzzle_hash").convert()?,
        maker_puzzle_hash: row.get::<Vec<u8>, _>("maker_puzzle_hash").convert()?,
    })
}

fn asset_hash(asset: PartialOfferAsset) -> (Bytes32, Option<Bytes32>) {
    match asset {
        PartialOfferAsset::Xch => (Bytes32::default(), None),
        PartialOfferAsset::Cat {
            asset_id,
            hidden_puzzle_hash,
        } => (asset_id, hidden_puzzle_hash),
    }
}

fn asset_from_hash(
    asset_hash: Vec<u8>,
    hidden_puzzle_hash: Option<Vec<u8>>,
) -> Result<PartialOfferAsset> {
    let asset_id: Bytes32 = asset_hash.convert()?;

    if asset_id == Bytes32::default() {
        return Ok(PartialOfferAsset::Xch);
    }

    Ok(PartialOfferAsset::Cat {
        asset_id,
        hidden_puzzle_hash: hidden_puzzle_hash.convert()?,
    })
}

fn non_zero(value: Vec<u8>) -> Result<NonZeroU64> {
    NonZeroU64::new(value.convert()?).ok_or(DatabaseError::InvalidEnumVariant)
}

pub(crate) fn partial_offer_row(row: &SqliteRow) -> Result<PartialOfferRow> {
    let offered_asset = asset_from_hash(
        row.get("offered_asset_hash"),
        row.get("offered_hidden_puzzle_hash"),
    )?;
    let requested_asset = asset_from_hash(
        row.get("requested_asset_hash"),
        row.get("requested_hidden_puzzle_hash"),
    )?;
    let maker_puzzle_hash = row.get::<Vec<u8>, _>("maker_puzzle_hash").convert()?;

    let info = if let Some(price_numerator) = row.get::<Option<Vec<u8>>, _>("price_numerator") {
        let price_denominator = row
            .get::<Option<Vec<u8>>, _>("price_denominator")
            .ok_or(DatabaseError::InvalidEnumVariant)?;
        let min_requested_amount = row
            .get::<Option<Vec<u8>>, _>("min_requested_amount")
            .ok_or(DatabaseError::InvalidEnumVariant)?;

        Some(PartialOfferInfo {
            offered_asset,
            requested_asset,
            maker_puzzle_hash,
            price: PartialOfferPrice::new(non_zero(price_numerator)?, non_zero(price_denominator)?),
            min_requested_amount: non_zero(min_requested_amount)?,
            expiration: row
                .get::<Option<i64>, _>("expiration_timestamp")
                .map(TryInto::try_into)
                .transpose()?,
            required_fee: row.get::<Option<Vec<u8>>, _>("required_fee").convert()?,
        })
    } else {
        None
    };

    Ok(PartialOfferRow {
        offer_id: row.get::<Vec<u8>, _>("hash").convert()?,
        coin_id: row.get::<Option<Vec<u8>>, _>("coin_hash").convert()?,
        offered_asset,
        requested_asset,
        maker_puzzle_hash,
        initial_amount: row.get::<Vec<u8>, _>("initial_amount").convert()?,
        info,
        status: offer_status(row.get("status"))?,
        encoded_offer: row.get("encoded_offer"),
        inserted_timestamp: row.get::<i64, _>("inserted_timestamp").try_into()?,
    })
}

pub(crate) async fn partial_offer(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
) -> Result<Option<PartialOfferRow>> {
    sqlx::query(&format!(
        "SELECT {PARTIAL_OFFER_COLUMNS} FROM partial_offers WHERE hash = ?"
    ))
    .bind(offer_id.as_ref())
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(partial_offer_row)
    .transpose()
}

async fn partial_offer_for_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<PartialOfferRow>> {
    sqlx::query(&format!(
        "
        SELECT {PARTIAL_OFFER_COLUMNS} FROM partial_offers
        WHERE hash = ? OR coin_hash = ? OR id IN (
            SELECT partial_offer_id FROM partial_offer_fills WHERE coin_hash = ?
        )
        LIMIT 1
        "
    ))
    .bind(coin_id.as_ref())
    .bind(coin_id.as_ref())
    .bind(coin_id.as_ref())
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(partial_offer_row)
    .transpose()
}

async fn partial_offers(
    conn: impl SqliteExecutor<'_>,
    status: Option<OfferStatus>,
) -> Result<Vec<PartialOfferRow>> {
    let status = status.map(|status| status as u8);

    sqlx::query(&format!(
        "
        SELECT {PARTIAL_OFFER_COLUMNS} FROM partial_offers
        WHERE status = ? OR ? IS NULL
        ORDER BY inserted_timestamp DESC, id DESC
        "
    ))
    .bind(status)
    .bind(status)
    .fetch_all(conn)
    .await?
    .iter()
    .map(partial_offer_row)
    .collect()
}

async fn partial_offers_for_asset(
    conn: impl SqliteExecutor<'_>,
    asset_id: Bytes32,
    status: Option<OfferStatus>,
) -> Result<Vec<PartialOfferRow>> {
    let status = status.map(|status| status as u8);

    sqlx::query(&format!(
        "
        SELECT {PARTIAL_OFFER_COLUMNS} FROM partial_offers
        WHERE (offered_asset_hash = ? OR requested_asset_hash = ?) AND (status = ? OR ? IS NULL)
        ORDER BY inserted_timestamp DESC, id DESC
        "
    ))
    .bind(asset_id.as_ref())
    .bind(asset_id.as_ref())
    .bind(status)
    .bind(status)
    .fetch_all(conn)
    .await?
    .iter()
    .map(partial_offer_row)
    .collect()
}

async fn partial_offer_fills(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
) -> Result<Vec<PartialOfferFillRow>> {
    sqlx::query(
        "
        SELECT
            partial_offer_fills.coin_hash, requested_amount, offered_amount,
            partial_offer_fills.height, blocks.timestamp
        FROM partial_offer_fills
        INNER JOIN partial_offers ON partial_offers.id = partial_offer_fills.partial_offer_id
        LEFT JOIN blocks ON blocks.height = partial_offer_fills.height
        WHERE partial_offers.hash = ?
        ORDER BY partial_offer_fills.height ASC, partial_offer_fills.id ASC
        ",
    )
    .bind(offer_id.as_ref())
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(PartialOfferFillRow {
            coin_id: row.get::<Vec<u8>, _>("coin_hash").convert()?,
            requested_amount: row.get::<Vec<u8>, _>("requested_amount").convert()?,
            offered_amount: row.get::<Vec<u8>, _>("offered_amount").convert()?,
            height: row.get::<i64, _>("height").try_into()?,
            timestamp: row
                .get::<Option<i64>, _>("timestamp")
                .map(TryInto::try_into)
                .transpose()?,
        })
    })
    .collect()
}

async fn insert_partial_offer(conn: impl SqliteExecutor<'_>, row: &PartialOfferRow) -> Result<()> {
    let (offered_asset_hash, offered_hidden_puzzle_hash) = asset_hash(row.offered_asset);
    let (requested_asset_hash, requested_hidden_puzzle_hash) = asset_hash(row.requested_asset);
    let inserted_timestamp: i64 = row.inserted_timestamp.try_into()?;
    let expiration_timestamp: Option<i64> = row
        .info
        .and_then(|info| info.expiration)
        .map(TryInto::try_into)
        .transpose()?;

    sqlx::query(
        "
        INSERT OR IGNORE INTO partial_offers (
            hash, coin_hash, offered_asset_hash, offered_hidden_puzzle_hash,
            requested_asset_hash, requested_hidden_puzzle_hash, maker_puzzle_hash,
            initial_amount, price_numerator, price_denominator, min_requested_amount,
            expiration_timestamp, required_fee, status, encoded_offer, inserted_timestamp
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ",
    )
    .bind(row.offer_id.as_ref())
    .bind(row.coin_id.as_deref())
    .bind(offered_asset_hash.as_ref())
    .bind(offered_hidden_puzzle_hash.as_deref())
    .bind(requested_asset_hash.as_ref())
    .bind(requested_hidden_puzzle_hash.as_deref())
    .bind(row.maker_puzzle_hash.as_ref())
    .bind(row.initial_amount.to_be_bytes().to_vec())
    .bind(
        row.info
            .map(|info| info.price.price_precision.get().to_be_bytes().to_vec()),
    )
    .bind(
        row.info
            .map(|info| info.price.precision.get().to_be_bytes().to_vec()),
    )
    .bind(
        row.info
            .map(|info| info.min_requested_amount.get().to_be_bytes().to_vec()),
    )
    .bind(expiration_timestamp)
    .bind(
        row.info
            .and_then(|info| info.required_fee)
            .map(|fee| fee.to_be_bytes().to_vec()),
    )
    .bind(row.status as u8)
    .bind(row.encoded_offer.as_deref())
    .bind(inserted_timestamp)
    .execute(conn)
    .await?;

    Ok(())
}

async fn set_partial_offer_info(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
    info: &PartialOfferInfo,
    encoded_offer: Option<String>,
) -> Result<()> {
    let expiration_timestamp: Option<i64> = info.expiration.map(TryInto::try_into).transpose()?;

    sqlx::query(
        "
        UPDATE partial_offers SET
            price_numerator = ?, price_denominator = ?, min_requested_amount = ?,
            expiration_timestamp = ?, required_fee = ?,
            encoded_offer = COALESCE(?, encoded_offer)
        WHERE hash = ?
        ",
    )
    .bind(info.price.price_precision.get().to_be_bytes().to_vec())
    .bind(info.price.precision.get().to_be_bytes().to_vec())
    .bind(info.min_requested_amount.get().to_be_bytes().to_vec())
    .bind(expiration_timestamp)
    .bind(info.required_fee.map(|fee| fee.to_be_bytes().to_vec()))
    .bind(encoded_offer)
    .bind(offer_id.as_ref())
    .execute(conn)
    .await?;

    Ok(())
}

async fn update_partial_offer_status(
    conn: impl SqliteExecutor<'_>,
    offer_id: Bytes32,
    status: OfferStatus,
) -> Result<()> {
    sqlx::query("UPDATE partial_offers SET status = ? WHERE hash = ?")
        .bind(status as u8)
        .bind(offer_id.as_ref())
        .execute(conn)
        .await?;

    Ok(())
}

async fn partial_offer_coin(
    conn: impl SqliteExecutor<'_>,
    coin_id: Bytes32,
) -> Result<Option<(Coin, Option<LineageProof>)>> {
    let Some(row) = sqlx::query(
        "
        SELECT
            coins.parent_coin_hash, coins.puzzle_hash, coins.amount,
            parent_parent_coin_hash, parent_inner_puzzle_hash, parent_amount
        FROM coins
        LEFT JOIN lineage_proofs ON lineage_proofs.coin_id = coins.id
        WHERE coins.hash = ?
        ",
    )
    .bind(coin_id.as_ref())
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };

    let coin = Coin::new(
        row.get::<Vec<u8>, _>("parent_coin_hash").convert()?,
        row.get::<Vec<u8>, _>("puzzle_hash").convert()?,
        row.get::<Vec<u8>, _>("amount").convert()?,
    );

    let lineage_proof = row
        .get::<Option<Vec<u8>>, _>("parent_parent_coin_hash")
        .map(|parent_parent_coin_hash| {
            Result::Ok(LineageProof {
                parent_parent_coin_info: parent_parent_coin_hash.convert()?,
                parent_inner_puzzle_hash: row
                    .get::<Vec<u8>, _>("parent_inner_puzzle_hash")
                    .convert()?,
                parent_amount: row.get::<Vec<u8>, _>("parent_amount").convert()?,
            })
        })
        .transpose()?;

    Ok(Some((coin, lineage_proof)))
}
