//! What the vault's coins insist on. They can't be spent unless it happens, no matter who submits
//! the transaction or what else is in it.

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    chia::puzzle_types::offer::SettlementPaymentsSolution,
    clvm_traits::{FromClvm, ToClvm},
    clvm_utils::ToTreeHash,
    clvmr::{Allocator, NodePtr},
    driver::{PartialOfferAsset, Puzzle, decode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::{announcement_id, payment_assertion, run_puzzle, tree_hash_notarized_payment},
};
use itertools::Itertools;
use sage_database::{CoinKind, OfferStatus};

use crate::{
    ChildKind, PendingVaultSpend, TiedCoins, Transaction, VAULT_FINAL_BLOCKS, VaultSafetyError,
    Wallet, WalletError, is_placeholder_spend, is_vault_offer_over, p2_spend, parse_vault_address,
    run_conditions,
};

/// How long something has to be expired before it doesn't matter anymore, in seconds. That's enough
/// for the blocks since then to be final.
const EXPIRY_MARGIN: u64 = 600;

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
    /// The ones that only matter once a coin that it reserves is taken.
    reserved_announcements: HashSet<Announcement>,
    /// The coins that have to be there.
    coin_ids: HashSet<Bytes32>,
    /// The coins that the vault approves the spend of, and that nobody else can spend. They can be
    /// ones that are created first.
    exclusive_coin_ids: HashSet<Bytes32>,
    /// The payments among the announcements.
    payments: Vec<InsistedPayment>,
    /// The NFTs that are traded for something.
    nfts: Vec<Royalty>,
    /// The partial offers that it makes.
    partial_offers: Vec<PartialOfferPayee>,
    /// The options that somebody could exercise because of it. The strike price is paid with the ID
    /// of the option as the nonce.
    option_ids: HashSet<Bytes32>,
    /// The options that it spends itself.
    spent_option_ids: HashSet<Bytes32>,
    /// The nonces that can't be the ID of a coin.
    hashed_nonces: HashSet<Bytes32>,
    /// The puzzle hashes of the coins that are known to have these IDs.
    puzzle_hashes: HashMap<Bytes32, Bytes32>,
}

#[derive(Debug, Clone)]
pub(crate) struct InsistedPayment {
    pub announcement: Announcement,
    /// Where the payment comes from, which depends on the asset.
    settlement_puzzle_hash: Bytes32,
    /// The NFT, if that's what is paid.
    nft: Option<Royalty>,
    nonce: Bytes32,
    /// Who gets how much.
    pub recipients: Vec<(Bytes32, u64)>,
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
    /// The offer's coins, unless they aren't known well enough.
    coins: Option<PartialOfferCoins>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PartialOfferCoins {
    /// What the first coin comes from.
    parent_coin_id: Bytes32,
    /// This stays the same when the offer is filled.
    puzzle_hash: Bytes32,
}

impl PartialOfferPayee {
    fn new(
        requested_asset: PartialOfferAsset,
        maker_puzzle_hash: Bytes32,
        coins: Option<PartialOfferCoins>,
    ) -> Self {
        Self {
            settlement_puzzle_hash: requested_asset.puzzle_hash(SETTLEMENT_PAYMENT_HASH.into()),
            maker_puzzle_hash,
            coins,
        }
    }

    /// Whether filling the offer could take a payment with this nonce, which is the ID of the coin
    /// before the one that's filled. That can be one that isn't there yet, so it could be the ID of
    /// any coin, unless it's known to be another one's.
    fn could_have_nonce(&self, nonce: Bytes32, puzzle_hash: Option<Bytes32>) -> bool {
        self.coins
            .zip(puzzle_hash)
            .is_none_or(|(coins, puzzle_hash)| {
                nonce == coins.parent_coin_id || puzzle_hash == coins.puzzle_hash
            })
    }

    /// Whether one payment could be enough to fill both offers, if they're made at once.
    fn is_twin(&self, other: &Self) -> bool {
        self.settlement_puzzle_hash == other.settlement_puzzle_hash
            && self.maker_puzzle_hash == other.maker_puzzle_hash
            && self.coins.map(|coins| coins.parent_coin_id)
                == other.coins.map(|coins| coins.parent_coin_id)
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

        let mut exclusive_coin_ids = HashSet::new();

        let (coin_ids, tied) = if PendingVaultSpend::find(launcher_id, coin_spends).is_some() {
            let tied = TiedCoins::find(launcher_id, coin_spends)?;

            for spend in coin_spends {
                let coin_id = spend.coin.coin_id();

                if tied.approved.contains(&coin_id) && is_exclusive(launcher_id, spend)? {
                    exclusive_coin_ids.insert(coin_id);
                }
            }

            (tied.starting, tied.all)
        } else {
            let coin_ids = inputs.iter().map(|input| input.coin_spend.coin.coin_id());
            let tied = coin_ids.clone().collect();
            (coin_ids.collect(), tied)
        };

        let mut insisted = Self {
            coin_ids: coin_ids.iter().copied().collect(),
            exclusive_coin_ids,
            hashed_nonces: HashSet::from([Offer::nonce(coin_ids.clone())]),
            puzzle_hashes: coin_spends
                .iter()
                .map(|spend| (spend.coin.coin_id(), spend.coin.puzzle_hash))
                .collect(),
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

                if let Condition::AggSigMe(condition) = &condition {
                    insisted
                        .hashed_nonces
                        .insert(reserved_offer_nonce(condition.public_key));
                }
            }

            if coin_ids.contains(&coin.coin_id()) {
                insisted.nfts.extend(parse_nft(spend)?);
                insisted.spent_option_ids.extend(parse_option_id(spend)?);
            }

            for output in input.outputs {
                match output.kind {
                    ChildKind::VaultReserved {
                        fixed_conditions, ..
                    } => insisted
                        .reserved_announcements
                        .extend(asserted_announcements(&fixed_conditions)?),
                    ChildKind::PartialOffer {
                        maker_puzzle_hash,
                        requested_asset,
                        ..
                    } => insisted.partial_offers.push(PartialOfferPayee::new(
                        requested_asset,
                        maker_puzzle_hash,
                        Some(PartialOfferCoins {
                            parent_coin_id: output.coin.parent_coin_info,
                            puzzle_hash: output.coin.puzzle_hash,
                        }),
                    )),
                    // One that the vault uses right away can't be exercised by anyone else.
                    ChildKind::Option { info, .. } => {
                        if !insisted.exclusive_coin_ids.contains(&output.coin.coin_id()) {
                            insisted.option_ids.insert(info.launcher_id);
                        }
                    }
                    ChildKind::Unknown
                    | ChildKind::Launcher
                    | ChildKind::Clawback { .. }
                    | ChildKind::ClawbackV1 { .. }
                    | ChildKind::Cat { .. }
                    | ChildKind::Did { .. }
                    | ChildKind::Nft { .. } => {}
                }
            }
        }

        insisted.announcements = &insisted.announcements - &made;
        insisted.reserved_announcements =
            &(&insisted.reserved_announcements - &made) - &insisted.announcements;
        insisted
            .announcements
            .extend(&insisted.reserved_announcements);

        for spend in coin_spends {
            insisted.add_payments(parse_payments(spend)?.iter());
        }

        Ok(insisted)
    }

    /// Adds what's known about the payments, which is only used for those that it insists on.
    fn add_payments<'a>(&mut self, payments: impl IntoIterator<Item = &'a InsistedPayment>) {
        for payment in payments {
            if self.announcements.contains(&payment.announcement)
                && !self
                    .payments
                    .iter()
                    .any(|known| known.announcement == payment.announcement)
            {
                self.nfts.extend(payment.nft);
                self.payments.push(payment.clone());
            }
        }
    }

    /// Forgets about the offers and options that it makes. They're kept track of by themselves once it
    /// happened.
    fn forget_offers(&mut self) {
        for announcement in self.reserved_announcements.drain() {
            self.announcements.remove(&announcement);
        }

        self.payments
            .retain(|payment| self.announcements.contains(&payment.announcement));
        self.partial_offers.clear();
        self.option_ids.clear();
    }

    /// Whether any of the payments could also fill a partial offer.
    fn could_fill(&self, partial_offers: &[PartialOfferPayee]) -> bool {
        self.payments
            .iter()
            .filter(|payment| !self.hashed_nonces.contains(&payment.nonce))
            .any(|payment| {
                let nonce_puzzle_hash = self.puzzle_hashes.get(&payment.nonce).copied();

                partial_offers.iter().any(|offer| {
                    offer.settlement_puzzle_hash == payment.settlement_puzzle_hash
                        && payment
                            .recipients
                            .iter()
                            .any(|&(puzzle_hash, _)| puzzle_hash == offer.maker_puzzle_hash)
                        && offer.could_have_nonce(payment.nonce, nonce_puzzle_hash)
                })
            })
    }

    /// Whether any of the payments could also be the strike price of an option, unless this is what
    /// exercises it.
    fn could_exercise(&self, option_ids: &HashSet<Bytes32>) -> bool {
        self.payments.iter().any(|payment| {
            let is_exercised = self.spent_option_ids.contains(&payment.nonce)
                && !self.option_ids.contains(&payment.nonce);

            option_ids.contains(&payment.nonce) && !is_exercised
        })
    }

    /// Whether one payment could be enough for several things that it does itself.
    fn repeats_itself(&self) -> bool {
        self.could_fill(&self.partial_offers)
            || self.could_exercise(&self.option_ids)
            || self
                .partial_offers
                .iter()
                .array_combinations()
                .any(|[first, second]| first.is_twin(second))
    }
}

/// Whether a coin is at the vault's own address, and nobody else can spend it. Then it's spent with
/// what one transaction approves, and any other that needs it can't happen.
fn is_exclusive(launcher_id: Bytes32, spend: &CoinSpend) -> Result<bool, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);
    let solution = spend.solution.to_clvm(&mut allocator)?;

    if spend.coin.puzzle_hash != puzzle.curried_puzzle_hash().into() {
        return Ok(false);
    }

    let is_revocable = Cat::parse(&allocator, spend.coin, puzzle, solution)?
        .is_some_and(|cat| cat.cat.info.hidden_puzzle_hash.is_some());

    let Some((puzzle, solution)) = p2_spend(&allocator, spend.coin, puzzle, solution)? else {
        return Ok(false);
    };

    let is_at_address = parse_vault_address(&allocator, puzzle)
        .is_some_and(|address| address.launcher_id == launcher_id);

    if !is_at_address || is_revocable {
        return Ok(false);
    }

    // What a token's own rules do can depend on more than what the vault approves.
    let output = run_puzzle(&mut allocator, puzzle.ptr(), solution)?;
    let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;
    Ok(!conditions.iter().any(Condition::is_run_cat_tail))
}

/// The nonce of what a reserved offer asks for, which is made from a key that's made up for one of
/// its coins. Its coins aren't known yet when it's needed, and this can't be the ID of another coin.
pub(crate) fn reserved_offer_nonce(public_key: PublicKey) -> Bytes32 {
    public_key.to_bytes().tree_hash().into()
}

fn parse_conditions(conditions: &Program) -> Result<Vec<Condition>, WalletError> {
    let mut allocator = Allocator::new();
    let conditions = conditions.to_clvm(&mut allocator)?;
    Ok(Vec::from_clvm(&allocator, conditions)?)
}

/// The announcements that a list of conditions needs.
fn asserted_announcements(conditions: &Program) -> Result<Vec<Announcement>, WalletError> {
    Ok(parse_conditions(conditions)?
        .iter()
        .filter_map(Announcement::asserted)
        .collect())
}

/// When the first of a list of conditions expires.
fn expires_at(conditions: &Program) -> Result<Option<u64>, WalletError> {
    Ok(parse_conditions(conditions)?
        .iter()
        .filter_map(|condition| match condition {
            Condition::AssertBeforeSecondsAbsolute(condition) => Some(condition.seconds),
            _ => None,
        })
        .min())
}

/// The payments of a spend. Others can add any kind of spend to a transaction, so one that can't be
/// understood only means that it doesn't have any.
pub(crate) fn parse_payments(spend: &CoinSpend) -> Result<Vec<InsistedPayment>, WalletError> {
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
        .map(|payment| {
            let hash = tree_hash_notarized_payment(&allocator, &payment);
            let assertion = payment_assertion(spend.coin.puzzle_hash, hash);

            InsistedPayment {
                announcement: Announcement::Puzzle(assertion.announcement_id),
                settlement_puzzle_hash: spend.coin.puzzle_hash,
                // Only an odd amount is the NFT itself.
                nft: nft.filter(|_| {
                    payment
                        .payments
                        .iter()
                        .any(|payment| payment.amount % 2 == 1)
                }),
                nonce: payment.nonce,
                recipients: payment
                    .payments
                    .iter()
                    .map(|payment| (payment.puzzle_hash, payment.amount))
                    .collect(),
            }
        })
        .collect())
}

/// The NFT that a spend is of. What an offer asks for could come with another coin's puzzle.
fn parse_nft(spend: &CoinSpend) -> Result<Option<Royalty>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);

    if spend.coin.puzzle_hash != puzzle.curried_puzzle_hash().into() {
        return Ok(None);
    }

    Ok(NftInfo::parse(&allocator, puzzle)
        .ok()
        .flatten()
        .map(|(info, _)| Royalty {
            launcher_id: info.launcher_id,
            puzzle_hash: info.royalty_puzzle_hash,
        }))
}

/// The option that a spend is of.
fn parse_option_id(spend: &CoinSpend) -> Result<Option<Bytes32>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);

    if spend.coin.puzzle_hash != puzzle.curried_puzzle_hash().into() {
        return Ok(None);
    }

    Ok(OptionInfo::parse(&allocator, puzzle)
        .ok()
        .flatten()
        .map(|(info, _)| info.launcher_id))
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
    ///
    /// If this reserves coins for an offer, only `offer` says what that asks for.
    pub async fn ensure_insists_on_new(
        &self,
        coin_spends: &[CoinSpend],
        offer: &[CoinSpend],
    ) -> Result<(), WalletError> {
        let launcher_id = self.launcher_id()?;
        let mut insisted = Insisted::find(launcher_id, coin_spends)?;

        for spend in offer {
            insisted.add_payments(&parse_payments(spend)?);
        }

        if insisted.announcements.is_empty()
            && insisted.partial_offers.is_empty()
            && insisted.option_ids.is_empty()
        {
            return Ok(());
        }

        if insisted.repeats_itself() {
            return Err(VaultSafetyError::RepeatedPayment.into());
        }

        let nft_ids = self.received_nft_ids(&insisted).await?;
        let royalties = self.paid_royalties(&insisted).await?;
        let reserved_coin_ids = self.exclusive_reserved_coin_ids().await?;

        for other in self.insisted_already(launcher_id).await? {
            // If they need the same coin, only one of them can happen. But if somebody else can spend
            // it too, they could do that in a way which is fine with both.
            if !insisted
                .exclusive_coin_ids
                .is_disjoint(&other.exclusive_coin_ids)
                || insisted
                    .coin_ids
                    .intersection(&other.coin_ids)
                    .any(|coin_id| reserved_coin_ids.contains(coin_id))
            {
                continue;
            }

            // The same goes for two payments of the same NFT, which have the same royalties if the
            // price is the same. But if it's the same payment, it counts for both. The vault could
            // sell the NFT in between, but it still pays as much as it meant to for each then.
            let same_nft_ids = &nft_ids & &self.received_nft_ids(&other).await?;
            let is_repeated = insisted
                .announcements
                .intersection(&other.announcements)
                .any(|announcement| {
                    !royalties
                        .get(announcement)
                        .is_some_and(|nft_id| same_nft_ids.contains(nft_id))
                });

            if is_repeated
                || insisted.could_exercise(&other.option_ids)
                || other.could_exercise(&insisted.option_ids)
                || insisted.could_fill(&other.partial_offers)
                || other.could_fill(&insisted.partial_offers)
            {
                return Err(VaultSafetyError::RepeatedPayment.into());
            }
        }

        Ok(())
    }

    /// The coins that the vault has reserved for offers. They can only be used for one, or be taken
    /// back, unless whoever issued the token can take them.
    async fn exclusive_reserved_coin_ids(&self) -> Result<HashSet<Bytes32>, WalletError> {
        let mut coin_ids = HashSet::new();

        for (coin_id, conditions) in self.db.vault_reserved_conditions_by_coin(None).await? {
            let is_revocable = match self.db.coin_kind(coin_id).await? {
                Some(CoinKind::Cat) => self
                    .db
                    .cat_coin(coin_id)
                    .await?
                    .is_none_or(|cat| cat.info.hidden_puzzle_hash.is_some()),
                Some(_) => false,
                None => true,
            };

            let receives_messages = parse_conditions(&conditions)?
                .iter()
                .any(Condition::is_receive_message);

            if !is_revocable && !receives_messages {
                coin_ids.insert(coin_id);
            }
        }

        Ok(coin_ids)
    }

    /// Everything that the vault signed or made, and that can still happen. That includes what
    /// happened so recently that a reorg could make it happen again, in the same block as this.
    async fn insisted_already(&self, launcher_id: Bytes32) -> Result<Vec<Insisted>, WalletError> {
        let status = self.vault_status().await?;
        let final_height = self
            .db
            .latest_peak()
            .await?
            .and_then(|(height, _)| height.checked_sub(VAULT_FINAL_BLOCKS));
        let reserved = self
            .db
            .vault_reserved_conditions_by_coin(Some(final_height))
            .await?;
        let mut coin_spends: Vec<(Vec<CoinSpend>, bool)> = self
            .db
            .vault_transactions()
            .await?
            .into_iter()
            .map(|transaction| (transaction.spend_bundle.coin_spends, false))
            .collect();

        // The transaction that reserves an offer's coins doesn't say what it asks for, and neither do
        // the coins.
        let mut payments = Vec::new();

        for row in self.db.offers(None).await? {
            // It's marked as expired as soon as this device's clock says so.
            let is_over = match (row.status, row.expiration_timestamp) {
                (OfferStatus::Completed | OfferStatus::Expired, Some(expires_at)) => {
                    self.is_over(expires_at).await?
                }
                _ => false,
            };

            if is_over {
                continue;
            }

            let offer = decode_offer(&row.encoded_offer)?.coin_spends;

            for spend in offer.iter().filter(|spend| is_placeholder_spend(spend)) {
                payments.extend(parse_payments(spend)?);
            }

            coin_spends.push((offer, row.status == OfferStatus::Cancelled));
        }

        let mut already = Vec::new();
        let mut hashed_nonces = HashSet::new();

        for (coin_spends, is_cancelled) in coin_spends {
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

            let mut insisted = Insisted::find(launcher_id, &coin_spends)?;
            insisted.add_payments(&payments);
            hashed_nonces.extend(&insisted.hashed_nonces);

            if vault_spend.is_none() {
                // Others could add anything to an offer before it's imported.
                insisted
                    .coin_ids
                    .retain(|coin_id| reserved.contains_key(coin_id));
            }

            let coin_ids: Vec<Bytes32> = insisted.coin_ids.iter().copied().collect();
            let spent_heights: Vec<u32> = self
                .db
                .coin_heights_by_ids(&coin_ids)
                .await?
                .values()
                .filter_map(|heights| heights.spent_height)
                .collect();

            if !spent_heights.is_empty() {
                if is_cancelled
                    || spent_heights
                        .iter()
                        .any(|&height| final_height.is_some_and(|last| height <= last))
                {
                    continue;
                }

                insisted.forget_offers();
            }

            already.push(insisted);
        }

        // The coins are enough to take an offer. It might not be saved here, or only as a part of
        // something that others made up, so they always count by themselves.
        for (coin_id, fixed_conditions) in self.db.vault_reserved_conditions_by_coin(None).await? {
            if let Some(expires_at) = expires_at(&fixed_conditions)?
                && self.is_over(expires_at).await?
            {
                continue;
            }

            let mut insisted = Insisted {
                announcements: asserted_announcements(&fixed_conditions)?
                    .into_iter()
                    .collect(),
                coin_ids: HashSet::from([coin_id]),
                hashed_nonces: hashed_nonces.clone(),
                ..Default::default()
            };
            insisted.add_payments(&payments);
            already.push(insisted);
        }

        let origins = self.db.partial_offer_origins().await?;
        let just_completed = self.db.partial_offers_completed_after(final_height).await?;
        let mut partial_offers = Vec::new();

        for row in self.db.partial_offers(None).await? {
            let origin = origins.get(&row.offer_id);

            // Anyone can make an offer that pays the vault, but only they lose something with it.
            if (row.coin_id.is_none() && !just_completed.contains(&row.offer_id))
                || (row.info.is_none() && !origin.is_some_and(|origin| origin.is_own_parent))
            {
                continue;
            }

            if let Some(expires_at) = row.info.and_then(|info| info.expiration)
                && self.is_over(expires_at).await?
            {
                continue;
            }

            partial_offers.push(PartialOfferPayee::new(
                row.requested_asset,
                row.maker_puzzle_hash,
                origin
                    .zip(row.info)
                    .map(|(origin, info)| PartialOfferCoins {
                        parent_coin_id: origin.parent_coin_id,
                        puzzle_hash: row.offered_asset.puzzle_hash(info.p2_puzzle_hash()),
                    }),
            ));
        }

        let mut option_ids = HashSet::new();

        for (option_id, expires_at) in self.db.exercisable_options(final_height).await? {
            if !self.is_over(expires_at).await? {
                option_ids.insert(option_id);
            }
        }

        already.push(Insisted {
            partial_offers,
            option_ids,
            ..Default::default()
        });

        Ok(already)
    }

    /// Whether something expired so long ago that it can't happen anymore.
    async fn is_over(&self, expires_at: u64) -> Result<bool, WalletError> {
        let Some(chain_timestamp) = self.db.chain_timestamp().await? else {
            return Ok(false);
        };

        // A peer could make up the time of a block, and this device's clock could be ahead.
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        Ok(now.min(chain_timestamp) >= expires_at.saturating_add(EXPIRY_MARGIN))
    }

    /// The payments that are only for the royalties of an NFT, and which one that is. What the vault
    /// gets itself always counts, even if it made the NFT.
    async fn paid_royalties(
        &self,
        insisted: &Insisted,
    ) -> Result<HashMap<Announcement, Bytes32>, WalletError> {
        let mut royalties = HashMap::new();

        'payments: for payment in &insisted.payments {
            for &(puzzle_hash, _) in &payment.recipients {
                let is_royalty = insisted.nfts.contains(&Royalty {
                    launcher_id: payment.nonce,
                    puzzle_hash,
                });

                if !is_royalty || self.db.is_custody_p2_puzzle_hash(puzzle_hash).await? {
                    continue 'payments;
                }
            }

            royalties.insert(payment.announcement, payment.nonce);
        }

        Ok(royalties)
    }

    /// The NFTs that the vault insists on getting. It can't get one twice in the same block, unless it
    /// gives it away in between.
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
