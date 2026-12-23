//! Giving a vault new keys, which its everyday keys can do at any time.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::prelude::*;
use sage_database::VaultConfig;

use crate::{VaultMarker, VaultSpender, VaultStatus, Wallet, WalletError};

/// What the everyday keys turn a vault into.
#[derive(Debug, Clone, Copy)]
pub struct VaultReplacement<'a> {
    pub target: &'a VaultConfig,
    /// The keys that sign for the vault as it is, and for what it becomes.
    pub keys: &'a [PublicKey],
    /// The markers that the resulting recovery keys still need.
    pub markers: &'a [VaultMarker],
    pub expires_at: u64,
}

impl Wallet {
    /// Gives this vault new keys, and spends it once with them in the same transaction. That proves
    /// that they work, since the transaction is invalid otherwise.
    ///
    /// The fee is paid with the vault's own coins, starting with the ones that are given. If another
    /// wallet pays it instead, it has to be 0 here.
    pub async fn replace_vault_keys(
        &self,
        ctx: &mut SpendContext,
        status: &VaultStatus,
        replacement: VaultReplacement<'_>,
        fee: u64,
        coin_ids: &[Bytes32],
    ) -> Result<(), WalletError> {
        let mut vault =
            VaultSpender::for_replacement(self.launcher_id()?, status, replacement.keys)?;

        if fee > 0 {
            let actions = [Action::fee(fee)];
            let mut spends = self.prepare_spends_with_held_coins(ctx, coin_ids).await?;
            self.select_spends(ctx, &mut spends, &actions).await?;
            let deltas = spends.apply(ctx, &actions)?;
            self.complete_coin_spends(ctx, &deltas, spends, Some(&mut vault))
                .await?;
        }

        vault.finish_replacing(ctx, replacement)
    }
}
