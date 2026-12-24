use std::{collections::hash_map::Entry, time::Duration};

use chia_wallet_sdk::prelude::*;
use itertools::Itertools;
use sage_assets::{DexieCat, fetch_uris_with_hash};
use sage_database::{
    Asset, AssetKind, NftUpdaterKind, OptionAssetsRow, OptionOfferInfo, ParsedNftMetadata,
};
use sage_wallet::{FETCH_COINS_TIMEOUT, MAX_PEER_ATTEMPTS, fetch_coins_from_peers};
use tokio::time::timeout;

use crate::{ConfirmationInfo, Error, ExtractedNftData, Result, Sage, extract_nft_data};

impl Sage {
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

        // What's saved could be from before a coin of it was seen, so this shows the terms of the one
        // that it's asked for.
        if let Some(asset) = wallet.db.asset(asset_id).await? {
            return Ok(Asset {
                hidden_puzzle_hash: hidden_puzzle_hash.or(asset.hidden_puzzle_hash),
                ..asset
            });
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

        wallet.db.insert_asset(asset.clone()).await?;

        let mut tx = wallet.db.tx().await?;

        if tx.existing_hidden_puzzle_hash(asset_id).await?.is_none() {
            tx.update_hidden_puzzle_hash(asset_id, asset.hidden_puzzle_hash.or(hidden_puzzle_hash))
                .await?;
        }

        tx.commit().await?;

        Ok(asset)
    }

    /// A CAT is either revocable, with one hidden puzzle hash, or it isn't. If the wallet holds the CAT
    /// as something else than what it's about to receive, the wallet wouldn't keep that, and what's
    /// shown for the CAT wouldn't be what it gets.
    pub(crate) async fn has_other_terms(
        &self,
        asset_id: Bytes32,
        hidden_puzzle_hash: Option<Bytes32>,
    ) -> Result<bool> {
        let existing = self
            .wallet()?
            .db
            .existing_hidden_puzzle_hash(asset_id)
            .await?;
        Ok(existing.is_some_and(|existing| existing != hidden_puzzle_hash))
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
