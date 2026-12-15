use chia_wallet_sdk::prelude::*;

use crate::{WalletError, is_placeholder_spend};

pub fn sort_offer(spend_bundle: SpendBundle) -> SpendBundle {
    let mut offered_coin_spends = Vec::new();
    let mut requested_coin_spends = Vec::new();

    for coin_spend in spend_bundle.coin_spends {
        if is_placeholder_spend(&coin_spend) {
            requested_coin_spends.push(coin_spend);
        } else {
            offered_coin_spends.push(coin_spend);
        }
    }

    SpendBundle::new(
        [requested_coin_spends, offered_coin_spends].concat(),
        spend_bundle.aggregated_signature,
    )
}

/// Combines offers into one that a taker takes all at once.
///
/// Each offer is parsed, so the result is canonical: it has one requested payment placeholder per
/// asset, with the payments of every offer that requests it, rather than one per offer. Returns
/// [`DriverError::ConflictingOfferInputs`] if two offers spend the same coin, and
/// [`DriverError::IncompatibleAssetInfo`] if they disagree about an asset.
pub fn combine_offers(spend_bundles: &[SpendBundle]) -> Result<SpendBundle, WalletError> {
    let mut ctx = SpendContext::new();
    let mut combined: Option<Offer> = None;

    for spend_bundle in spend_bundles {
        let offer = Offer::from_spend_bundle(&mut ctx, spend_bundle)?;

        match &mut combined {
            Some(combined) => combined.extend(offer)?,
            None => combined = Some(offer),
        }
    }

    let combined = combined.ok_or(WalletError::NoOffersToCombine)?;

    Ok(combined.to_spend_bundle(&mut ctx)?)
}
