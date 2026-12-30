#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{
    chia::puzzle_types::{nft::NftIntermediateLauncherArgs, offer::SettlementPaymentsSolution},
    clvm_traits::match_quote,
    driver::spend_bundle_conditions,
    prelude::*,
    puzzles::{
        NFT_INTERMEDIATE_LAUNCHER_HASH, P2_1_OF_N_HASH, SETTLEMENT_PAYMENT_HASH,
        SINGLETON_LAUNCHER_HASH,
    },
    types::{MAINNET_CONSTANTS, announcement_id, payment_assertion, tree_hash_notarized_payment},
};
use indexmap::IndexMap;
use itertools::Itertools;

use crate::{
    CoinKind, SignedCoins, Transaction, TransactionInput, TransactionOutput, Wallet, WalletError,
    has_canonical_conditions, is_placeholder_spend, p2_spend, run_conditions, runs_custom_program,
};

/// What a transaction that Sage didn't make does, once the wallet signs it.
#[derive(Debug, Clone)]
pub struct RequestedTransaction {
    /// Everything that's certain to happen.
    pub certain: Transaction,
    /// The spends that seem to pay the wallet even though what it signs doesn't insist on it, with
    /// only those payments. They have nothing to do with the fee.
    pub unguaranteed: Vec<TransactionInput>,
    /// What the wallet signs away without it being certain where that goes, or that it's a part of
    /// the fee.
    pub unaccounted: Vec<Unaccounted>,
    /// The spends of what the wallet's options hold, if it exercises them. They aren't its own, but
    /// it gives up the options for what's in them.
    pub exercised: Vec<TransactionInput>,
    /// The coins that the wallet signs away, or gets from its options, without it being known what they
    /// are. The XCH in them might not be all that they're worth. If a signature isn't tied to
    /// the coin's ID, the coin is here no matter what it is.
    pub unidentified: Vec<Coin>,
}

/// What's certain to happen in a transaction that Sage didn't make.
#[derive(Debug, Clone)]
struct CertainTransaction {
    transaction: Transaction,
    /// The coins that the wallet insists on even though they aren't included, because they come from
    /// a settlement coin that anyone can take the rest of.
    omitted_coin_ids: HashSet<Bytes32>,
    exercised: Vec<TransactionInput>,
    /// The XCH from exercised options that isn't shown as going anywhere, and isn't in the fee.
    left_in_options: u64,
}

/// A part of what the wallet's coins, or the options that it exercises, hold that isn't accounted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unaccounted {
    Xch(u64),
    /// Some of a token, or a whole NFT, DID, or option. It's the asset of the coin with this ID.
    Asset {
        coin_id: Bytes32,
        amount: u64,
    },
}

impl Wallet {
    /// Splits a transaction that Sage didn't make into what's certain to happen, and what else it
    /// says that this wallet receives.
    pub async fn requested_transaction(
        &self,
        coin_spends: Vec<CoinSpend>,
        signed: &SignedCoins,
    ) -> Result<RequestedTransaction, WalletError> {
        let CertainTransaction {
            transaction: mut certain,
            omitted_coin_ids: mut guaranteed,
            exercised,
            left_in_options,
        } = self
            .certain_transaction(coin_spends.clone(), signed)
            .await?;

        // If the wallet doesn't sign anything, it doesn't insist on anything either.
        if !signed.is_empty() {
            let outputs = certain.inputs.iter().flat_map(|input| &input.outputs);
            guaranteed.extend(outputs.map(|output| output.coin.coin_id()));
        }
        let spent: HashSet<Bytes32> = coin_spends
            .iter()
            .map(|coin_spend| coin_spend.coin.coin_id())
            .collect();

        let untied: Vec<Coin> = coin_spends
            .iter()
            .map(|coin_spend| coin_spend.coin)
            .filter(|coin| signed.untied.contains(&coin.coin_id()))
            .collect();

        let mut unguaranteed = Vec::new();
        let mut unguaranteed_coin_ids = HashSet::new();
        let mut created_clawbacks = HashSet::new();

        for coin_spend in coin_spends {
            // Spends that can't be read were already left out, or refused.
            let Ok(transaction) = Transaction::from_coin_spends(vec![coin_spend]) else {
                continue;
            };

            for mut input in transaction.inputs {
                let mut payments = Vec::new();

                for output in input.outputs {
                    let coin_id = output.coin.coin_id();

                    if output.kind.clawback_puzzle_hashes().is_some() {
                        created_clawbacks.insert(coin_id);
                    }

                    // The wallet doesn't keep a coin that's spent again.
                    if !guaranteed.contains(&coin_id)
                        && !spent.contains(&coin_id)
                        && self.is_paid_by(&output).await?
                        && unguaranteed_coin_ids.insert(coin_id)
                    {
                        payments.push(output);
                    }
                }

                if !payments.is_empty() {
                    input.outputs = payments;
                    unguaranteed.push(input);
                }
            }
        }

        for input in &mut certain.inputs {
            input
                .outputs
                .retain(|output| !unguaranteed_coin_ids.contains(&output.coin.coin_id()));
        }

        let mut unaccounted =
            find_unaccounted(&certain, &exercised, |coin_id| signed.contains(coin_id));
        let mut xch = left_in_options;

        for input in &certain.inputs {
            let coin = input.coin_spend.coin;

            // Only the XCH at the wallet's own addresses is counted as a part of the fee.
            if signed.open.contains(&coin.coin_id()) {
                xch = xch.saturating_add(held_xch(input) - self.own_xch(input).await?);
            }
        }

        if xch > 0 {
            unaccounted.insert(0, Unaccounted::Xch(xch));
        }

        // The rest have the puzzle of one of the wallet's keys.
        let open = certain
            .inputs
            .iter()
            .filter(|input| signed.open.contains(&input.coin_spend.coin.coin_id()));
        let unidentified = self
            .find_unidentified(open, &exercised, &created_clawbacks)
            .await?;
        // These signatures don't say which coin they're for.
        let unidentified = untied.into_iter().chain(unidentified).unique().collect();

        Ok(RequestedTransaction {
            certain,
            unguaranteed,
            unaccounted,
            exercised,
            unidentified,
        })
    }

    /// Finds which of the coins that the wallet gives away, and of those that its options hold, could be
    /// anything. A known asset has a puzzle around it that says so, and the wallet's XCH has a puzzle
    /// that it has saved.
    async fn find_unidentified(
        &self,
        given: impl Iterator<Item = &TransactionInput>,
        exercised: &[TransactionInput],
        created_clawbacks: &HashSet<Bytes32>,
    ) -> Result<Vec<Coin>, WalletError> {
        let mut unidentified = Vec::new();

        for input in given {
            let coin = input.coin_spend.coin;

            if matches!(input.kind, CoinKind::Unknown)
                && !self.db.is_p2_puzzle_hash(coin.puzzle_hash).await?
                && !created_clawbacks.contains(&coin.coin_id())
            {
                unidentified.push(coin);
            }
        }

        for input in exercised {
            if !holds_known_asset(input)? {
                unidentified.push(input.coin_spend.coin);
            }
        }

        Ok(unidentified)
    }

    /// Whether an output is meant for this wallet, even if somebody else can still take it back.
    async fn is_paid_by(&self, output: &TransactionOutput) -> Result<bool, WalletError> {
        let puzzle_hash = output
            .kind
            .receiver_custody_p2_puzzle_hash()
            .unwrap_or(output.coin.puzzle_hash);
        Ok(self.db.is_custody_p2_puzzle_hash(puzzle_hash).await?)
    }

    /// What's certain to happen in a transaction that Sage didn't make, once the wallet signs it.
    ///
    /// The wallet only decides what its own coins do. Its signatures are added together, so either
    /// all of those coins are spent in the way that it signed, or none of them are. Whoever has the
    /// transaction can leave out or change any other spend, unless what the wallet signs insists on
    /// it. So those spends aren't included, and neither is what becomes of the coins that they would
    /// have spent.
    ///
    /// If the wallet doesn't sign anything, it has nothing to lose, so everything is included.
    /// Otherwise, spends of others that can't be read are left out as well.
    async fn certain_transaction(
        &self,
        coin_spends: Vec<CoinSpend>,
        signed: &SignedCoins,
    ) -> Result<CertainTransaction, WalletError> {
        if signed.is_empty() {
            return Ok(CertainTransaction {
                transaction: Transaction::from_coin_spends(coin_spends)?,
                omitted_coin_ids: HashSet::new(),
                exercised: Vec::new(),
                left_in_options: 0,
            });
        }

        let transaction = Transaction::from_coin_spends(
            coin_spends
                .into_iter()
                .filter(|coin_spend| {
                    signed.contains(&coin_spend.coin.coin_id())
                        || Transaction::from_coin_spends(vec![coin_spend.clone()]).is_ok()
                })
                .collect(),
        )?;

        let exercised = find_exercised(&transaction, |coin_id| signed.contains(coin_id));
        // What an option holds is all paid to these.
        let paid_by_options: HashSet<Bytes32> = exercised
            .iter()
            .flat_map(|input| &input.outputs)
            .map(|output| output.coin.coin_id())
            .collect();
        let mut left_in_options: i128 = exercised
            .iter()
            .map(|input| i128::from(held_xch(input)))
            .sum();

        let inputs = transaction
            .inputs
            .into_iter()
            .map(OpenedInput::new)
            .collect::<Result<Vec<_>, _>>()?;
        let certain = CertainSpends::find(&inputs, signed);
        let is_custody = |coin_id: &Bytes32| {
            certain.own_coin_ids.contains(coin_id) || signed.shared.contains(coin_id)
        };
        // The coins that come from ones that only the wallet can spend, so no other transaction can
        // have them.
        let unique_coin_ids = derived_coin_ids(&inputs, |input| {
            certain.own_coin_ids.contains(&input.coin_id())
        });
        // The coins that come from any of the wallet's own ones. Their value is shown as leaving those.
        let own_derived_coin_ids = derived_coin_ids(&inputs, |input| is_custody(&input.coin_id()));
        // If the payments of a coin are more than it has, that could be what the wallet's coins leave.
        // Others can make up spends like this, so the wallet's own coins can't be left out for it.
        let derived_coin_ids = derived_coin_ids(&inputs, |input| {
            is_custody(&input.coin_id()) || input.pays_more()
        });

        let others_fee: u64 = inputs
            .iter()
            .filter(|input| {
                let coin_id = input.coin_id();
                !signed.contains(&coin_id) && !certain.own_coin_ids.contains(&coin_id)
            })
            .map(|input| input.reserved_fee)
            .sum();

        // Making a payment once is enough, no matter how many times it's asked for.
        let mut payments = certain.asserted;
        let mut omitted: HashMap<Announcement, Vec<Bytes32>> = HashMap::new();
        let mut declared_fee = 0;
        let mut left_over = 0i128;
        let mut certain_inputs = Vec::new();

        for OpenedInput {
            mut input,
            notarized_payments,
            reserved_fee,
            ..
        } in inputs
        {
            let coin = input.coin_spend.coin;
            let coin_id = coin.coin_id();
            let is_own = signed.contains(&coin_id) || certain.own_coin_ids.contains(&coin_id);
            let is_derived = derived_coin_ids.contains(&coin_id);
            let is_open = signed.open.contains(&coin_id);
            // What the coin adds to the fee, if it isn't used by outputs that aren't shown.
            let mut unused = 0;

            if certain.coin_ids.contains(&coin_id) || signed.shared.contains(&coin_id) {
                unused = i128::from(coin.amount) - created_amount(&input.outputs);

                // Whoever else can spend a shared coin could leave out its fee.
                if certain.own_coin_ids.contains(&coin_id) {
                    declared_fee += reserved_fee;
                }

                // The same spend of somebody else's coin could count for another transaction too.
                if !is_custody(&coin_id) && !unique_coin_ids.contains(&coin_id) {
                    input.outputs.clear();
                }
            } else if is_open {
                // The coin is given away, but it isn't certain what for.
                if own_derived_coin_ids.contains(&coin_id) {
                    continue;
                }

                // The wallet's own XCH isn't shown as going anywhere, so it has to be a part of the fee.
                left_over += i128::from(self.own_xch(&input).await?);
                input.outputs.clear();
            } else {
                let mut paid = HashSet::new();
                let mut bound: HashMap<Announcement, Vec<Bytes32>> = HashMap::new();
                let mut outputs = Vec::new();

                for payment in notarized_payments {
                    let is_bound = certain.nonces.contains(&payment.nonce);
                    let is_strike = certain.option_ids.contains(&payment.nonce);

                    if !payments.contains(&payment.announcement)
                        || !paid.insert(payment.announcement)
                    {
                        continue;
                    }

                    for (puzzle_hash, amount) in payment.recipients {
                        let Some(index) = input
                            .outputs
                            .iter()
                            .position(|output| pays(output, puzzle_hash, amount))
                        else {
                            continue;
                        };
                        let mut output = input.outputs.swap_remove(index);
                        output.is_shared = !is_bound && !is_strike;

                        if is_bound {
                            let coin_ids = bound.entry(payment.announcement).or_default();
                            coin_ids.push(output.coin.coin_id());
                        }

                        // Whoever made an option is owed the strike payment for what's in it. If the
                        // wallet exercises its own and uses that payment again, it doesn't lose it.
                        let is_used = is_strike && is_custody(&output.coin.coin_id());
                        if is_bound || is_used || !self.is_receiving(&output).await? {
                            outputs.push(output);
                        }
                    }
                }

                // Whoever gets these doesn't keep them, even if that's the wallet.
                outputs.retain(|output| !signed.open.contains(&output.coin.coin_id()));
                input.outputs = outputs;

                let is_created = is_derived || certain.created_coin_ids.contains(&coin_id);
                let left = i128::from(coin.amount) - created_amount(&input.outputs);

                // Anyone can take whatever isn't paid to somebody from what the wallet sent here.
                if input.outputs.is_empty() || (is_created && left > 0) {
                    for (announcement, coin_ids) in bound {
                        omitted.entry(announcement).or_insert(coin_ids);
                    }
                    continue;
                }

                // Paying more than the coin has uses what others leave, such as the wallet's coins.
                unused = left.min(0);
                payments.retain(|announcement| !paid.contains(announcement));
                omitted.retain(|announcement, _| !paid.contains(announcement));
            }

            input
                .outputs
                .retain(|output| !signed.open.contains(&output.coin.coin_id()));

            let is_shown = is_own || !input.outputs.is_empty();

            // Everything it has is already shown as going to it.
            if is_derived && !is_shown {
                continue;
            }

            // Tokens can't be used for the fee, and neither can placeholders.
            if !is_open
                && !matches!(input.kind, CoinKind::Cat { .. })
                && !is_placeholder_spend(&input.coin_spend)
            {
                let left = i128::from(coin.amount) - created_amount(&input.outputs);

                // The wallet pays for everything that isn't shown of what comes from its coins. Others
                // can only use what it leaves if they create more than they have.
                let left = if is_own || is_derived {
                    left
                } else {
                    unused.max(left.min(0))
                };
                left_over += left;

                // If it pays more than it has, that can come from what another option holds.
                if paid_by_options.contains(&coin_id) && !is_own {
                    left_in_options -= left + created_xch(&input);
                }
            }

            if is_shown {
                certain_inputs.push(input);
            }
        }

        // The wallet doesn't pay for the fees that others declare.
        let actual_fee = transaction
            .actual_fee
            .and_then(|fee| fee.checked_sub(others_fee));

        // Spends that aren't certain can't be relied on to use what the wallet's coins leave.
        let actual_fee = actual_fee.max(u64::try_from(left_over).ok());
        // The fee has what the wallet's coins leave, and what's left of the options can be in it too.
        let left_in_options = left_over + left_in_options - i128::from(actual_fee.unwrap_or(0));

        Ok(CertainTransaction {
            transaction: Transaction {
                // Only this transaction can count on these fees.
                fee: declared_fee,
                actual_fee,
                inputs: certain_inputs,
            },
            omitted_coin_ids: omitted.into_values().flatten().collect(),
            left_in_options: if exercised.is_empty() {
                0
            } else {
                u64::try_from(left_in_options).unwrap_or(0)
            },
            exercised,
        })
    }

    /// The XCH in a coin that this wallet has saved the puzzle of.
    async fn own_xch(&self, input: &TransactionInput) -> Result<u64, WalletError> {
        let p2_puzzle_hash = match &input.kind {
            CoinKind::Unknown => input.coin_spend.coin.puzzle_hash,
            CoinKind::Did { info } => info.p2_puzzle_hash,
            CoinKind::Nft { info, .. } => info.p2_puzzle_hash,
            CoinKind::Option { info } => info.p2_puzzle_hash,
            CoinKind::Cat { .. } | CoinKind::Launcher => return Ok(0),
        };

        Ok(if self.db.is_p2_puzzle_hash(p2_puzzle_hash).await? {
            held_xch(input)
        } else {
            0
        })
    }

    /// Whether any part of an output might be meant for this wallet.
    async fn is_receiving(&self, output: &TransactionOutput) -> Result<bool, WalletError> {
        let mut puzzle_hashes = output.kind.custody_p2_puzzle_hashes();
        puzzle_hashes.extend(output.kind.p2_puzzle_hash());
        puzzle_hashes.extend(output.kind.receiver_custody_p2_puzzle_hash());
        puzzle_hashes.push(output.coin.puzzle_hash);

        for puzzle_hash in puzzle_hashes {
            if self.db.is_custody_p2_puzzle_hash(puzzle_hash).await? {
                return Ok(true);
            }
        }

        Ok(false)
    }
}

/// The XCH in a coin. A singleton needs 1 mojo for itself.
fn held_xch(input: &TransactionInput) -> u64 {
    let amount = input.coin_spend.coin.amount;

    match &input.kind {
        CoinKind::Unknown | CoinKind::Launcher => amount,
        CoinKind::Did { .. } | CoinKind::Nft { .. } | CoinKind::Option { .. } => {
            amount.saturating_sub(1)
        }
        CoinKind::Cat { .. } => 0,
    }
}

/// The XCH that a coin's outputs have. A singleton needs 1 mojo for itself.
fn created_xch(input: &TransactionInput) -> i128 {
    let created = created_amount(&input.outputs);

    match &input.kind {
        CoinKind::Unknown | CoinKind::Launcher => created,
        CoinKind::Did { .. } | CoinKind::Nft { .. } | CoinKind::Option { .. } => {
            created - created % 2
        }
        CoinKind::Cat { .. } => 0,
    }
}

/// Finds the spends of what's in the wallet's own options that end, unless those are its own too.
fn find_exercised(
    transaction: &Transaction,
    is_own: impl Fn(&Bytes32) -> bool,
) -> Vec<TransactionInput> {
    let underlying_coin_ids: HashSet<Bytes32> = transaction
        .inputs
        .iter()
        .filter(|input| is_own(&input.coin_spend.coin.coin_id()))
        .filter_map(ended_option)
        .collect();

    transaction
        .inputs
        .iter()
        .filter(|input| {
            let coin_id = input.coin_spend.coin.coin_id();
            underlying_coin_ids.contains(&coin_id) && !is_own(&coin_id)
        })
        .cloned()
        .collect()
}

/// Whether it's known what this coin of an option holds. If it's XCH, there's nothing around the puzzle
/// that all options use.
fn holds_known_asset(input: &TransactionInput) -> Result<bool, WalletError> {
    if !matches!(input.kind, CoinKind::Unknown) {
        return Ok(true);
    }

    let mut allocator = Allocator::new();
    let puzzle = input.coin_spend.puzzle_reveal.to_clvm(&mut allocator)?;
    Ok(Puzzle::parse(&allocator, puzzle).mod_hash() == P2_1_OF_N_HASH.into())
}

/// The coin with what an option holds, if this uses the option up.
fn ended_option(input: &TransactionInput) -> Option<Bytes32> {
    let CoinKind::Option { info } = &input.kind else {
        return None;
    };
    let is_passed_on = input
        .outputs
        .iter()
        .any(|output| output.coin.amount % 2 == 1);
    (!is_passed_on).then_some(info.underlying_coin_id)
}

/// Finds the tokens, NFTs, DIDs, and options in the wallet's own coins, and in the options that it
/// exercises, that the outputs of those, and of what comes from them, don't have all of. What others
/// spend is theirs to lose.
fn find_unaccounted(
    transaction: &Transaction,
    exercised: &[TransactionInput],
    is_own: impl Fn(&Bytes32) -> bool,
) -> Vec<Unaccounted> {
    let shown: HashSet<Bytes32> = transaction
        .inputs
        .iter()
        .map(|input| input.coin_spend.coin.coin_id())
        .collect();
    let exercised_coin_ids: HashSet<Bytes32> = exercised
        .iter()
        .map(|input| input.coin_spend.coin.coin_id())
        .collect();
    let inputs: Vec<&TransactionInput> = transaction
        .inputs
        .iter()
        .chain(
            exercised
                .iter()
                .filter(|input| !shown.contains(&input.coin_spend.coin.coin_id())),
        )
        .collect();
    let by_coin_id: HashMap<Bytes32, &TransactionInput> = inputs
        .iter()
        .map(|&input| (input.coin_spend.coin.coin_id(), input))
        .collect();
    let mut own = HashSet::new();
    let mut created = HashSet::new();
    let mut remaining: Vec<Bytes32> = by_coin_id
        .keys()
        .copied()
        .filter(|coin_id| is_own(coin_id) || exercised_coin_ids.contains(coin_id))
        .collect();

    while let Some(coin_id) = remaining.pop() {
        if let Some(input) = by_coin_id.get(&coin_id)
            && own.insert(coin_id)
        {
            let coin_ids = input.outputs.iter().map(|output| output.coin.coin_id());
            created.extend(coin_ids.clone());
            remaining.extend(coin_ids);
        }
    }

    // The first coin of each asset, and what's left of all of them.
    let mut left = IndexMap::<Bytes32, (Bytes32, i128)>::new();

    for input in inputs {
        let coin = input.coin_spend.coin;
        let coin_id = coin.coin_id();

        if !own.contains(&coin_id) {
            continue;
        }

        let (asset_id, is_token) = match &input.kind {
            CoinKind::Cat { info } => (info.asset_id, true),
            CoinKind::Did { info } => (info.launcher_id, false),
            CoinKind::Nft { info, .. } => (info.launcher_id, false),
            CoinKind::Option { info } => {
                // It's used up to get what's in it, which counts instead.
                if ended_option(input).is_some_and(|coin_id| by_coin_id.contains_key(&coin_id)) {
                    continue;
                }
                (info.launcher_id, false)
            }
            CoinKind::Unknown | CoinKind::Launcher => continue,
        };
        // A singleton is all or nothing, no matter how much XCH it has.
        let amount = |coin: Coin| {
            i128::from(if is_token {
                coin.amount
            } else {
                coin.amount % 2
            })
        };

        let (_, left) = left.entry(asset_id).or_insert((coin_id, 0));

        if !created.contains(&coin_id) {
            *left += amount(coin);
        }

        // Where the rest goes isn't shown.
        if !shown.contains(&coin_id) {
            continue;
        }

        *left -= input
            .outputs
            .iter()
            .filter(|output| !own.contains(&output.coin.coin_id()))
            .map(|output| amount(output.coin))
            .sum::<i128>();
    }

    left.into_values()
        .filter(|&(_, left)| left > 0)
        .map(|(coin_id, left)| Unaccounted::Asset {
            coin_id,
            amount: u64::try_from(left).unwrap_or(u64::MAX),
        })
        .collect()
}

/// The coins that come from some of the inputs, including through others.
fn derived_coin_ids(
    inputs: &[OpenedInput],
    is_source: impl Fn(&OpenedInput) -> bool,
) -> HashSet<Bytes32> {
    let by_coin_id: HashMap<Bytes32, &OpenedInput> = inputs
        .iter()
        .map(|input| (input.coin_id(), input))
        .collect();
    let mut derived = HashSet::new();
    let mut remaining: Vec<&OpenedInput> = inputs.iter().filter(|input| is_source(input)).collect();

    while let Some(input) = remaining.pop() {
        for coin_id in input.created_coin_ids() {
            if derived.insert(coin_id) {
                remaining.extend(by_coin_id.get(&coin_id).copied());
            }
        }
    }

    derived
}

fn created_amount(outputs: &[TransactionOutput]) -> i128 {
    outputs
        .iter()
        .map(|output| i128::from(output.coin.amount))
        .sum()
}

/// Whether this is what a settlement coin creates for a payment.
fn pays(output: &TransactionOutput, puzzle_hash: Bytes32, amount: u64) -> bool {
    let p2_puzzle_hash = output
        .kind
        .p2_puzzle_hash()
        .unwrap_or(output.coin.puzzle_hash);
    output.coin.amount == amount && p2_puzzle_hash == puzzle_hash
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Announcement {
    Coin(Bytes32),
    Puzzle(Bytes32),
}

impl Announcement {
    /// The announcement that a coin makes with this condition.
    fn made(coin: Coin, condition: &Condition) -> Option<Self> {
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
    fn asserted(condition: &Condition) -> Option<Self> {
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

/// The spends that can only do what they're shown to do, and what they insist on.
#[derive(Debug, Default, Clone)]
struct CertainSpends {
    coin_ids: HashSet<Bytes32>,
    /// The ones that are the wallet's, or that come from those.
    own_coin_ids: HashSet<Bytes32>,
    /// The coins that they create.
    created_coin_ids: HashSet<Bytes32>,
    /// The announcements that have to be made if the wallet's coins are spent.
    asserted: HashSet<Announcement>,
    /// The nonces that only this transaction can use, since they're made from coins that it spends.
    /// Payments with any other nonce could belong to another transaction as well.
    nonces: HashSet<Bytes32>,
    /// The wallet's options that are exercised, which are the nonces of what's paid to exercise them.
    option_ids: HashSet<Bytes32>,
}

impl CertainSpends {
    fn find(inputs: &[OpenedInput], signed: &SignedCoins) -> Self {
        let by_coin_id: HashMap<Bytes32, &OpenedInput> = inputs
            .iter()
            .map(|input| (input.coin_id(), input))
            .collect();

        let announced: HashMap<Announcement, &OpenedInput> = inputs
            .iter()
            .filter(|input| input.is_fixed || input.is_launcher)
            .flat_map(|input| {
                input
                    .announcements
                    .iter()
                    .map(move |&announcement| (announcement, input))
            })
            .collect();

        let mut certain = Self::default();
        let mut needed: Vec<&OpenedInput> = inputs
            .iter()
            .filter(|input| signed.fixed.contains(&input.coin_id()))
            .collect();
        // These could still be left out, but they can always happen later in that case.
        let mut possible = Vec::new();

        while let Some((input, is_needed)) = needed
            .pop()
            .map(|input| (input, true))
            .or_else(|| possible.pop().map(|input| (input, false)))
        {
            if !certain.coin_ids.insert(input.coin_id()) {
                continue;
            }

            certain.created_coin_ids.extend(input.created_coin_ids());
            possible.extend(
                input
                    .created_coin_ids()
                    .filter_map(|coin_id| by_coin_id.get(&coin_id).copied())
                    .filter(|child| child.stands_alone && !signed.contains(&child.coin_id())),
            );

            if !is_needed {
                continue;
            }

            certain.asserted.extend(&input.assertions);

            let asserted = input
                .assertions
                .iter()
                .filter_map(|announcement| announced.get(announcement).copied());
            // It isn't enough for a launcher to be spent, since that could be done in another way.
            let concurrent = input
                .concurrent_coin_ids
                .iter()
                .filter_map(|coin_id| by_coin_id.get(coin_id).copied())
                .filter(|input| input.is_fixed);
            needed.extend(
                asserted
                    .chain(concurrent)
                    .filter(|input| !signed.contains(&input.coin_id())),
            );
        }

        let mut own: Vec<&OpenedInput> = inputs
            .iter()
            .filter(|input| signed.fixed.contains(&input.coin_id()))
            .collect();

        while let Some(input) = own.pop() {
            if certain.own_coin_ids.insert(input.coin_id()) {
                own.extend(
                    input
                        .created_coin_ids()
                        .filter(|coin_id| certain.coin_ids.contains(coin_id))
                        .filter_map(|coin_id| by_coin_id.get(&coin_id).copied()),
                );
            }
        }

        // The signed coins that were there before the transaction.
        let created_coin_ids: HashSet<Bytes32> = inputs
            .iter()
            .flat_map(OpenedInput::created_coin_ids)
            .collect();
        let existing = || {
            inputs.iter().filter(|input| {
                let coin_id = input.coin_id();
                signed.contains(&coin_id) && !created_coin_ids.contains(&coin_id)
            })
        };
        // Some wallets choose coins for the fee afterwards, so those aren't a part of the nonce.
        let assets = existing().filter(|input| !matches!(input.input.kind, CoinKind::Unknown));

        for coin_ids in [
            existing().map(OpenedInput::coin_id).collect::<Vec<_>>(),
            assets.map(OpenedInput::coin_id).collect(),
        ] {
            // Any transaction with this nonce has to spend a coin that can only be spent once, which
            // others could do for the rest of the signed coins.
            if coin_ids
                .iter()
                .any(|coin_id| signed.fixed.contains(coin_id))
            {
                certain.nonces.insert(Offer::nonce(coin_ids));
            }
        }

        for input in inputs {
            let coin_id = input.coin_id();

            if !signed.fixed.contains(&coin_id) {
                continue;
            }

            certain
                .nonces
                .extend([coin_id, Offer::nonce(vec![coin_id])]);

            // An option only ends once, but it could be moved by any number of transactions.
            if let CoinKind::Option { info } = &input.input.kind
                && input
                    .input
                    .outputs
                    .iter()
                    .all(|output| output.coin.amount % 2 == 0)
            {
                certain.option_ids.insert(info.launcher_id);
            }

            // The wallet's own coins could be spent by another transaction, but these can't be.
            let settlement_coins = input.input.outputs.iter().filter(|output| {
                let puzzle_hash = output.kind.p2_puzzle_hash();
                puzzle_hash.unwrap_or(output.coin.puzzle_hash) == SETTLEMENT_PAYMENT_HASH.into()
            });
            certain
                .nonces
                .extend(settlement_coins.map(|output| output.coin.coin_id()));
        }

        certain
    }
}

#[derive(Debug, Clone)]
struct CertainPayment {
    announcement: Announcement,
    nonce: Bytes32,
    recipients: Vec<(Bytes32, u64)>,
}

/// A spend, and what decides whether it's certain.
#[derive(Debug, Clone)]
struct OpenedInput {
    input: TransactionInput,
    /// What it pays, if it's a settlement coin.
    notarized_payments: Vec<CertainPayment>,
    /// The sum of its `RESERVE_FEE` conditions.
    reserved_fee: u64,
    /// Whether its puzzle ignores the solution, so it always does the same thing.
    is_fixed: bool,
    /// Whether it's a singleton launcher, whose announcement says everything about what it does.
    is_launcher: bool,
    /// Whether it's fixed and doesn't need anything else, so it can happen at any time.
    stands_alone: bool,
    /// The announcements that only this spend can make.
    announcements: Vec<Announcement>,
    assertions: Vec<Announcement>,
    concurrent_coin_ids: Vec<Bytes32>,
}

impl OpenedInput {
    fn new(input: TransactionInput) -> Result<Self, WalletError> {
        let spend = &input.coin_spend;
        let coin = spend.coin;
        let mut allocator = Allocator::new();
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle);
        let solution = spend.solution.to_clvm(&mut allocator)?;

        // Somebody else made this, so it could look like something that it isn't.
        let p2_spend = p2_spend(&allocator, coin, puzzle, solution).ok().flatten();
        // Another owner, such as a CAT issuer, can announce without running settlement.
        let notarized_payments = if input.kind.has_other_owner() {
            Vec::new()
        } else {
            parse_payments(&allocator, spend, puzzle, p2_spend)
        };

        let is_real = !is_placeholder_spend(spend);
        let mut is_fixed = is_real
            && (is_intermediate_launcher(&allocator, puzzle)
                || (!input.kind.has_other_owner()
                    && p2_spend.is_some_and(|(puzzle, _)| {
                        <match_quote!(NodePtr)>::from_clvm(&allocator, puzzle.ptr()).is_ok()
                    })));

        let conditions = run_conditions(&spend.puzzle_reveal, &spend.solution)?;
        let reserved_fee = conditions
            .iter()
            .filter_map(|condition| condition.as_reserve_fee())
            .map(|condition| condition.amount)
            .sum();

        // Another coin with the same puzzle could make a puzzle announcement. Only the same NFT can have
        // an NFT's puzzle, which needs its first coin to be spent.
        let mut announcements = Vec::new();
        if is_fixed
            && matches!(&input.kind, CoinKind::Nft { info, .. }
                if info.launcher_id == coin.parent_coin_info)
        {
            announcements.extend(
                conditions
                    .iter()
                    .filter_map(|condition| Announcement::made(coin, condition))
                    .filter(|announcement| matches!(announcement, Announcement::Puzzle(_))),
            );
        }

        let mut assertions = Vec::new();
        let mut concurrent_coin_ids = Vec::new();

        if let Some((puzzle, solution)) = p2_spend
            && let Ok(output) = run_puzzle(&mut allocator, puzzle.ptr(), solution)
        {
            is_fixed &= has_canonical_conditions(&allocator, output)
                && !runs_custom_program(&allocator, &input.kind, output)?;

            for condition in Conditions::<NodePtr>::from_clvm(&allocator, output)? {
                // The layers around the p2 puzzle use the solution, so what they announce isn't used.
                announcements.extend(
                    Announcement::made(coin, &condition)
                        .filter(|announcement| matches!(announcement, Announcement::Coin(_))),
                );
                assertions.extend(Announcement::asserted(&condition));

                if let Condition::AssertConcurrentSpend(condition) = condition {
                    concurrent_coin_ids.push(condition.coin_id);
                }
            }
        }

        Ok(Self {
            notarized_payments,
            reserved_fee,
            is_fixed,
            is_launcher: is_real && coin.puzzle_hash == SINGLETON_LAUNCHER_HASH.into(),
            stands_alone: is_fixed && stands_alone(spend)?,
            announcements,
            assertions,
            concurrent_coin_ids,
            input,
        })
    }

    fn coin_id(&self) -> Bytes32 {
        self.input.coin_spend.coin.coin_id()
    }

    /// Whether it's a settlement coin whose payments use XCH that other coins leave.
    fn pays_more(&self) -> bool {
        !matches!(self.input.kind, CoinKind::Cat { .. })
            && !self.notarized_payments.is_empty()
            && !is_placeholder_spend(&self.input.coin_spend)
            && created_amount(&self.input.outputs) > i128::from(self.input.coin_spend.coin.amount)
    }

    fn created_coin_ids(&self) -> impl Iterator<Item = Bytes32> {
        self.input
            .outputs
            .iter()
            .map(|output| output.coin.coin_id())
    }
}

/// Whether it's the coin between an NFT's launcher and the coin that mints it. Without all of its
/// arguments, the solution would decide what it does.
fn is_intermediate_launcher(allocator: &Allocator, puzzle: Puzzle) -> bool {
    puzzle.as_curried().is_some_and(|curried| {
        curried.mod_hash == NFT_INTERMEDIATE_LAUNCHER_HASH.into()
            && NftIntermediateLauncherArgs::from_clvm(allocator, curried.args).is_ok()
    })
}

/// Whether a spend is valid at any time without anything other than itself, such as somebody's
/// signature or what another spend announces.
fn stands_alone(coin_spend: &CoinSpend) -> Result<bool, WalletError> {
    let is_always_possible = run_conditions(&coin_spend.puzzle_reveal, &coin_spend.solution)?
        .into_iter()
        .all(|condition| {
            matches!(
                condition,
                Condition::CreateCoin(_)
                    | Condition::Remark(_)
                    | Condition::CreateCoinAnnouncement(_)
                    | Condition::CreatePuzzleAnnouncement(_)
                    | Condition::AssertCoinAnnouncement(_)
                    | Condition::AssertPuzzleAnnouncement(_)
                    | Condition::AssertMyCoinId(_)
                    | Condition::AssertMyParentId(_)
                    | Condition::AssertMyPuzzleHash(_)
                    | Condition::AssertMyAmount(_)
            )
        });

    // The rules that matter here are the same on every network.
    Ok(is_always_possible
        && spend_bundle_conditions(
            std::slice::from_ref(coin_spend),
            &MAINNET_CONSTANTS,
            MAINNET_CONSTANTS.hard_fork2_height,
        )
        .is_ok())
}

/// The payments of a settlement coin, or of a placeholder for one that an offer asks for.
fn parse_payments(
    allocator: &Allocator,
    spend: &CoinSpend,
    puzzle: Puzzle,
    p2_spend: Option<(Puzzle, NodePtr)>,
) -> Vec<CertainPayment> {
    let Some((p2_puzzle, solution)) = p2_spend else {
        return Vec::new();
    };

    // The announcements come from the puzzle, which isn't checked anywhere else for a placeholder.
    if spend.coin.puzzle_hash != puzzle.curried_puzzle_hash().into()
        || p2_puzzle.curried_puzzle_hash() != SETTLEMENT_PAYMENT_HASH.into()
    {
        return Vec::new();
    }

    let Ok(solution) = SettlementPaymentsSolution::<NodePtr>::from_clvm(allocator, solution) else {
        return Vec::new();
    };

    solution
        .notarized_payments
        .into_iter()
        .map(|payment| {
            let hash = tree_hash_notarized_payment(allocator, &payment);
            let assertion = payment_assertion(spend.coin.puzzle_hash, hash);

            CertainPayment {
                announcement: Announcement::Puzzle(assertion.announcement_id),
                nonce: payment.nonce,
                recipients: payment
                    .payments
                    .iter()
                    .map(|payment| (payment.puzzle_hash, payment.amount))
                    .collect(),
            }
        })
        .collect()
}
