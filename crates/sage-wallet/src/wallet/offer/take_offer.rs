use chia_wallet_sdk::{
    chia::puzzle_types::offer::{NotarizedPayment, Payment},
    driver::{ArbitrageSide, Deltas, FeeAction, PartialOfferBundle, TransferNftById, coin_amount},
    prelude::*,
};
use itertools::Itertools;

use crate::{PendingVaultSpend, Wallet, WalletError, check_usual_conditions, parse_offer};

#[derive(Debug)]
pub struct TakenOffer {
    pub offer: Offer,
    pub spend_bundle: SpendBundle,
}

/// A revocable CAT settlement announcement does not establish that the
/// normal payment was made. Check the parsed terms before quoting or taking
/// an NFT trade with a pass-through, a maker royalty or overlapping tokens.
pub fn check_aggregate_payment(offer: &Offer) -> Result<(), WalletError> {
    let info = offer.asset_info();
    if !info.cats().any(|id| {
        info.cat(*id)
            .is_some_and(|cat| cat.hidden_puzzle_hash.is_some())
    }) {
        return Ok(());
    }
    let passes_through = offer
        .offered_coins()
        .nfts
        .keys()
        .any(|id| offer.requested_payments().nfts.contains_key(id));
    let royalties = offer.offered_royalty_amounts()?;
    let offered = offer.offered_coins().amounts();
    let requested = offer.requested_payments().amounts();
    let taker_royalties = offer.requested_royalty_amounts()?;
    let nft_trade =
        !offer.offered_coins().nfts.is_empty() || !offer.requested_payments().nfts.is_empty();
    let overlap = (offered.xch > 0 && (requested.xch > 0 || taker_royalties.xch > 0))
        || offered
            .cats
            .keys()
            .any(|id| requested.cats.contains_key(id) || taker_royalties.cats.contains_key(id));
    if passes_through
        || royalties.xch > 0
        || royalties.cats.values().any(|amount| *amount > 0)
        || (nft_trade && overlap)
    {
        return Err(WalletError::UnverifiedAggregatePayment);
    }
    Ok(())
}

impl Wallet {
    pub async fn take_offer(
        &self,
        spend_bundle: SpendBundle,
        fee: u64,
    ) -> Result<TakenOffer, WalletError> {
        let mut ctx = SpendContext::new();
        let offer = parse_offer(&mut ctx, &spend_bundle)?;
        check_usual_conditions(&spend_bundle.coin_spends)?;
        check_aggregate_payment(&offer)?;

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
        super::check_offer_assets(&fill.offer)?;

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

        let change_puzzle_hash = self.change_p2_puzzle_hash().await?;

        // Make payments
        let mut actions = fee_actions;

        // Pay the royalty each offered NFT asserts for the trade prices its own maker committed
        // to, including NFTs that are also requested and only pass through settlement. Nothing is
        // pooled across makers, and NFTs that committed to no trade price are owed nothing.
        actions.extend(offer.requested_royalty_payments(&mut ctx)?.actions());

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

        let coin_ids = self.source_coin_ids(&mut ctx, &spends).await?;
        let receive = receive_actions(&mut ctx, &spends, coin_ids, &actions, &arbitrage.requested)?;
        actions.extend(receive);

        // Reset DIDs, and have each requested NFT reveal the trade prices that match the royalties
        // its buyer already paid. Like the offered side, this comes from what the maker committed
        // to (their gross offered amounts), never from the net arbitrage.
        for nft in spends.nfts.values().rev() {
            let nft = nft.last()?;

            if !nft.kind.is_conditions() {
                continue;
            }

            let launcher_id = nft.asset.info.launcher_id;

            actions.insert(
                0,
                Action::update_nft(
                    Id::Existing(launcher_id),
                    vec![],
                    Some(TransferNftById::new(
                        None,
                        offer.requested_nft_trade_prices(launcher_id),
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

/// Receives what the settlement coins give with payments that only this transaction asks for, since
/// the nonce is made from the wallet's own coins, which are the ones that it starts from.
pub(crate) fn receive_actions(
    ctx: &mut SpendContext,
    spends: &Spends,
    coin_ids: Vec<Bytes32>,
    actions: &[Action],
    received: &ArbitrageSide,
) -> Result<Vec<Action>, WalletError> {
    if coin_ids.is_empty() {
        return Ok(Vec::new());
    }

    let puzzle_hash = spends.change_puzzle_hash;
    let hint = ctx.hint(puzzle_hash)?;
    let mut payments = Vec::new();

    for &launcher_id in &received.nfts {
        let id = Id::Existing(launcher_id);
        let nft = spends
            .nfts
            .get(&id)
            .ok_or(WalletError::MissingNft(launcher_id))?;
        payments.push((id, nft.last()?.asset.coin.amount, hint));
    }

    for &launcher_id in &received.options {
        let id = Id::Existing(launcher_id);
        let option = spends
            .options
            .get(&id)
            .ok_or(WalletError::MissingOption(launcher_id))?;
        payments.push((id, option.last()?.asset.coin.amount, hint));
    }

    // Some of it might be used up, such as for the fee.
    let deltas = Deltas::from_actions(actions);
    let left_over = |id: Id, selected: u128, amount: u128| {
        let delta = deltas.get(&id).copied().unwrap_or_default();
        coin_amount(amount.min((selected + delta.input).saturating_sub(delta.output)))
    };

    for (&asset_id, &amount) in &received.cats {
        let id = Id::Existing(asset_id);
        if let Some(cats) = spends.cats.get(&id) {
            payments.push((id, left_over(id, cats.selected_amount(), amount)?, hint));
        }
    }

    let xch = left_over(Id::Xch, spends.xch.selected_amount(), received.xch)?;
    payments.push((Id::Xch, xch, Memos::None));

    let nonce = Offer::nonce(coin_ids);

    Ok(payments
        .into_iter()
        .filter(|&(_, amount, _)| amount > 0)
        .map(|(id, amount, memos)| {
            let payment = Payment::new(puzzle_hash, amount, memos);
            Action::settle(id, NotarizedPayment::new(nonce, vec![payment]))
        })
        .collect())
}
