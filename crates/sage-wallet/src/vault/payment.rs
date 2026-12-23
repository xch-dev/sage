//! Paying the fee of something that a vault does with another wallet.

use chia_wallet_sdk::prelude::*;

use crate::{Wallet, WalletError, WalletKind};

/// A fee that another wallet pays for a vault.
#[derive(Debug, Clone, Copy)]
pub struct VaultPayment<'a> {
    /// The vault coin that has to be spent for the fee to be paid.
    pub vault_coin_id: Bytes32,
    pub fee: u64,
    pub expires_at: Option<u64>,
    /// Coins of the paying wallet that have to be spent, such as the ones that an earlier attempt
    /// used. Otherwise nodes wouldn't replace it with this one.
    pub coin_ids: &'a [Bytes32],
    /// Coins that the paying wallet can't use, even though it thinks that it can.
    pub excluded_coin_ids: &'a [Bytes32],
}

impl Wallet {
    /// Pays the fee, and returns which coins it takes. They can only be spent like this along with
    /// that one vault coin, so the fee can't be paid for anything else.
    pub async fn pay_for_vault(
        &self,
        ctx: &mut SpendContext,
        payment: VaultPayment<'_>,
    ) -> Result<Vec<Bytes32>, WalletError> {
        if !matches!(self.kind, WalletKind::Bls { .. }) {
            return Err(WalletError::CannotPayForVault);
        }

        if payment.fee == 0 {
            return Ok(Vec::new());
        }

        let actions = [Action::fee(payment.fee)];
        let mut spends = self
            .prepare_spends_with_held_coins(ctx, payment.coin_ids)
            .await?;
        self.select_spends_excluding(ctx, &mut spends, &actions, payment.excluded_coin_ids)
            .await?;

        let coin_ids = spends.non_settlement_coin_ids();
        let deltas = spends.apply(ctx, &actions)?;

        let mut conditions = spends
            .conditions
            .required
            .assert_concurrent_spend(payment.vault_coin_id);

        if let Some(expires_at) = payment.expires_at {
            conditions = conditions.assert_before_seconds_absolute(expires_at);
        }

        spends.conditions.required = conditions;
        self.complete_spends_with_vault_expiration(ctx, &deltas, spends, None)
            .await?;

        Ok(coin_ids)
    }
}
