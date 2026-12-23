//! What the vault's coins insist on. They can't be spent unless it happens, no matter who submits
//! the transaction or what else is in it.

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use chia_wallet_sdk::{
    chia::puzzle_types::offer::SettlementPaymentsSolution,
    clvm_traits::{FromClvm, ToClvm},
    clvmr::{Allocator, NodePtr},
    driver::{PartialOfferAsset, Puzzle, decode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::{announcement_id, payment_assertion, tree_hash_notarized_payment},
};
use sage_database::OfferStatus;

use crate::{
    ChildKind, PendingVaultSpend, Transaction, VaultSafetyError, Wallet, WalletError,
    is_placeholder_spend, is_vault_offer_over, p2_spend, run_conditions, tied_vault_coins,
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

/// What it takes for something that the vault signed to happen.
#[derive(Debug, Clone, Default)]
struct Insisted {
    /// The announcements that others have to make.
    announcements: HashSet<Announcement>,
    /// The coins that have to be there.
    coin_ids: HashSet<Bytes32>,
    /// The payments among the announcements.
    payments: Vec<InsistedPayment>,
    /// The NFTs that are traded for something.
    nfts: Vec<Royalty>,
    /// The partial offers that it makes.
    partial_offers: Vec<PartialOfferPayee>,
}

#[derive(Debug, Clone)]
struct InsistedPayment {
    /// Where the payment comes from, which depends on the asset.
    settlement_puzzle_hash: Bytes32,
    /// The NFT, if that's what is paid.
    nft: Option<Royalty>,
    nonce: Bytes32,
    /// Who gets how much.
    recipients: Vec<(Bytes32, u64)>,
}

/// Who gets a share when an NFT is traded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Royalty {
    launcher_id: Bytes32,
    puzzle_hash: Bytes32,
}

/// Whoever fills a partial offer decides how much, so the payment isn't known in advance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PartialOfferPayee {
    settlement_puzzle_hash: Bytes32,
    maker_puzzle_hash: Bytes32,
}

impl PartialOfferPayee {
    fn new(requested_asset: PartialOfferAsset, maker_puzzle_hash: Bytes32) -> Self {
        Self {
            settlement_puzzle_hash: requested_asset.puzzle_hash(SETTLEMENT_PAYMENT_HASH.into()),
            maker_puzzle_hash,
        }
    }
}

impl Insisted {
    /// What a transaction or an offer insists on, which is only what the vault approves, and what
    /// comes from that. If it doesn't spend the vault, it takes coins that the vault has reserved.
    fn find(launcher_id: Bytes32, coin_spends: &[CoinSpend]) -> Result<Self, WalletError> {
        let real_spends: Vec<CoinSpend> = coin_spends
            .iter()
            .filter(|spend| !is_placeholder_spend(spend))
            .cloned()
            .collect();
        let inputs = Transaction::from_coin_spends(real_spends)?.inputs;

        let (coin_ids, tied) = if PendingVaultSpend::find(launcher_id, coin_spends).is_some() {
            tied_vault_coins(launcher_id, coin_spends)?
        } else {
            let coin_ids = inputs.iter().map(|input| input.coin_spend.coin.coin_id());
            let tied = coin_ids.clone().collect();
            (coin_ids.collect(), tied)
        };

        let mut insisted = Self {
            coin_ids: coin_ids.iter().copied().collect(),
            ..Default::default()
        };
        let mut made = HashSet::new();

        for input in inputs {
            let coin = input.coin_spend.coin;

            if !tied.contains(&coin.coin_id()) {
                continue;
            }

            let spend = &input.coin_spend;

            for condition in run_conditions(&spend.puzzle_reveal, &spend.solution)? {
                // Something that was created could be replaced by another coin that's like it.
                if coin_ids.contains(&coin.coin_id()) {
                    made.extend(Announcement::made(coin, &condition));
                }

                insisted
                    .announcements
                    .extend(Announcement::asserted(&condition));
            }

            if coin_ids.contains(&coin.coin_id()) {
                insisted.nfts.extend(parse_nft(spend)?);
            }

            for output in input.outputs {
                match output.kind {
                    ChildKind::VaultReserved {
                        fixed_conditions, ..
                    } => insisted
                        .announcements
                        .extend(asserted_announcements(&fixed_conditions)?),
                    ChildKind::PartialOffer {
                        maker_puzzle_hash,
                        requested_asset,
                        ..
                    } => insisted
                        .partial_offers
                        .push(PartialOfferPayee::new(requested_asset, maker_puzzle_hash)),
                    _ => {}
                }
            }
        }

        insisted.announcements = &insisted.announcements - &made;

        for spend in coin_spends {
            let payments = parse_payments(spend, &insisted.announcements)?;
            insisted
                .nfts
                .extend(payments.iter().filter_map(|payment| payment.nft));
            insisted.payments.extend(payments);
        }

        Ok(insisted)
    }

    /// Whether any of the payments could also fill a partial offer. That has the ID of a coin as its
    /// nonce, so it can't be one that has the hash of the coins which are given in return.
    fn could_fill(&self, partial_offers: &[PartialOfferPayee]) -> bool {
        let nonce = Offer::nonce(self.coin_ids.iter().copied().collect());

        self.payments
            .iter()
            .filter(|payment| payment.nonce != nonce)
            .any(|payment| {
                payment.recipients.iter().any(|&(maker_puzzle_hash, _)| {
                    partial_offers.contains(&PartialOfferPayee {
                        settlement_puzzle_hash: payment.settlement_puzzle_hash,
                        maker_puzzle_hash,
                    })
                })
            })
    }
}

/// The announcements that a list of conditions needs.
fn asserted_announcements(conditions: &Program) -> Result<Vec<Announcement>, WalletError> {
    let mut allocator = Allocator::new();
    let conditions = conditions.to_clvm(&mut allocator)?;
    let conditions = Conditions::<NodePtr>::from_clvm(&allocator, conditions)?;

    Ok(conditions
        .iter()
        .filter_map(Announcement::asserted)
        .collect())
}

/// The payments of a spend that are among the announcements. Others can add any kind of spend to a
/// transaction, so one that can't be understood only means that it isn't one of these.
fn parse_payments(
    spend: &CoinSpend,
    announcements: &HashSet<Announcement>,
) -> Result<Vec<InsistedPayment>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);
    let solution = spend.solution.to_clvm(&mut allocator)?;

    // What an offer asks for has the payments themselves instead of a solution.
    let solution = if is_placeholder_spend(spend) {
        solution
    } else {
        match p2_spend(&allocator, spend.coin, puzzle, solution) {
            Ok(Some((puzzle, solution)))
                if puzzle.curried_puzzle_hash() == SETTLEMENT_PAYMENT_HASH.into() =>
            {
                solution
            }
            _ => return Ok(Vec::new()),
        }
    };

    let Ok(solution) = SettlementPaymentsSolution::<NodePtr>::from_clvm(&allocator, solution)
    else {
        return Ok(Vec::new());
    };

    let nft = parse_nft(spend)?;

    Ok(solution
        .notarized_payments
        .into_iter()
        .filter(|payment| {
            let hash = tree_hash_notarized_payment(&allocator, payment);
            let assertion = payment_assertion(spend.coin.puzzle_hash, hash);
            announcements.contains(&Announcement::Puzzle(assertion.announcement_id))
        })
        .map(|payment| InsistedPayment {
            settlement_puzzle_hash: spend.coin.puzzle_hash,
            nft,
            nonce: payment.nonce,
            recipients: payment
                .payments
                .iter()
                .map(|payment| (payment.puzzle_hash, payment.amount))
                .collect(),
        })
        .collect())
}

/// The NFT that a spend is of.
fn parse_nft(spend: &CoinSpend) -> Result<Option<Royalty>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);

    Ok(NftInfo::parse(&allocator, puzzle)
        .ok()
        .flatten()
        .map(|(info, _)| Royalty {
            launcher_id: info.launcher_id,
            puzzle_hash: info.royalty_puzzle_hash,
        }))
}

impl Wallet {
    /// Whether the vault's coins insist on a payment to somebody else. The royalties of an NFT that
    /// they're traded for, or that they are, don't count.
    pub(super) async fn insists_on_paying(
        &self,
        launcher_id: Bytes32,
        coin_spends: &[CoinSpend],
    ) -> Result<bool, WalletError> {
        let insisted = Insisted::find(launcher_id, coin_spends)?;

        for payment in &insisted.payments {
            for &(puzzle_hash, _) in &payment.recipients {
                let is_royalty = insisted.nfts.contains(&Royalty {
                    launcher_id: payment.nonce,
                    puzzle_hash,
                });

                if !is_royalty && !self.db.is_custody_p2_puzzle_hash(puzzle_hash).await? {
                    return Ok(true);
                }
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
        let insisted = Insisted::find(launcher_id, coin_spends)?;

        if insisted.announcements.is_empty() && insisted.partial_offers.is_empty() {
            return Ok(());
        }

        let nft_ids = self.received_nft_ids(&insisted).await?;

        for other in self.insisted_already(launcher_id).await? {
            // If they need the same coin, or both get the same NFT, only one of them can happen.
            if !insisted.coin_ids.is_disjoint(&other.coin_ids)
                || !nft_ids.is_disjoint(&self.received_nft_ids(&other).await?)
            {
                continue;
            }

            if !insisted.announcements.is_disjoint(&other.announcements)
                || insisted.could_fill(&other.partial_offers)
                || other.could_fill(&insisted.partial_offers)
            {
                return Err(VaultSafetyError::RepeatedPayment.into());
            }
        }

        Ok(())
    }

    /// Everything that the vault signed or made, and that can still happen.
    async fn insisted_already(&self, launcher_id: Bytes32) -> Result<Vec<Insisted>, WalletError> {
        let status = self.vault_status().await?;
        let mut reserved = self.db.vault_reserved_conditions_by_coin().await?;
        let mut coin_spends: Vec<Vec<CoinSpend>> = self
            .db
            .vault_transactions()
            .await?
            .into_iter()
            .map(|transaction| transaction.spend_bundle.coin_spends)
            .collect();

        for row in self.db.offers(None).await? {
            if !matches!(row.status, OfferStatus::Completed | OfferStatus::Expired) {
                coin_spends.push(decode_offer(&row.encoded_offer)?.coin_spends);
            }
        }

        let mut already = Vec::new();

        for coin_spends in coin_spends {
            let vault_spend = PendingVaultSpend::find(launcher_id, &coin_spends);

            // It could also be somebody else's offer.
            if vault_spend.as_ref().map_or_else(
                || {
                    !coin_spends
                        .iter()
                        .any(|spend| reserved.contains_key(&spend.coin.coin_id()))
                },
                |spend| is_vault_offer_over(spend, &status),
            ) {
                continue;
            }

            let insisted = Insisted::find(launcher_id, &coin_spends)?;

            if vault_spend.is_none() {
                for coin_id in &insisted.coin_ids {
                    reserved.remove(coin_id);
                }
            }

            let coin_ids: Vec<Bytes32> = insisted.coin_ids.iter().copied().collect();
            let is_over = self
                .db
                .coin_heights_by_ids(&coin_ids)
                .await?
                .values()
                .any(|heights| heights.spent_height.is_some());

            if !is_over {
                already.push(insisted);
            }
        }

        // The coins are enough to take an offer that isn't saved here.
        for (coin_id, fixed_conditions) in reserved {
            already.push(Insisted {
                announcements: asserted_announcements(&fixed_conditions)?
                    .into_iter()
                    .collect(),
                coin_ids: HashSet::from([coin_id]),
                ..Default::default()
            });
        }

        already.push(Insisted {
            partial_offers: self
                .db
                .partial_offers(None)
                .await?
                .into_iter()
                .filter(|row| row.coin_id.is_some())
                .map(|row| PartialOfferPayee::new(row.requested_asset, row.maker_puzzle_hash))
                .collect(),
            ..Default::default()
        });

        Ok(already)
    }

    /// The NFTs that the vault insists on getting. It can't get one twice in the same block, since it
    /// would have to give it away in between.
    async fn received_nft_ids(&self, insisted: &Insisted) -> Result<HashSet<Bytes32>, WalletError> {
        let mut nft_ids = HashSet::new();

        for payment in &insisted.payments {
            // Only an odd amount is the NFT itself.
            if let Some(nft) = payment.nft
                && let [(puzzle_hash, amount)] = payment.recipients[..]
                && amount % 2 == 1
                && self.db.is_custody_p2_puzzle_hash(puzzle_hash).await?
            {
                nft_ids.insert(nft.launcher_id);
            }
        }

        Ok(nft_ids)
    }
}
