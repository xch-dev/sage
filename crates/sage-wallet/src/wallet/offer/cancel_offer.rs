use chia_wallet_sdk::prelude::*;

use crate::{PendingVaultSpend, Wallet, WalletError};

impl Wallet {
    pub async fn cancel_offer(
        &self,
        spend_bundle: SpendBundle,
        fee: u64,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        self.cancel_offers(vec![spend_bundle], Vec::new(), fee, Vec::new())
            .await
    }

    /// Cancels every offer in one spend, paying `fee` once for the whole batch.
    ///
    /// Each offer is cancelled by spending one of its own coins back to the wallet, or all of them if
    /// a vault has set them aside for it, since nothing else would ever use them. Building
    /// them all in one spend means any extra XCH the fee needs (when an offer holds no XCH of
    /// its own, such as a CAT or NFT offer) is selected once, so two offers can never pick the
    /// same fee coin and produce a bundle that spends it twice. `fee_coin_ids` are spent first
    /// for the fee; coin selection only adds what they do not cover.
    ///
    /// A partial offer is cancelled by clawing back the coin that holds what's left of it,
    /// which is passed in `partial_offer_coin_ids`.
    pub async fn cancel_offers(
        &self,
        spend_bundles: Vec<SpendBundle>,
        partial_offer_coin_ids: Vec<Bytes32>,
        fee: u64,
        fee_coin_ids: Vec<Bytes32>,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        let mut ctx = SpendContext::new();

        let mut selected_coin_ids = Vec::with_capacity(spend_bundles.len());

        for spend_bundle in &spend_bundles {
            let offer = Offer::from_spend_bundle(&mut ctx, spend_bundle)?;

            let mut coins = Vec::new();

            let coin_ids: Vec<_> = offer
                .cancellable_coin_spends()?
                .into_iter()
                .map(|coin_spend| coin_spend.coin.coin_id())
                .collect();
            let heights = self.db.coin_heights_by_ids(&coin_ids).await?;
            let is_reserved = self.kind.launcher_id().is_some_and(|launcher_id| {
                PendingVaultSpend::find(launcher_id, &spend_bundle.coin_spends).is_none()
            });

            for coin_id in coin_ids {
                if heights
                    .get(&coin_id)
                    .is_some_and(|heights| heights.spent_height.is_some())
                {
                    continue;
                }

                // Some of the coins that a vault reserved may be on their way back already.
                if is_reserved && !self.db.are_coins_spendable(&[coin_id]).await? {
                    continue;
                }

                let Some(kind) = self.db.coin_kind(coin_id).await? else {
                    continue;
                };

                coins.push((kind, coin_id));
            }

            coins.sort();

            if coins.is_empty() {
                return Err(WalletError::UncancellableOffer);
            }

            if !is_reserved {
                coins.truncate(1);
            }

            for (_, coin_id) in coins {
                if !selected_coin_ids.contains(&coin_id) {
                    selected_coin_ids.push(coin_id);
                }
            }
        }

        for coin_id in partial_offer_coin_ids.into_iter().chain(fee_coin_ids) {
            if !selected_coin_ids.contains(&coin_id) {
                selected_coin_ids.push(coin_id);
            }
        }

        self.spend(&mut ctx, selected_coin_ids, &[Action::fee(fee)])
            .await?;

        Ok(ctx.take())
    }
}
