use std::{collections::hash_map::Entry, time::Duration};

use chia_wallet_sdk::prelude::*;
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use indexmap::IndexMap;
use sage_assets::{DexieCat, fetch_uris_with_hash};
use sage_database::{Asset, AssetKind, Database, NftUpdaterKind, ParsedNftMetadata};
use tokio::time::timeout;

use crate::{ConfirmationInfo, Error, ExtractedNftData, Result, Sage, extract_nft_data};

/// Each unknown CAT can take five seconds to look up on Dexie. Limit how many requests an
/// offer can make at once, and yield them in offer order even when a later one finishes first.
const OFFER_CAT_CONCURRENCY: usize = 4;

enum CatLookup {
    Cached(Asset),
    Fetched(Asset),
}

impl CatLookup {
    async fn save(self, db: &Database) -> Result<Asset> {
        let asset = match self {
            Self::Cached(asset) => return Ok(asset),
            Self::Fetched(asset) => asset,
        };

        db.insert_asset(asset.clone()).await?;

        let mut tx = db.tx().await?;

        if tx.existing_hidden_puzzle_hash(asset.hash).await?.is_none() {
            tx.update_hidden_puzzle_hash(asset.hash, asset.hidden_puzzle_hash)
                .await?;
        }

        tx.commit().await?;

        Ok(asset)
    }
}

fn offer_cats<F: Future<Output = Result<CatLookup>>>(
    db: &Database,
    info: &AssetInfo,
    cats: IndexMap<Bytes32, u128>,
    royalties: &OfferAmounts,
    lookup: impl Fn(Bytes32, Option<Bytes32>) -> F,
) -> impl Stream<Item = Result<(Asset, u128, u128)>> {
    stream::iter(cats)
        .map(move |(asset_id, amount)| {
            let hidden_puzzle_hash = info.cat(asset_id).and_then(|cat| cat.hidden_puzzle_hash);
            let royalty = royalties.cats.get(&asset_id).copied().unwrap_or(0);
            let asset = lookup(asset_id, hidden_puzzle_hash);
            async move { Ok((asset.await?, amount, royalty)) }
        })
        .buffered(OFFER_CAT_CONCURRENCY)
        // Only overlap the lookups. Write one result at a time, so an error processing a CAT
        // stops the rest of the offer from changing the wallet's cache.
        .and_then(move |(cat, amount, royalty)| async move {
            Ok((cat.save(db).await?, amount, royalty))
        })
}

impl Sage {
    pub(crate) fn cache_offer_cats(
        &self,
        db: &Database,
        offer: &Offer,
        cats: IndexMap<Bytes32, u128>,
        royalties: &OfferAmounts,
    ) -> impl Stream<Item = Result<(Asset, u128, u128)>> {
        offer_cats(db, offer.asset_info(), cats, royalties, |id, hash| {
            self.lookup_cat(db, id, hash)
        })
    }

    pub async fn cache_cat(
        &self,
        asset_id: Bytes32,
        hidden_puzzle_hash: Option<Bytes32>,
    ) -> Result<Asset> {
        let wallet = self.wallet()?;

        self.lookup_cat(&wallet.db, asset_id, hidden_puzzle_hash)
            .await?
            .save(&wallet.db)
            .await
    }

    async fn lookup_cat(
        &self,
        db: &Database,
        asset_id: Bytes32,
        hidden_puzzle_hash: Option<Bytes32>,
    ) -> Result<CatLookup> {
        if let Some(asset) = db.asset(asset_id).await? {
            return Ok(CatLookup::Cached(asset));
        }

        let testnet = self.network().genesis_challenge == TESTNET11_CONSTANTS.genesis_challenge;

        let asset = if let Ok(Ok(asset)) =
            timeout(Duration::from_secs(5), DexieCat::fetch(asset_id, testnet)).await
        {
            Asset {
                hash: asset_id,
                name: asset.name,
                ticker: asset.ticker,
                precision: 3,
                icon_url: asset.icon_url,
                description: asset.description,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash: asset.hidden_puzzle_hash.or(hidden_puzzle_hash),
                kind: AssetKind::Token,
            }
        } else {
            Asset {
                hash: asset_id,
                name: None,
                ticker: None,
                precision: 3,
                icon_url: None,
                description: None,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash,
                kind: AssetKind::Token,
            }
        };

        Ok(CatLookup::Fetched(asset))
    }

    pub async fn cache_nft(
        &self,
        allocator: &Allocator,
        launcher_id: Bytes32,
        nft_metadata: NodePtr,
        metadata_updater_puzzle_hash: Bytes32,
        confirmation_info: &mut ConfirmationInfo,
    ) -> Result<Asset> {
        let wallet = self.wallet()?;
        let kind = NftUpdaterKind::from_puzzle_hash(metadata_updater_puzzle_hash);

        if let Some(mut asset) = wallet.db.asset(launcher_id).await? {
            // A mutable NFT's saved name may be from earlier metadata, so the display name in
            // the metadata given here, which is what's actually being spent or exchanged,
            // takes precedence.
            if !kind.is_append_only()
                && let Some(display_name) = ParsedNftMetadata::parse(allocator, nft_metadata, kind)
                    .and_then(|metadata| metadata.display_name)
            {
                asset.name = Some(display_name);
            }

            return Ok(asset);
        }

        let info = if let Some(metadata) = ParsedNftMetadata::parse(allocator, nft_metadata, kind) {
            let testnet = self.network().genesis_challenge == TESTNET11_CONSTANTS.genesis_challenge;

            if let Some(hash) = metadata.data_hash
                && let Entry::Vacant(entry) = confirmation_info.nft_data.entry(hash)
                && let Some(data) = fetch_uris_with_hash(
                    metadata.data_uris.clone(),
                    hash,
                    testnet,
                    Duration::from_secs(10),
                )
                .await
            {
                entry.insert(data);
            }

            if let Some(hash) = metadata.metadata_hash
                && let Entry::Vacant(entry) = confirmation_info.nft_data.entry(hash)
                && let Some(data) = fetch_uris_with_hash(
                    metadata.metadata_uris.clone(),
                    hash,
                    testnet,
                    Duration::from_secs(10),
                )
                .await
            {
                entry.insert(data);
            }

            extract_nft_data(Some(&wallet.db), Some(metadata), confirmation_info).await?
        } else {
            ExtractedNftData::default()
        };

        let asset = Asset {
            hash: launcher_id,
            name: info.name,
            ticker: None,
            precision: 1,
            icon_url: info.icon_url,
            description: info.description,
            is_sensitive_content: info.is_sensitive_content,
            is_visible: true,
            hidden_puzzle_hash: None,
            kind: AssetKind::Nft,
        };

        wallet.db.insert_asset(asset.clone()).await?;

        Ok(asset)
    }

    pub async fn cache_option(&self, launcher_id: Bytes32) -> Result<Asset> {
        let wallet = self.wallet()?;

        let peer = self.peer_state.lock().await.acquire_peer();

        wallet
            .fetch_offer_option_info(peer.as_ref(), launcher_id)
            .await?;

        let Some(asset) = wallet.db.asset(launcher_id).await? else {
            return Err(Error::MissingOption(launcher_id));
        };

        Ok(asset)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, pin::pin};

    use futures_util::{TryStreamExt, poll};
    use sqlx::SqlitePool;
    use tokio::sync::Notify;

    use super::*;

    fn fetched(hash: Bytes32, hidden_puzzle_hash: Option<Bytes32>) -> CatLookup {
        CatLookup::Fetched(Asset {
            hash,
            hidden_puzzle_hash,
            kind: AssetKind::Token,
            precision: 3,
            name: None,
            ticker: None,
            icon_url: None,
            description: None,
            is_sensitive_content: false,
            is_visible: true,
        })
    }

    async fn database() -> Result<Database> {
        let pool = SqlitePool::connect("sqlite::memory:").await?;
        sqlx::migrate!("../../migrations").run(&pool).await?;
        Ok(Database::new(pool))
    }

    #[tokio::test]
    async fn offer_cat_lookups_overlap_with_a_limit_and_keep_offer_order() -> Result<()> {
        let db = database().await?;
        let mut info = AssetInfo::new();
        let mut amounts = IndexMap::new();
        let mut royalties = OfferAmounts::new();
        for id in 1..=6 {
            let hash = Bytes32::new([id; 32]);
            info.insert_cat(hash, CatAssetInfo::new(Some(Bytes32::new([id + 1; 32]))))?;
            amounts.insert(hash, u128::from(id) * 100);
            if id % 2 == 0 {
                royalties.cats.insert(hash, u128::from(id));
            }
        }

        // Hold the first lookup while the others finish. Even a large offer shouldn't start
        // every request at once or let a fast lookup jump ahead of a slow one.
        let started = &Cell::new(0);
        let first = &Notify::new();
        let mut cats = pin!(offer_cats(
            &db,
            &info,
            amounts,
            &royalties,
            |id, hint| async move {
                started.set(started.get() + 1);
                if id == Bytes32::new([1; 32]) {
                    first.notified().await;
                }
                Ok(fetched(id, hint))
            }
        ));
        assert!(poll!(cats.try_next()).is_pending());
        assert_eq!(started.get(), 4);
        first.notify_one();

        for id in 1..=6 {
            let (asset, amount, royalty) = cats.try_next().await?.unwrap();
            assert_eq!(asset.hash, Bytes32::new([id; 32]));
            assert_eq!(asset.hidden_puzzle_hash, Some(Bytes32::new([id + 1; 32])));
            assert_eq!(amount, u128::from(id) * 100);
            assert_eq!(royalty, if id % 2 == 0 { u128::from(id) } else { 0 });
            assert!(db.asset(asset.hash).await?.is_some());
        }
        assert!(cats.try_next().await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn offer_cat_lookup_error_stops_later_writes() -> Result<()> {
        let db = database().await?;
        let first = Bytes32::new([1; 32]);
        let later = Bytes32::new([2; 32]);
        let result = offer_cats(
            &db,
            &AssetInfo::new(),
            IndexMap::from([(first, 100), (later, 200)]),
            &OfferAmounts::new(),
            |id, hint| async move {
                if id == first {
                    tokio::task::yield_now().await;
                    return Err(Error::NotLoggedIn);
                }
                Ok(fetched(id, hint))
            },
        )
        .try_collect::<Vec<_>>()
        .await;

        assert!(matches!(result, Err(Error::NotLoggedIn)));
        assert!(db.asset(later).await?.is_none());
        Ok(())
    }
}
