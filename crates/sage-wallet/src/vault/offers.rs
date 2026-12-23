//! How a vault makes offers.
//!
//! A normal offer includes a spend of the vault. It stays valid while the vault is used for other
//! things, since nodes move that spend to the vault's newest coin, but only if nothing about it
//! depends on which coin that is.
//!
//! Otherwise, the offer spends coins that the vault has set aside for it. They can be spent in two
//! ways: with a fixed list of conditions, which is how the offer is taken, or by a message from the
//! vault, which is how it takes them back. Taking the offer doesn't involve the vault at all.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::{
    clvm_traits::clvm_quote,
    driver::{P2ConditionsOrSingleton, P2ConditionsOrSingletonVersion},
    prelude::*,
};
use sage_database::{VaultLayout, VaultMember, VaultReservedP2};

use crate::{PendingVaultSpend, VaultStatus, Wallet, WalletError};

/// The nonce of the vault's side of the coins that it reserves.
pub const VAULT_RESERVED_NONCE: u32 = 0;

/// Whether a vault can make a normal offer, or has to set coins aside for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultOfferMode {
    /// Normal offers work the same way as in any other wallet.
    Normal,
    /// The vault's everyday key signs for one coin of the vault, so a normal offer is cancelled by
    /// using the vault for anything else. It's possible, but isn't what's usually wanted.
    CoinSigned,
    /// The vault hasn't been used since its keys were set, and until it has, nodes don't move its
    /// spends to a newer coin.
    NotUsedYet,
}

impl VaultStatus {
    /// Returns `None` if the vault can't make offers at the moment.
    pub fn offer_mode(&self) -> Option<VaultOfferMode> {
        let current = self.history.current()?;

        let Some(VaultLayout::Active(config)) = &self.layout else {
            return None;
        };

        if !config
            .everyday
            .members
            .iter()
            .all(VaultMember::is_puzzle_signed)
        {
            return Some(VaultOfferMode::CoinSigned);
        }

        let parent = self.history.coins.iter().rev().nth(1)?;

        Some(
            if parent.inner_puzzle_hash.is_some()
                && parent.inner_puzzle_hash == current.inner_puzzle_hash
                && parent.coin.amount == current.coin.amount
            {
                VaultOfferMode::Normal
            } else {
                VaultOfferMode::NotUsedYet
            },
        )
    }
}

impl Wallet {
    /// Takes back coins that the vault has reserved for offers, whether or not the offers are known.
    pub async fn take_back_reserved_coins(
        &self,
        coin_ids: Vec<Bytes32>,
        fee: u64,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        let reserved = self.db.vault_reserved_coins().await?;

        if let Some(coin_id) = coin_ids
            .iter()
            .find(|coin_id| !reserved.iter().any(|coin| coin.coin_id == **coin_id))
        {
            return Err(WalletError::MissingCoin(*coin_id));
        }

        let mut ctx = SpendContext::new();
        self.spend(&mut ctx, coin_ids, &[Action::fee(fee)]).await?;
        Ok(ctx.take())
    }

    /// Whether an offer sets coins aside, given what was asked for, if anything was.
    pub async fn reserves_offer_coins(&self, requested: Option<bool>) -> Result<bool, WalletError> {
        if self.kind.launcher_id().is_none() {
            return if requested == Some(true) {
                Err(WalletError::CannotReserveCoins)
            } else {
                Ok(false)
            };
        }

        Ok(match self.vault_status().await?.offer_mode() {
            // Making the offer says what's wrong.
            None => false,
            Some(VaultOfferMode::Normal) => requested.unwrap_or(false),
            Some(VaultOfferMode::CoinSigned) => requested.unwrap_or(true),
            Some(VaultOfferMode::NotUsedYet) => true,
        })
    }
}

/// Whether an offer that spends the vault can never be taken again, even though its other coins are
/// still there. A recovery only pauses it, since it can be stopped.
pub fn is_vault_offer_over(offer: &PendingVaultSpend, status: &VaultStatus) -> bool {
    if status.history.is_melted() {
        return true;
    }

    // If it isn't known what the vault is now, this can wait until it is.
    matches!(status.layout, Some(VaultLayout::Active(_)))
        && status.recovery.is_none()
        && status
            .history
            .current()
            .is_some_and(|current| current.inner_puzzle_hash != Some(offer.inner_puzzle_hash))
}

/// Checks that a coin is really reserved by the vault, and that these are the conditions it was
/// reserved for.
pub fn verify_vault_reserved(
    launcher_id: Bytes32,
    p2_puzzle_hash: Bytes32,
    fixed_conditions: &Program,
) -> Result<Option<VaultReservedP2>, WalletError> {
    let mut ctx = SpendContext::new();
    let conditions = ctx.alloc(fixed_conditions)?;
    let quoted = ctx.alloc(&clvm_quote!(conditions))?;
    let quoted_hash = ctx.tree_hash(quoted).into();

    for version in [
        P2ConditionsOrSingletonVersion::FixedPuzzleMember,
        P2ConditionsOrSingletonVersion::Legacy,
    ] {
        let p2 = P2ConditionsOrSingleton::from_quoted_conditions_hash(
            launcher_id,
            VAULT_RESERVED_NONCE as usize,
            quoted_hash,
            version,
        );

        if p2.tree_hash() == p2_puzzle_hash.into() {
            return Ok(Some(VaultReservedP2 {
                nonce: VAULT_RESERVED_NONCE,
                version,
                fixed_conditions_hash: p2.fixed_conditions_hash,
            }));
        }
    }

    Ok(None)
}
