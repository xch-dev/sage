use std::collections::HashMap;

use chia_wallet_sdk::prelude::*;
use itertools::Itertools;
use sage_api::OptionAssets;
use sage_api::{Amount, NftRoyalty, OfferAsset, OfferSummary};
use sage_database::{NftUpdaterKindExt, OfferStatus, OptionOfferInfo};
use sage_wallet::{
    FETCH_COINS_TIMEOUT, MAX_PEER_ATTEMPTS, OfferSettlement, WalletError, check_usual_conditions,
    fetch_coins_from_peers,
};

use crate::{
    ConfirmationInfo, Deadline, Error, Result, Sage, encode_nft_updater_kind, offer_expiration,
    unix_time,
};

/// Returns `amounts` along with the CATs that only `royalties` are paid in, with an amount of
/// zero. An NFT's trade prices can be in a CAT that the offer doesn't otherwise pay, and that
/// royalty has to be listed like any other.
pub fn amounts_with_royalty_cats(
    mut amounts: OfferAmounts,
    royalties: &OfferAmounts,
) -> OfferAmounts {
    for &asset_id in royalties.cats.keys() {
        amounts.cats.entry(asset_id).or_insert(0);
    }

    amounts
}

pub fn offered_option_info(option: &OptionContract) -> OptionOfferInfo {
    OptionOfferInfo {
        underlying_coin_hash: option.info.underlying_coin_id,
        underlying_delegated_puzzle_hash: option.info.underlying_delegated_puzzle_hash,
    }
}

pub fn requested_option_info(offer: &Offer, launcher_id: Bytes32) -> Result<OptionOfferInfo> {
    let option = offer
        .asset_info()
        .option(launcher_id)
        .ok_or(DriverError::MissingAssetInfo)?;

    Ok(OptionOfferInfo {
        underlying_coin_hash: option.underlying_coin_id,
        underlying_delegated_puzzle_hash: option.underlying_delegated_puzzle_hash,
    })
}

/// Makes sure that an offer that asks for an NFT or option is paid with the NFT or option itself, once.
pub fn check_requested_singletons(offer: &Offer) -> Result<()> {
    let requested = offer.requested_payments();

    for (&launcher_id, notarized_payments) in requested.nfts.iter().chain(&requested.options) {
        let payment = notarized_payments
            .iter()
            .flat_map(|notarized_payment| &notarized_payment.payments)
            .exactly_one();

        if !payment.is_ok_and(|payment| payment.amount % 2 == 1) {
            return Err(Error::OfferSingletonPayments(launcher_id));
        }
    }

    Ok(())
}

impl Sage {
    pub(crate) async fn summarize_offer(
        &self,
        spend_bundle: SpendBundle,
    ) -> Result<(OfferSummary, OfferStatus)> {
        let wallet = self.wallet()?;

        let mut ctx = SpendContext::new();

        let offer = Offer::from_spend_bundle(&mut ctx, &spend_bundle)?;
        check_usual_conditions(&spend_bundle.coin_spends)?;
        check_requested_singletons(&offer)?;
        sage_wallet::check_aggregate_payment(&offer)?;

        // Get expiration information
        let status = offer_expiration(&mut ctx, &offer)?;

        let offered_royalties = offer.offered_royalty_amounts()?;
        let requested_royalties = offer.requested_royalty_amounts()?;
        let offered_amounts =
            amounts_with_royalty_cats(offer.offered_coins().amounts(), &offered_royalties);
        let requested_amounts =
            amounts_with_royalty_cats(offer.requested_payments().amounts(), &requested_royalties);

        let mut maker = Vec::new();

        if offered_amounts.xch > 0 || offered_royalties.xch > 0 {
            let Some(asset) = wallet.db.asset(Bytes32::default()).await? else {
                return Err(Error::Wallet(WalletError::MissingAsset(Bytes32::default())));
            };

            maker.push(OfferAsset {
                amount: Amount::u128(offered_amounts.xch),
                royalty: Amount::u128(offered_royalties.xch),
                asset: self.encode_asset(asset)?,
                nft_royalty: None,
                option_assets: None,
                nft_metadata_updater_kind: None,
            });
        }

        for (asset_id, amount) in offered_amounts.cats {
            let hidden_puzzle_hash = offer
                .asset_info()
                .cat(asset_id)
                .and_then(|cat| cat.hidden_puzzle_hash);

            // What the wallet has saved for the CAT can differ from the offer, which is what decides
            // whether the CAT that's traded is revocable.
            let mut asset = self.cache_cat(asset_id, hidden_puzzle_hash).await?;
            asset.hidden_puzzle_hash = hidden_puzzle_hash;

            maker.push(OfferAsset {
                amount: Amount::u128(amount),
                royalty: Amount::u128(offered_royalties.cats.get(&asset_id).copied().unwrap_or(0)),
                asset: self.encode_asset(asset)?,
                nft_royalty: None,
                option_assets: None,
                nft_metadata_updater_kind: None,
            });
        }

        for (&launcher_id, nft) in &offer.offered_coins().nfts {
            let asset = self
                .cache_nft(
                    &ctx,
                    launcher_id,
                    nft.info.metadata.ptr(),
                    nft.info.metadata_updater_puzzle_hash,
                    &mut ConfirmationInfo::default(),
                )
                .await?;

            let kind = nft.info.metadata_updater_kind();

            maker.push(OfferAsset {
                amount: Amount::u64(nft.coin.amount),
                royalty: Amount::u64(0),
                asset: self.encode_asset(asset)?,
                nft_royalty: Some(NftRoyalty {
                    royalty_address: Address::new(
                        nft.info.royalty_puzzle_hash,
                        self.network().prefix(),
                    )
                    .encode()?,
                    royalty_basis_points: nft.info.royalty_basis_points,
                }),
                option_assets: None,
                nft_metadata_updater_kind: Some(encode_nft_updater_kind(kind)),
            });
        }

        for (&launcher_id, option) in &offer.offered_coins().options {
            let (asset, row) = self
                .offer_option(launcher_id, offered_option_info(option))
                .await?;

            maker.push(OfferAsset {
                amount: Amount::u64(option.coin.amount),
                royalty: Amount::u64(0),
                asset: self.encode_asset(asset)?,
                nft_royalty: None,
                option_assets: Some(OptionAssets {
                    underlying_asset: self.encode_asset(row.underlying_asset)?,
                    underlying_amount: Amount::u64(row.underlying_amount),
                    strike_asset: self.encode_asset(row.strike_asset)?,
                    strike_amount: Amount::u64(row.strike_amount),
                    expiration_seconds: row.expiration_seconds,
                }),
                nft_metadata_updater_kind: None,
            });
        }

        let mut taker = Vec::new();

        if requested_amounts.xch > 0 || requested_royalties.xch > 0 {
            let Some(asset) = wallet.db.asset(Bytes32::default()).await? else {
                return Err(Error::Wallet(WalletError::MissingAsset(Bytes32::default())));
            };

            taker.push(OfferAsset {
                amount: Amount::u128(requested_amounts.xch),
                royalty: Amount::u128(requested_royalties.xch),
                asset: self.encode_asset(asset)?,
                nft_royalty: None,
                option_assets: None,
                nft_metadata_updater_kind: None,
            });
        }

        for (asset_id, amount) in requested_amounts.cats {
            let hidden_puzzle_hash = offer
                .asset_info()
                .cat(asset_id)
                .and_then(|cat| cat.hidden_puzzle_hash);

            let mut asset = self.cache_cat(asset_id, hidden_puzzle_hash).await?;
            asset.hidden_puzzle_hash = hidden_puzzle_hash;

            taker.push(OfferAsset {
                amount: Amount::u128(amount),
                royalty: Amount::u128(*requested_royalties.cats.get(&asset_id).unwrap_or(&0)),
                asset: self.encode_asset(asset)?,
                nft_royalty: None,
                option_assets: None,
                nft_metadata_updater_kind: None,
            });
        }

        for (&launcher_id, payments) in &offer.requested_payments().nfts {
            let amount = payments
                .iter()
                .map(|p| {
                    p.payments
                        .iter()
                        .map(|p| u128::from(p.amount))
                        .sum::<u128>()
                })
                .sum::<u128>();

            let nft = offer
                .asset_info()
                .nft(launcher_id)
                .ok_or(DriverError::MissingAssetInfo)?;

            let asset = self
                .cache_nft(
                    &ctx,
                    launcher_id,
                    nft.metadata.ptr(),
                    nft.metadata_updater_puzzle_hash,
                    &mut ConfirmationInfo::default(),
                )
                .await?;

            let kind = nft.metadata_updater_kind();

            taker.push(OfferAsset {
                amount: Amount::u128(amount),
                royalty: Amount::u64(0),
                asset: self.encode_asset(asset)?,
                nft_royalty: Some(NftRoyalty {
                    royalty_address: Address::new(nft.royalty_puzzle_hash, self.network().prefix())
                        .encode()?,
                    royalty_basis_points: nft.royalty_basis_points,
                }),
                option_assets: None,
                nft_metadata_updater_kind: Some(encode_nft_updater_kind(kind)),
            });
        }

        for (&launcher_id, payments) in &offer.requested_payments().options {
            let amount = payments
                .iter()
                .map(|p| {
                    p.payments
                        .iter()
                        .map(|p| u128::from(p.amount))
                        .sum::<u128>()
                })
                .sum::<u128>();

            let (asset, row) = self
                .offer_option(launcher_id, requested_option_info(&offer, launcher_id)?)
                .await?;

            taker.push(OfferAsset {
                amount: Amount::u128(amount),
                royalty: Amount::u64(0),
                asset: self.encode_asset(asset)?,
                nft_royalty: None,
                option_assets: Some(OptionAssets {
                    underlying_asset: self.encode_asset(row.underlying_asset)?,
                    underlying_amount: Amount::u64(row.underlying_amount),
                    strike_asset: self.encode_asset(row.strike_asset)?,
                    strike_amount: Amount::u64(row.strike_amount),
                    expiration_seconds: row.expiration_seconds,
                }),
                nft_metadata_updater_kind: None,
            });
        }

        let offered_options = offer
            .offered_coins()
            .options
            .iter()
            .map(|(&launcher_id, option)| (launcher_id, offered_option_info(option)))
            .collect_vec();

        let summary = OfferSummary {
            fee: Amount::u64(offer.offered_coins().fee),
            maker,
            taker,
            expiration_height: status.expiration_height,
            expiration_timestamp: status.expiration_timestamp,
            partial: None,
        };

        let mut offer_status = OfferStatus::Active;

        // Don't hold the peer lock across network requests, which would stall syncing.
        let (peak, peers) = {
            let peer_state = self.peer_state.lock().await;
            let peers = peer_state
                .peers_by_peak()
                .take(MAX_PEER_ATTEMPTS)
                .cloned()
                .collect_vec();
            (peer_state.peak(), peers)
        };

        // This is the same check that's made before the offer is taken.
        if Deadline::from(&status).has_passed(unix_time(), peak.map(|(height, _)| height)) {
            offer_status = OfferStatus::Expired;
        }

        let settlement = OfferSettlement::new(&offer);

        let coin_ids = status
            .cancellable_coins
            .keys()
            .copied()
            .chain(settlement.coin_ids())
            .collect_vec();

        if !coin_ids.is_empty() && !peers.is_empty() {
            let coin_states = fetch_coins_from_peers(
                &peers,
                coin_ids,
                wallet.genesis_challenge,
                FETCH_COINS_TIMEOUT,
            )
            .await?
            .into_iter()
            .map(|coin_state| (coin_state.coin.coin_id(), coin_state))
            .collect::<HashMap<_, _>>();

            for (coin_id, coin_state) in &coin_states {
                if status.cancellable_coins.get(coin_id) == Some(&false)
                    && coin_state.spent_height.is_some()
                {
                    offer_status = OfferStatus::Cancelled;
                }
            }

            // Settlement coins can also be created by another offer which spends the same coins,
            // so this checks that they were created by taking this one.
            if settlement.is_settled_on_peers(&peers, &coin_states).await? {
                offer_status = OfferStatus::Completed;
            }
        }

        // The options in an offer that was already taken may have been exercised since.
        if offer_status == OfferStatus::Active && !peers.is_empty() {
            self.check_options_are_held(&offered_options).await?;
        }

        Ok((summary, offer_status))
    }
}
