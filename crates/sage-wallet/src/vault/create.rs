//! Creating a vault, which another wallet pays for.
//!
//! The vault's ID comes from the paying coin that creates its launcher. So as long as that coin is
//! spent first, any transaction that's made for the same keys creates the same vault.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::{
    chia::puzzle_types::Memos, driver::Launcher, prelude::*, puzzles::SINGLETON_LAUNCHER_HASH,
};
use sage_database::VaultConfig;

use crate::{VaultMarker, Wallet, WalletError, WalletKind, build_vault, spend_vault_first};

/// What a vault that Sage creates is worth, which it keeps for good.
pub const NEW_VAULT_AMOUNT: u64 = 1;

/// A vault to be created.
#[derive(Debug, Clone, Copy)]
pub struct NewVault<'a> {
    pub config: &'a VaultConfig,
    /// The everyday keys that will sign the vault's first spend.
    pub keys: &'a [PublicKey],
    pub fee: u64,
    /// Coins of the paying wallet that have to be spent, starting with the one that creates the
    /// vault. If there are none, the wallet picks them.
    pub coin_ids: &'a [Bytes32],
    /// Coins that the paying wallet can't use, even though it thinks that it can.
    pub excluded_coin_ids: &'a [Bytes32],
}

/// The transaction that creates a vault.
#[derive(Debug, Clone)]
pub struct VaultCreation {
    pub launcher_id: Bytes32,
    pub markers: Vec<VaultMarker>,
    /// The coins that pay for it, starting with the one that creates the vault.
    pub coin_ids: Vec<Bytes32>,
    pub coin_spends: Vec<CoinSpend>,
}

/// The coin that creates a vault's launcher, which decides what the vault's ID is. If it's spent in
/// any other way, the vault can never exist.
pub fn vault_payment_coin_id(launcher_id: Bytes32, coin_spends: &[CoinSpend]) -> Option<Bytes32> {
    coin_spends
        .iter()
        .find(|spend| spend.coin.coin_id() == launcher_id)
        .map(|spend| spend.coin.parent_coin_info)
}

impl Wallet {
    /// Makes the transaction that creates a vault and spends it once, paid for by this wallet. It
    /// never expires, since the vault's address could be used as soon as it's confirmed once.
    ///
    /// `sign_markers` is given the vault's launcher ID, which isn't known any earlier.
    pub async fn create_vault(
        &self,
        new_vault: NewVault<'_>,
        sign_markers: impl FnOnce(Bytes32) -> Vec<VaultMarker> + Send,
    ) -> Result<VaultCreation, WalletError> {
        if !matches!(self.kind, WalletKind::Bls { .. }) {
            return Err(WalletError::CannotPayForVault);
        }

        let mut ctx = SpendContext::new();
        let actions = [
            Action::fee(new_vault.fee),
            Action::send(
                Id::Xch,
                SINGLETON_LAUNCHER_HASH.into(),
                NEW_VAULT_AMOUNT,
                Memos::None,
            ),
        ];

        let mut spends = self
            .prepare_spends_with_held_coins(&mut ctx, new_vault.coin_ids)
            .await?;
        self.select_spends_excluding(&mut ctx, &mut spends, &actions, new_vault.excluded_coin_ids)
            .await?;

        let mut coin_ids = spends.non_settlement_coin_ids();
        let deltas = spends.apply(&mut ctx, &actions)?;

        let launcher_coin = spends
            .outputs
            .xch
            .iter()
            .copied()
            .find(|coin| coin.puzzle_hash == SINGLETON_LAUNCHER_HASH.into())
            .ok_or(WalletError::CannotPayForVault)?;
        let launcher_id = launcher_coin.coin_id();
        let parent_id = launcher_coin.parent_coin_info;

        // The vault would have a different ID and address if another coin created it.
        if new_vault
            .coin_ids
            .first()
            .is_some_and(|coin_id| *coin_id != parent_id)
        {
            return Err(WalletError::CannotPayForVault);
        }

        coin_ids.sort_by_key(|coin_id| *coin_id != parent_id);

        let built = build_vault(&mut ctx, new_vault.config)?;
        let (conditions, vault) = Launcher::from_coin(launcher_coin, Conditions::new())
            .mint_vault(&mut ctx, built.hashes.inner_puzzle_hash, built.memos)?;

        // Nobody signs for the launcher itself, so without this, whoever includes the transaction
        // in a block could create a vault of their own instead.
        spends.conditions.required = spends.conditions.required.extend(conditions);

        let markers = sign_markers(launcher_id);
        spend_vault_first(
            &mut ctx,
            &vault,
            new_vault.config,
            new_vault.keys,
            &markers,
            None,
        )?;

        self.complete_spends_with_vault_expiration(&mut ctx, &deltas, spends, None)
            .await?;

        Ok(VaultCreation {
            launcher_id,
            markers,
            coin_ids,
            coin_spends: ctx.take(),
        })
    }

    /// Returns the coins that were meant to create a vault to this wallet, so that the vault can
    /// never exist.
    pub async fn cancel_vault_creation(
        &self,
        coin_ids: &[Bytes32],
        fee: u64,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        let mut ctx = SpendContext::new();
        let actions = [Action::fee(fee)];

        let mut spends = self
            .prepare_spends_with_held_coins(&mut ctx, coin_ids)
            .await?;
        self.select_spends(&mut ctx, &mut spends, &actions).await?;
        let deltas = spends.apply(&mut ctx, &actions)?;
        self.complete_spends_with_vault_expiration(&mut ctx, &deltas, spends, None)
            .await?;

        Ok(ctx.take())
    }
}
