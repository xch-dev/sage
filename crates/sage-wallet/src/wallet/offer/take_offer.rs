use chia_wallet_sdk::{
    driver::{
        FeeAction, PartialOfferBundle, TransferNftById, calculate_royalty_payments,
        calculate_trade_price_amounts, calculate_trade_prices, payable_trade_prices,
    },
    prelude::*,
};
use indexmap::IndexMap;
use itertools::Itertools;
use sage_database::NftOfferInfo;

use crate::{PendingVaultSpend, Wallet, WalletError};

#[derive(Debug)]
pub struct TakenOffer {
    pub offer: Offer,
    pub spend_bundle: SpendBundle,
}

impl Wallet {
    pub async fn take_offer(
        &self,
        spend_bundle: SpendBundle,
        fee: u64,
    ) -> Result<TakenOffer, WalletError> {
        let mut ctx = SpendContext::new();
        let offer = Offer::from_spend_bundle(&mut ctx, &spend_bundle)?;

        self.take_parsed_offer(ctx, offer, vec![Action::fee(fee)])
            .await
    }

    /// Fills a partial offer by paying `requested_amount` of the requested asset to its maker.
    /// The fee that the offer requires of each fill is paid on top of `fee`.
    pub async fn take_partial_offer(
        &self,
        bundle: &PartialOfferBundle,
        requested_amount: u64,
        fee: u64,
    ) -> Result<TakenOffer, WalletError> {
        let mut ctx = SpendContext::new();
        let fill = bundle.fill(&mut ctx, requested_amount)?;

        let mut fee_actions = vec![Action::fee(fee)];

        // The offer coin already reserves the fee it requires, so it's only left unclaimed.
        if fill.required_fee > 0 {
            fee_actions.push(Action::Fee(FeeAction {
                amount: fill.required_fee,
                reserved: false,
            }));
        }

        self.take_parsed_offer(ctx, fill.offer, fee_actions).await
    }

    async fn take_parsed_offer(
        &self,
        mut ctx: SpendContext,
        offer: Offer,
        fee_actions: Vec<Action>,
    ) -> Result<TakenOffer, WalletError> {
        // The vault can only be spent once in a transaction.
        if self.kind.launcher_id().is_some_and(|launcher_id| {
            PendingVaultSpend::find(launcher_id, &offer.spend_bundle().coin_spends).is_some()
        }) {
            return Err(WalletError::OwnVaultOffer);
        }

        let arbitrage = offer.arbitrage();

        let mut requested_nfts = IndexMap::new();

        for launcher_id in arbitrage.requested.nfts {
            let Some(nft) = offer.asset_info().nft(launcher_id) else {
                return Err(WalletError::MissingNft(launcher_id));
            };

            let metadata = ctx.serialize(&nft.metadata)?;

            requested_nfts.insert(
                launcher_id,
                NftOfferInfo {
                    metadata,
                    metadata_updater_puzzle_hash: nft.metadata_updater_puzzle_hash,
                    royalty_puzzle_hash: nft.royalty_puzzle_hash,
                    royalty_basis_points: nft.royalty_basis_points,
                },
            );
        }

        let change_puzzle_hash = self.change_p2_puzzle_hash().await?;

        let offer_amounts = OfferAmounts {
            xch: arbitrage.offered.xch,
            cats: arbitrage.offered.cats.clone(),
        };

        let requested_amounts = OfferAmounts {
            xch: arbitrage.requested.xch,
            cats: arbitrage.requested.cats.clone(),
        };

        let offer_royalties = requested_nfts
            .iter()
            .map(|(&launcher_id, nft)| {
                RoyaltyInfo::new(
                    launcher_id,
                    nft.royalty_puzzle_hash,
                    nft.royalty_basis_points,
                )
            })
            .filter(|info| info.basis_points > 0)
            .collect_vec();

        let offer_trade_price_amounts =
            calculate_trade_price_amounts(&offer_amounts, offer_royalties.len());

        // Make payments
        let mut actions = fee_actions;

        // Pay royalties
        let royalty_payments =
            calculate_royalty_payments(&mut ctx, &offer_trade_price_amounts, &offer_royalties)?;
        actions.extend(royalty_payments.actions());

        // Pay requested payments
        let mut spends = Spends::new(change_puzzle_hash);
        spends.add(offer.offered_coins().clone());
        actions.extend(offer.requested_payments().actions());

        // Add requested payments
        let offer_input_coin_ids = offer
            .spend_bundle()
            .coin_spends
            .iter()
            .map(|coin_spend| coin_spend.coin.coin_id())
            .collect_vec();
        self.select_spends_excluding(&mut ctx, &mut spends, &actions, &offer_input_coin_ids)
            .await?;

        // Reset DIDs and reveal trade prices
        let mut royalty_nft_count = 0;

        for nft in spends.nfts.values().rev() {
            let nft = nft.last()?;

            if !nft.kind.is_conditions() {
                continue;
            }

            if nft.asset.info.royalty_basis_points > 0 {
                royalty_nft_count += 1;
            }
        }

        let trade_prices = calculate_trade_prices(
            &calculate_trade_price_amounts(&requested_amounts, royalty_nft_count),
            offer.asset_info(),
        )?;

        for nft in spends.nfts.values().rev() {
            let nft = nft.last()?;

            if !nft.kind.is_conditions() {
                continue;
            }

            actions.insert(
                0,
                Action::update_nft(
                    Id::Existing(nft.asset.info.launcher_id),
                    vec![],
                    Some(TransferNftById::new(
                        None,
                        payable_trade_prices(&trade_prices, nft.asset.info.royalty_basis_points),
                    )),
                ),
            );
        }

        // Finish the spend
        let deltas = spends.apply(&mut ctx, &actions)?;

        self.complete_spends(&mut ctx, &deltas, spends).await?;

        Ok(TakenOffer {
            offer,
            spend_bundle: SpendBundle::new(ctx.take(), Signature::default()),
        })
    }
}
