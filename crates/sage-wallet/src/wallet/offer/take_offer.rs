use chia_wallet_sdk::{
    driver::{FeeAction, PartialOfferBundle, TransferNftById},
    prelude::*,
};
use itertools::Itertools;

use crate::{
    Wallet, WalletError, offered_nft_royalty_actions, prepaid_royalties, requested_nft_trade_prices,
};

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
        let change_puzzle_hash = self.change_p2_puzzle_hash().await?;

        // Make payments
        let mut actions = fee_actions;

        // Pay royalties on every offered NFT, including ones that are also requested and only
        // pass through settlement
        actions.extend(offered_nft_royalty_actions(&mut ctx, &offer)?);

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

        // Reset DIDs and reveal trade prices matching the royalties buyers already paid
        let prepaid_royalties = prepaid_royalties(&mut ctx, &offer)?;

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
                        requested_nft_trade_prices(&prepaid_royalties, &nft.asset.info),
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
