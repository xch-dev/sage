//! What the vault's coins insist on. They can't be spent unless it happens, no matter who submits
//! the transaction or what else is in it.

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use chia_wallet_sdk::{
    chia::puzzle_types::offer::SettlementPaymentsSolution,
    clvm_traits::{FromClvm, ToClvm},
    clvmr::Allocator,
    driver::{Puzzle, decode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::{announcement_id, payment_assertion, tree_hash_notarized_payment},
};
use sage_database::OfferStatus;

use crate::{
    PendingVaultSpend, VaultSafetyError, Wallet, WalletError, is_vault_offer_over, p2_spend,
    run_conditions, vault_transaction_coin_ids,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Announcement {
    Coin(Bytes32),
    Puzzle(Bytes32),
}

impl Announcement {
    /// The announcement that a coin makes with this condition.
    pub(crate) fn made(coin: Coin, condition: &Condition) -> Option<Self> {
        match condition {
            Condition::CreateCoinAnnouncement(condition) => Some(Self::Coin(announcement_id(
                coin.coin_id(),
                condition.message.clone(),
            ))),
            Condition::CreatePuzzleAnnouncement(condition) => Some(Self::Puzzle(announcement_id(
                coin.puzzle_hash,
                condition.message.clone(),
            ))),
            _ => None,
        }
    }

    /// The announcement that a coin needs with this condition.
    pub(crate) fn asserted(condition: &Condition) -> Option<Self> {
        match condition {
            Condition::AssertCoinAnnouncement(condition) => {
                Some(Self::Coin(condition.announcement_id))
            }
            Condition::AssertPuzzleAnnouncement(condition) => {
                Some(Self::Puzzle(condition.announcement_id))
            }
            _ => None,
        }
    }
}

/// The announcements that the vault's coins need others to make.
fn insisted_announcements(
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
) -> Result<HashSet<Announcement>, WalletError> {
    let Some(vault_spend) = PendingVaultSpend::find(launcher_id, coin_spends) else {
        return Ok(HashSet::new());
    };

    let coin_ids: HashSet<Bytes32> = vault_spend
        .approvals
        .iter()
        .map(|(coin_id, _)| *coin_id)
        .chain([vault_spend.coin.coin_id()])
        .collect();

    let mut made = HashSet::new();
    let mut asserted = HashSet::new();

    for spend in coin_spends {
        if !coin_ids.contains(&spend.coin.coin_id()) {
            continue;
        }

        for condition in run_conditions(&spend.puzzle_reveal, &spend.solution)? {
            made.extend(Announcement::made(spend.coin, &condition));
            asserted.extend(Announcement::asserted(&condition));
        }
    }

    Ok(&asserted - &made)
}

/// Who gets the payments that the vault's coins insist on.
fn insisted_recipients(
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
) -> Result<HashSet<Bytes32>, WalletError> {
    let insisted = insisted_announcements(launcher_id, coin_spends)?;
    let mut recipients = HashSet::new();

    for spend in coin_spends {
        let mut allocator = Allocator::new();
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle);
        let solution = spend.solution.to_clvm(&mut allocator)?;

        let Some((_, solution)) = p2_spend(&allocator, spend.coin, puzzle, solution)?
            .filter(|(puzzle, _)| puzzle.curried_puzzle_hash() == SETTLEMENT_PAYMENT_HASH.into())
        else {
            continue;
        };

        let solution = SettlementPaymentsSolution::from_clvm(&allocator, solution)?;

        for payment in solution.notarized_payments {
            let hash = tree_hash_notarized_payment(&allocator, &payment);
            let assertion = payment_assertion(spend.coin.puzzle_hash, hash);

            if insisted.contains(&Announcement::Puzzle(assertion.announcement_id)) {
                recipients.extend(payment.payments.iter().map(|payment| payment.puzzle_hash));
            }
        }
    }

    Ok(recipients)
}

impl Wallet {
    /// Whether the vault's coins insist on a payment to somebody else.
    pub(super) async fn insists_on_paying(
        &self,
        launcher_id: Bytes32,
        coin_spends: &[CoinSpend],
    ) -> Result<bool, WalletError> {
        for puzzle_hash in insisted_recipients(launcher_id, coin_spends)? {
            if !self.db.is_custody_p2_puzzle_hash(puzzle_hash).await? {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Checks that nothing else which the vault signed insists on the same thing, such as a payment
    /// for what it gives away. Both could be put into one block, where it would only happen once.
    pub async fn ensure_insists_on_new(
        &self,
        coin_spends: &[CoinSpend],
    ) -> Result<(), WalletError> {
        let launcher_id = self.launcher_id()?;
        let insisted = insisted_announcements(launcher_id, coin_spends)?;

        if insisted.is_empty() {
            return Ok(());
        }

        let status = self.vault_status().await?;
        let mut others: Vec<Vec<CoinSpend>> = self
            .db
            .vault_transactions()
            .await?
            .into_iter()
            .map(|transaction| transaction.spend_bundle.coin_spends)
            .collect();

        for row in self.db.offers(None).await? {
            if !matches!(row.status, OfferStatus::Completed | OfferStatus::Expired) {
                others.push(decode_offer(&row.encoded_offer)?.coin_spends);
            }
        }

        let coin_ids = vault_transaction_coin_ids(launcher_id, coin_spends)?;

        for other in others {
            let Some(vault_spend) = PendingVaultSpend::find(launcher_id, &other) else {
                continue;
            };

            if is_vault_offer_over(&vault_spend, &status)
                || insisted.is_disjoint(&insisted_announcements(launcher_id, &other)?)
            {
                continue;
            }

            // If they need the same coin, or one that was already spent, only one of them can happen.
            let other_coin_ids = vault_transaction_coin_ids(launcher_id, &other)?;
            let is_over = self
                .db
                .coin_heights_by_ids(&other_coin_ids)
                .await?
                .values()
                .any(|heights| heights.spent_height.is_some());

            if !is_over && !other_coin_ids.iter().any(|id| coin_ids.contains(id)) {
                return Err(VaultSafetyError::RepeatedPayment.into());
            }
        }

        Ok(())
    }
}
