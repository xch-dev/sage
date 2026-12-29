use std::{collections::hash_map::Entry, time::Duration};

use chia_wallet_sdk::prelude::*;
use futures_util::{Stream, StreamExt, TryStreamExt, future::join_all, stream};
use indexmap::IndexMap;
use itertools::Itertools;
use sage_assets::{DexieCat, fetch_uris_with_hash};
use sage_database::{
    Asset, AssetKind, Database, NftUpdaterKind, OptionAssetsRow, OptionOfferInfo, ParsedNftMetadata,
};
use sage_wallet::{FETCH_COINS_TIMEOUT, MAX_PEER_ATTEMPTS, WalletError, fetch_coins_from_peers};
use tokio::time::timeout;

use crate::{ConfirmationInfo, Error, ExtractedNftData, Result, Sage, extract_nft_data};

/// Each unknown CAT can take five seconds to look up on Dexie. Limit how many requests an
/// offer can make at once, and yield them in offer order even when a later one finishes first.
const OFFER_CAT_CONCURRENCY: usize = 4;

enum CatLookup {
    Cached(Bytes32),
    Fetched(Asset),
}

// An offer can request an arbitrary CAT ID, including the launcher ID of an existing NFT.
fn require_cat(asset: Asset) -> Result<Asset> {
    if asset.kind != AssetKind::Token {
        return Err(Error::MissingCat(asset.hash));
    }
    Ok(asset)
}

fn empty_cat(hash: Bytes32, hidden_puzzle_hash: Option<Bytes32>) -> Asset {
    Asset {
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
    }
}

impl CatLookup {
    async fn lookup(
        db: &Database,
        id: Bytes32,
        fetch: impl Future<Output = Asset>,
    ) -> Result<Self> {
        if db.asset_kind(id).await?.is_some() {
            return Ok(Self::Cached(id));
        }
        Ok(Self::Fetched(fetch.await))
    }

    async fn resolve(self, db: &Database, hint: Option<Bytes32>) -> Result<Asset> {
        // Sync may have learned the revocation address while this result waited behind a
        // slower lookup. Read a cached CAT only when its turn comes.
        let asset = match self {
            Self::Cached(id) => {
                let current = db
                    .asset(id)
                    .await?
                    .ok_or(Error::Wallet(WalletError::MissingAsset(id)))?;
                return require_cat(current);
            }
            Self::Fetched(asset) => asset,
        };

        // A CAT may also have been added during the fetch. Check and insert under the same
        // write lock so a stale result can't overwrite the new entry.
        let mut tx = db.tx().await?;
        let asset = if let Some(current) = tx.asset(asset.hash).await? {
            let mut current = require_cat(current)?;
            let missing = current.hidden_puzzle_hash.is_none();
            // When two offers supplied different addresses, only consider this offer's
            // explicit hint if the fetch agrees. A stale catalog value cannot replace it.
            if asset.hidden_puzzle_hash.is_some()
                && current.hidden_puzzle_hash != asset.hidden_puzzle_hash
                && (missing || hint == asset.hidden_puzzle_hash)
            {
                let no_coins = tx.existing_hidden_puzzle_hash(asset.hash).await?.is_none();
                // Only fill a missing address if no coin has established that the CAT is plain.
                if missing && no_coins {
                    tx.update_hidden_puzzle_hash(asset.hash, asset.hidden_puzzle_hash)
                        .await?;
                }
                // Keep the warning on a miss, but respect a revoker established by wallet coins.
                if missing || no_coins {
                    current.hidden_puzzle_hash = asset.hidden_puzzle_hash;
                }
            }
            current
        } else {
            tx.insert_asset(asset.clone()).await?;
            asset
        };
        tx.commit().await?;

        Ok(asset)
    }
}

fn offer_cats<F: Future<Output = Result<CatLookup>>>(
    db: &Database,
    info: &AssetInfo,
    cats: IndexMap<Bytes32, u128>,
    lookup: impl Fn(Bytes32, Option<Bytes32>) -> F,
) -> impl Stream<Item = Result<(Asset, u128)>> {
    stream::iter(cats)
        .map(move |(asset_id, amount)| {
            let hidden_puzzle_hash = info.cat(asset_id).and_then(|cat| cat.hidden_puzzle_hash);
            let asset = lookup(asset_id, hidden_puzzle_hash);
            async move { Ok((asset.await?, amount, hidden_puzzle_hash)) }
        })
        // Finish the whole group before resolving any result. A suspended cache read can
        // otherwise hold the last database connection while resolution waits to acquire it.
        .chunks(OFFER_CAT_CONCURRENCY)
        .then(join_all)
        .flat_map(stream::iter)
        // Only overlap the lookups. Write one result at a time, so an error processing a CAT
        // stops the rest of the offer from changing the wallet's cache.
        .and_then(
            move |(cat, amount, hint)| async move { Ok((cat.resolve(db, hint).await?, amount)) },
        )
}

impl Sage {
    pub(crate) fn cache_offer_cats(
        &self,
        db: &Database,
        info: &AssetInfo,
        cats: IndexMap<Bytes32, u128>,
    ) -> impl Stream<Item = Result<(Asset, u128)>> {
        offer_cats(db, info, cats, move |id, hash| {
            CatLookup::lookup(db, id, self.fetch_cat(id, hash))
        })
    }

    /// Whether the wallet already holds a CAT with other revocation terms. A CAT is either
    /// revocable, with one hidden puzzle hash, or it isn't. If they conflict, the wallet couldn't
    /// pay with it, or wouldn't keep what it received. The exception is receiving a CAT that isn't
    /// revocable, which replaces the ones that are.
    pub(crate) async fn has_other_revocation_terms(
        &self,
        asset_id: Bytes32,
        hidden_puzzle_hash: Option<Bytes32>,
        is_received: bool,
    ) -> Result<bool> {
        let existing = self
            .wallet()?
            .db
            .existing_hidden_puzzle_hash(asset_id)
            .await?;

        Ok(existing.is_some_and(|existing| {
            existing != hidden_puzzle_hash && !(is_received && hidden_puzzle_hash.is_none())
        }))
    }

    pub async fn cache_cat(
        &self,
        asset_id: Bytes32,
        hidden_puzzle_hash: Option<Bytes32>,
    ) -> Result<Asset> {
        let wallet = self.wallet()?;

        if let Some(asset) = wallet.db.asset(asset_id).await? {
            return require_cat(asset);
        }

        CatLookup::Fetched(self.fetch_cat(asset_id, hidden_puzzle_hash).await)
            .resolve(&wallet.db, hidden_puzzle_hash)
            .await
    }

    async fn fetch_cat(&self, asset_id: Bytes32, hidden_puzzle_hash: Option<Bytes32>) -> Asset {
        let testnet = self.network().genesis_challenge == TESTNET11_CONSTANTS.genesis_challenge;

        if let Ok(Ok(asset)) =
            timeout(Duration::from_secs(5), DexieCat::fetch(asset_id, testnet)).await
        {
            Asset {
                name: asset.name,
                ticker: asset.ticker,
                icon_url: asset.icon_url,
                description: asset.description,
                ..empty_cat(asset_id, asset.hidden_puzzle_hash.or(hidden_puzzle_hash))
            }
        } else {
            empty_cat(asset_id, hidden_puzzle_hash)
        }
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

    /// Looks up an option that's part of an offer, given what its contract says about it. What
    /// the option was made to hold is only known once that has been checked on-chain, and it never
    /// changes. Whether it still holds that is up to [`Self::check_options_are_held`].
    pub(crate) async fn offer_option(
        &self,
        launcher_id: Bytes32,
        info: OptionOfferInfo,
    ) -> Result<(Asset, OptionAssetsRow)> {
        let wallet = self.wallet()?;

        if wallet.db.offer_option_info(launcher_id).await? != Some(info) {
            let peer = self.peer_state.lock().await.acquire_peer();

            wallet
                .fetch_offer_option_info(peer.as_ref(), launcher_id)
                .await?;

            if wallet.db.offer_option_info(launcher_id).await? != Some(info) {
                return Err(Error::UnverifiedOption(launcher_id));
            }
        }

        let asset = wallet.db.asset(launcher_id).await?;
        let option_assets = wallet.db.option_assets(launcher_id).await?;

        // The strike has to be a CAT, but it might turn out that there's no such CAT.
        asset
            .zip(option_assets)
            .filter(|(_, row)| row.strike_asset.kind == AssetKind::Token)
            .ok_or(Error::UnverifiedOption(launcher_id))
    }

    /// Checks the options that the wallet would pay for: what they hold, that they still hold it,
    /// and that the wallet could pay what it takes to exercise them.
    pub(crate) async fn check_received_options(
        &self,
        options: Vec<(Bytes32, OptionOfferInfo)>,
    ) -> Result<()> {
        for &(launcher_id, info) in &options {
            let (_, assets) = self.offer_option(launcher_id, info).await?;
            let strike = assets.strike_asset;

            if self
                .has_other_revocation_terms(strike.hash, strike.hidden_puzzle_hash, false)
                .await?
            {
                return Err(Error::OptionRevocationTerms(launcher_id));
            }
        }

        self.check_options_are_held(&options).await
    }

    /// Checks that what the options hold hasn't been taken out of them. The creator of an option
    /// can do that once it has expired, and the issuer of a revocable CAT can at any time.
    pub(crate) async fn check_options_are_held(
        &self,
        options: &[(Bytes32, OptionOfferInfo)],
    ) -> Result<()> {
        if options.is_empty() {
            return Ok(());
        }

        // Don't hold the peer lock across network requests, which would stall syncing.
        let peers = self
            .peer_state
            .lock()
            .await
            .peers_by_peak()
            .take(MAX_PEER_ATTEMPTS)
            .cloned()
            .collect_vec();

        let coin_states = fetch_coins_from_peers(
            &peers,
            options
                .iter()
                .map(|(_, info)| info.underlying_coin_hash)
                .collect(),
            self.wallet()?.genesis_challenge,
            FETCH_COINS_TIMEOUT,
        )
        .await?;

        for &(launcher_id, info) in options {
            // The peer might not have caught up yet if it doesn't have the coin.
            let coin_state = coin_states
                .iter()
                .find(|coin_state| coin_state.coin.coin_id() == info.underlying_coin_hash)
                .ok_or(Error::UnverifiedOption(launcher_id))?;

            if coin_state.spent_height.is_some() {
                return Err(Error::EmptyOption(launcher_id));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, pin::pin};

    use futures_util::{TryStreamExt, poll};
    use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};
    use tempfile::TempDir;
    use tokio::sync::Notify;

    use super::*;

    async fn database() -> Result<Database> {
        let pool = SqlitePool::connect("sqlite::memory:").await?;
        sqlx::migrate!("../../migrations").run(&pool).await?;
        Ok(Database::new(pool))
    }

    async fn add_wallet_coin(db: &Database, id: Bytes32) -> Result<()> {
        let coin = Coin::new(id, Bytes32::default(), 100);
        db.insert_block(1, id, None, true).await?;
        let mut tx = db.tx().await?;
        tx.insert_coin(CoinState::new(coin, None, Some(1))).await?;
        tx.update_coin(coin.coin_id(), id, Bytes32::default())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    #[tokio::test]
    async fn offer_cat_lookups_overlap_with_a_limit_and_keep_offer_order() -> Result<()> {
        let db = database().await?;
        let mut info = AssetInfo::new();
        let mut amounts = IndexMap::new();
        let order = [4, 2, 6, 3, 1, 5];
        for id in order {
            let hash = Bytes32::new([id; 32]);
            info.insert_cat(hash, CatAssetInfo::new(Some(Bytes32::new([id + 1; 32]))))?;
            amounts.insert(hash, u128::from(id) * 100);
        }

        // Hold the first lookup while the others finish. Even a large offer shouldn't start
        // every request at once or let a fast lookup jump ahead of a slow one.
        let started = &Cell::new(0);
        let first = &Notify::new();
        let mut cats = pin!(offer_cats(&db, &info, amounts, |id, hint| async move {
            started.set(started.get() + 1);
            if id == Bytes32::new([order[0]; 32]) {
                first.notified().await;
            }
            Ok(CatLookup::Fetched(empty_cat(id, hint)))
        }));
        assert!(poll!(cats.try_next()).is_pending());
        assert_eq!(started.get(), 4);
        first.notify_one();

        for id in order {
            let (asset, amount) = cats.try_next().await?.unwrap();
            assert_eq!(asset.hash, Bytes32::new([id; 32]));
            assert_eq!(asset.hidden_puzzle_hash, Some(Bytes32::new([id + 1; 32])));
            assert_eq!(amount, u128::from(id) * 100);
            let saved = db.asset(asset.hash).await?.unwrap();
            assert_eq!(saved.hidden_puzzle_hash, asset.hidden_puzzle_hash);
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
            |id, hint| async move {
                if id == first {
                    tokio::task::yield_now().await;
                    return Err(Error::NotLoggedIn);
                }
                Ok(CatLookup::Fetched(empty_cat(id, hint)))
            },
        )
        .try_collect::<Vec<_>>()
        .await;

        assert!(matches!(result, Err(Error::NotLoggedIn)));
        assert!(db.asset(later).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn cached_offer_cats_share_one_database_connection() -> Result<()> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_millis(500))
            .connect("sqlite::memory:")
            .await?;
        sqlx::migrate!("../../migrations").run(&pool).await?;
        let db = Database::new(pool);
        let mut amounts = IndexMap::new();
        for id in 1..=6 {
            let hash = Bytes32::new([id; 32]);
            db.insert_asset(empty_cat(hash, None)).await?;
            amounts.insert(hash, u128::from(id));
        }

        let dir = TempDir::new()?;
        let sage = Sage::new(dir.path(), true);
        let items = sage
            .cache_offer_cats(&db, &AssetInfo::new(), amounts)
            .try_collect::<Vec<_>>()
            .await?;
        assert_eq!(items.len(), 6);
        Ok(())
    }

    #[tokio::test]
    async fn cached_offer_cat_keeps_its_revocation_address_over_a_conflicting_hint() -> Result<()> {
        let db = database().await?;
        let id = Bytes32::new([1; 32]);
        let saved = Some(Bytes32::new([2; 32]));
        db.insert_asset(empty_cat(id, saved)).await?;

        let mut info = AssetInfo::new();
        info.insert_cat(id, CatAssetInfo::new(Some(Bytes32::new([3; 32]))))?;
        let items = offer_cats(&db, &info, IndexMap::from([(id, 100)]), |id, _| {
            CatLookup::lookup(&db, id, async { panic!("cached CAT reached Dexie") })
        })
        .try_collect::<Vec<_>>()
        .await?;
        assert_eq!(items[0].0.hidden_puzzle_hash, saved);
        assert_eq!(db.asset(id).await?.unwrap().hidden_puzzle_hash, saved);
        Ok(())
    }

    #[tokio::test]
    async fn offer_cat_rejects_an_nft_inserted_while_fetching() -> Result<()> {
        let db = database().await?;
        let id = Bytes32::new([1; 32]);
        let hint = Some(Bytes32::new([2; 32]));
        let pending = CatLookup::lookup(&db, id, async { empty_cat(id, hint) }).await?;

        // An offer can request a CAT with the same ID as an NFT that sync is discovering.
        let mut nft = empty_cat(id, None);
        nft.kind = AssetKind::Nft;
        nft.name = Some("Existing NFT".to_string());
        db.insert_asset(nft.clone()).await?;

        let cached =
            CatLookup::lookup(&db, id, async { panic!("cached asset reached Dexie") }).await?;
        for lookup in [pending, cached] {
            let result = lookup.resolve(&db, hint).await;
            assert!(
                matches!(result, Err(Error::MissingCat(hash)) if hash == id),
                "unexpected CAT lookup result: {result:?}"
            );
        }
        let saved = db.asset(id).await?.unwrap();
        assert_eq!(saved.kind, nft.kind);
        assert_eq!(saved.name, nft.name);
        assert!(saved.hidden_puzzle_hash.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_offer_misses_keep_their_own_revocation_addresses() -> Result<()> {
        conflicting_offer_misses(false, None).await
    }

    #[tokio::test]
    async fn concurrent_offer_misses_preserve_an_address_established_by_coins() -> Result<()> {
        conflicting_offer_misses(true, None).await
    }

    #[tokio::test]
    async fn concurrent_offer_misses_discard_an_unrelated_dexie_address() -> Result<()> {
        conflicting_offer_misses(false, Some(Bytes32::new([4; 32]))).await
    }

    async fn conflicting_offer_misses(has_coin: bool, catalog: Option<Bytes32>) -> Result<()> {
        let db = &database().await?;
        let id = Bytes32::new([1; 32]);
        let first = Some(Bytes32::new([2; 32]));
        let second = Some(Bytes32::new([3; 32]));
        let mut info = AssetInfo::new();
        info.insert_cat(id, CatAssetInfo::new(second))?;

        let items = offer_cats(
            db,
            &info,
            IndexMap::from([(id, 100)]),
            |id, hint| async move {
                // Both offers miss before the first lookup commits.
                let earlier = CatLookup::lookup(db, id, async { empty_cat(id, first) }).await?;
                let pending =
                    CatLookup::lookup(db, id, async { empty_cat(id, catalog.or(hint)) }).await?;
                assert_eq!(earlier.resolve(db, first).await?.hidden_puzzle_hash, first);
                if has_coin {
                    add_wallet_coin(db, id).await?;
                }
                Ok(pending)
            },
        )
        .try_collect::<Vec<_>>()
        .await?;
        assert_eq!(
            items[0].0.hidden_puzzle_hash,
            if has_coin || catalog.is_some() {
                first
            } else {
                second
            }
        );
        assert_eq!(db.asset(id).await?.unwrap().hidden_puzzle_hash, first);
        Ok(())
    }

    #[tokio::test]
    async fn fetched_revocation_survives_a_concurrent_plain_catalog_entry() -> Result<()> {
        fetched_revocation_with_plain_entry(false).await
    }

    #[tokio::test]
    async fn fetched_revocation_does_not_reclassify_a_plain_wallet_coin() -> Result<()> {
        fetched_revocation_with_plain_entry(true).await
    }

    async fn fetched_revocation_with_plain_entry(has_coin: bool) -> Result<()> {
        let db = database().await?;
        let id = Bytes32::new([1; 32]);
        let revocation = Some(Bytes32::new([2; 32]));
        let pending = CatLookup::lookup(&db, id, async { empty_cat(id, revocation) }).await?;

        // The offer missed the cache, but a catalog refresh or coin sync filled it first.
        let mut current = empty_cat(id, None);
        current.name = Some("Current".to_string());
        db.insert_asset(current.clone()).await?;
        if has_coin {
            add_wallet_coin(&db, id).await?;
            assert_eq!(db.existing_hidden_puzzle_hash(id).await?, Some(None));
        }

        let shown = pending.resolve(&db, revocation).await?;
        assert_eq!(shown.name, current.name);
        assert_eq!(shown.hidden_puzzle_hash, revocation);
        let saved = db.asset(id).await?.unwrap();
        assert_eq!(saved.name, current.name);
        assert_eq!(
            saved.hidden_puzzle_hash,
            if has_coin { None } else { revocation }
        );
        let cached = CatLookup::lookup(&db, id, async { panic!("cached CAT reached Dexie") })
            .await?
            .resolve(&db, revocation)
            .await?;
        assert_eq!(cached.hidden_puzzle_hash, saved.hidden_puzzle_hash);
        Ok(())
    }

    #[tokio::test]
    async fn buffered_offer_cat_preserves_a_new_cache_entry() -> Result<()> {
        buffered_offer_cat(false).await
    }

    #[tokio::test]
    async fn buffered_offer_cat_reads_a_changed_cache_entry() -> Result<()> {
        buffered_offer_cat(true).await
    }

    async fn buffered_offer_cat(already_cached: bool) -> Result<()> {
        let db = database().await?;
        let first = Bytes32::new([1; 32]);
        let later = Bytes32::new([2; 32]);
        let revocation = Some(Bytes32::new([3; 32]));
        let mut stale = empty_cat(later, None);
        stale.name = Some("Stale".to_string());
        stale.ticker = Some("OLD".to_string());
        let pending = &Cell::new(Some(if already_cached {
            db.insert_asset(stale).await?;
            CatLookup::Cached(later)
        } else {
            stale.hidden_puzzle_hash = Some(Bytes32::new([4; 32]));
            CatLookup::Fetched(stale)
        }));
        let release = &Notify::new();
        let info = AssetInfo::new();
        let mut cats = pin!(offer_cats(
            &db,
            &info,
            IndexMap::from([(first, 100), (later, 200)]),
            |id, hint| async move {
                if id == first {
                    release.notified().await;
                    return Ok(CatLookup::Fetched(empty_cat(id, hint)));
                }
                Ok(pending.take().unwrap())
            }
        ));
        assert!(poll!(cats.try_next()).is_pending());
        assert!(pending.take().is_none());

        // While the first CAT is still looking up, sync learns that the second is revocable.
        let mut current = empty_cat(later, revocation);
        current.name = Some("Current".to_string());
        current.ticker = Some("NEW".to_string());
        let mut tx = db.tx().await?;
        tx.insert_asset(current.clone()).await?;
        if already_cached {
            tx.update_hidden_puzzle_hash(later, revocation).await?;
        }
        tx.commit().await?;
        release.notify_one();

        let items = cats.try_collect::<Vec<_>>().await?;
        let saved = db.asset(later).await?.unwrap();
        for item in [&saved, &items[1].0] {
            assert_eq!(item.hidden_puzzle_hash, revocation);
            assert_eq!(item.name, current.name);
            assert_eq!(item.ticker, current.ticker);
        }
        Ok(())
    }
}
