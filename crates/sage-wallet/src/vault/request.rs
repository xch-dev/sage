//! Transactions that somebody else made, such as a connected app.

use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{
    chia::{
        consensus::spendbundle_conditions::get_conditions_from_spendbundle,
        puzzle_types::{cat::CatArgs, nft::NftIntermediateLauncherArgs},
    },
    clvm_traits::{FromClvm, ToClvm, match_quote},
    clvm_utils::{TreeHash, tree_hash, tree_hash_from_bytes},
    clvmr::{Allocator, NodePtr},
    driver::{
        CatInfo, ClearSigningAsset, Layer, Puzzle, Reveals, SingletonLayer, VaultTransaction,
        parse_vault_transaction,
    },
    prelude::*,
    puzzles::{NFT_INTERMEDIATE_LAUNCHER_HASH, SETTLEMENT_PAYMENT_HASH, SINGLETON_LAUNCHER_HASH},
    types::{
        MAINNET_CONSTANTS, announcement_id, puzzles::DelegatedPuzzleFeederSolution, run_puzzle,
    },
};
use itertools::Itertools;

use crate::{
    Announcement, CheckedVaultSpends, ChildKind, CoinKind, PendingVaultSpend, RequestedTransaction,
    Transaction, TransactionInput, TransactionOutput, VaultCheck, VaultSafetyError, Wallet,
    WalletError, authorizing_spend, find_exercised, find_unaccounted, p2_spend, parse_payments,
    parse_vault_address, run_usual_conditions, vault::token_rules::has_unknown_rules,
};

/// How long a transaction that Sage didn't make can be valid for, in seconds. Until then, whoever
/// has it can submit it, and the coins that it spends can't be used for anything else.
pub const MAX_REQUEST_DURATION: u64 = 7 * 24 * 60 * 60;

/// What a coin in between can cost if the vault doesn't insist on it, which is far more than it needs.
/// Nodes allow half of a block, but they also turn down what takes them too long.
const MAX_COST_IN_BETWEEN: u64 = 550_000_000;

/// How many atoms, and how many pairs, nodes allow for the cost of a whole block.
const MAX_BLOCK_NODES: u128 = 60_000_000;

impl VaultCheck<'_> {
    /// Checks a transaction that Sage didn't make. On top of the usual rules, the SDK's parser has
    /// to account for everything that it does. The nonces are those of the vault's addresses, and
    /// `now` is the current timestamp.
    ///
    /// The vault only decides what its own coins do. Anything else in the transaction can be left
    /// out once it's signed, so none of what's shown to the user can depend on it.
    pub fn check_request(
        &self,
        coin_spends: Vec<CoinSpend>,
        nonces: impl IntoIterator<Item = u32>,
        now: u64,
    ) -> Result<(CheckedVaultSpends, VaultTransaction), WalletError> {
        let checked = self.check(coin_spends)?;

        let vault_spend = PendingVaultSpend::find(self.launcher_id, checked.coin_spends())
            .ok_or(VaultSafetyError::NoVaultSpend)?;
        let expires_at = vault_spend
            .expires_at
            .ok_or(VaultSafetyError::NoExpiration)?;

        if expires_at > now.saturating_add(MAX_REQUEST_DURATION) {
            return Err(VaultSafetyError::LateExpiration.into());
        }

        let nonces: HashSet<u32> = nonces.into_iter().collect();
        let transaction = self
            .parse_request(checked.coin_spends(), nonces.iter().copied().sorted())
            .map_err(|error| VaultSafetyError::Unverifiable(error.to_string()))?;

        let shown = Transaction::from_coin_spends(checked.coin_spends().to_vec())?;

        // Something that's made up could hide it.
        if transaction.reserved_fee > shown.actual_fee.unwrap_or(0) {
            return Err(VaultSafetyError::WrongFee.into());
        }

        let inputs = shown
            .inputs
            .into_iter()
            .map(OpenedInput::new)
            .collect::<Result<Vec<_>, _>>()?;
        let vault_coin_id = vault_spend.coin.coin_id();
        let approved = checked
            .coin_spends()
            .iter()
            .find(|spend| spend.coin.coin_id() == vault_coin_id)
            .map(approved_coin_ids)
            .transpose()?
            .unwrap_or_default();

        for spend in checked.coin_spends() {
            let coin_id = spend.coin.coin_id();

            if approved.contains(&coin_id) && !self.is_known_address(spend, &nonces)? {
                return Err(VaultSafetyError::UnknownAddress(coin_id).into());
            }
        }

        let certain = CertainSpends::from_approved(approved, &inputs);

        // The parser also goes by the coins that the vault only insists on being spent.
        for spend in &transaction.spends {
            certain.require_spend(spend.asset.coin().coin_id())?;
        }

        check_left_over(&transaction, &inputs, &certain)?;
        check_take_backs(&transaction, &inputs, &certain)?;
        check_payments(&transaction, &inputs, &certain)?;

        Ok((checked, transaction))
    }

    /// Whether a coin that the vault approves isn't at one of its addresses that Sage doesn't know yet.
    /// Those wouldn't be shown as the vault's.
    fn is_known_address(
        &self,
        spend: &CoinSpend,
        nonces: &HashSet<u32>,
    ) -> Result<bool, WalletError> {
        let mut allocator = Allocator::new();
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle);
        let solution = spend.solution.to_clvm(&mut allocator)?;

        Ok(authorizing_spend(&allocator, spend.coin, puzzle, solution)
            .and_then(|(puzzle, _)| parse_vault_address(&allocator, puzzle))
            .filter(|address| address.launcher_id == self.launcher_id)
            .is_none_or(|address| {
                u32::try_from(address.nonce).is_ok_and(|nonce| nonces.contains(&nonce))
            }))
    }

    fn parse_request(
        &self,
        coin_spends: &[CoinSpend],
        nonces: impl IntoIterator<Item = u32>,
    ) -> Result<VaultTransaction, WalletError> {
        let current = self
            .status
            .history
            .current()
            .ok_or(VaultSafetyError::NotSynced)?;
        let inner_puzzle_hash = current
            .inner_puzzle_hash
            .ok_or(VaultSafetyError::UnknownLayout)?;

        let mut ctx = SpendContext::new();

        let vault_spend = coin_spends
            .iter()
            .find(|spend| spend.coin == current.coin)
            .ok_or(VaultSafetyError::NoVaultSpend)?;
        let solution = ctx.alloc(&vault_spend.solution)?;
        let inner_solution =
            SingletonLayer::<Puzzle>::parse_solution(&ctx, solution)?.inner_solution;
        let feeder = DelegatedPuzzleFeederSolution::<NodePtr, NodePtr, NodePtr>::from_clvm(
            &ctx,
            inner_solution,
        )?;

        let mut reveals = Reveals::from_coin_spends(&mut ctx, coin_spends)?;
        reveals.reveal_signing_vault(inner_puzzle_hash, Some(current.coin));

        for nonce in nonces {
            reveals.reveal_vault_nonce(nonce as usize);
        }

        Ok(parse_vault_transaction(
            reveals,
            &mut ctx,
            self.launcher_id,
            Spend::new(feeder.delegated_puzzle, feeder.delegated_solution),
        )?)
    }
}

impl Wallet {
    /// Splits a transaction that Sage didn't make into what's certain to happen if this vault approves
    /// it, and what else it says that the vault receives.
    pub async fn requested_vault_transaction(
        &self,
        coin_spends: Vec<CoinSpend>,
    ) -> Result<RequestedTransaction, WalletError> {
        let outputs = Transaction::from_coin_spends(coin_spends.clone())?
            .inputs
            .into_iter()
            .flat_map(|input| input.outputs);
        let mut received_coin_ids = HashSet::new();
        let mut created_clawbacks = HashSet::new();

        for output in outputs {
            if output.kind.clawback_puzzle_hashes().is_some() {
                created_clawbacks.insert(output.coin.coin_id());
            }

            if self.is_paid_by(&output).await? {
                received_coin_ids.insert(output.coin.coin_id());
            }
        }

        let launcher_id = self.launcher_id()?;
        let mut requested = split_request(launcher_id, coin_spends.clone(), &received_coin_ids)?;

        let given = given_away(launcher_id, &coin_spends, &requested.certain)?;
        requested.unidentified = self
            .find_unidentified(given.into_iter(), &requested.exercised, &created_clawbacks)
            .await?;

        Ok(requested)
    }
}

/// The vault's coin and the ones that it approves, if the transaction spends it.
fn find_approved(
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
) -> Result<HashSet<Bytes32>, WalletError> {
    Ok(PendingVaultSpend::find(launcher_id, coin_spends)
        .and_then(|vault_spend| {
            coin_spends
                .iter()
                .find(|spend| spend.coin == vault_spend.coin)
        })
        .map(approved_coin_ids)
        .transpose()?
        .unwrap_or_default())
}

/// The coins that the vault gives away. The vault's own coin isn't one of them, and those that come
/// from the others only have what's already shown.
fn given_away<'a>(
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
    certain: &'a Transaction,
) -> Result<Vec<&'a TransactionInput>, WalletError> {
    let vault_coin = PendingVaultSpend::find(launcher_id, coin_spends).map(|spend| spend.coin);
    let approved = find_approved(launcher_id, coin_spends)?;
    let given: Vec<&TransactionInput> = certain
        .inputs
        .iter()
        .filter(|input| {
            let coin = input.coin_spend.coin;
            Some(coin) != vault_coin && approved.contains(&coin.coin_id())
        })
        .collect();
    let created: HashSet<Bytes32> = given
        .iter()
        .flat_map(|input| &input.outputs)
        .map(|output| output.coin.coin_id())
        .collect();

    Ok(given
        .into_iter()
        .filter(|input| !created.contains(&input.coin_spend.coin.coin_id()))
        .collect())
}

/// The vault's coin, and the ones that it sends a message to. That approves exactly what they do, which
/// has been checked before this.
fn approved_coin_ids(vault_spend: &CoinSpend) -> Result<HashSet<Bytes32>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = vault_spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let solution = vault_spend.solution.to_clvm(&mut allocator)?;
    let output = run_puzzle(&mut allocator, puzzle, solution)?;
    let mut coin_ids = HashSet::from([vault_spend.coin.coin_id()]);

    for condition in Vec::<Condition>::from_clvm(&allocator, output)? {
        if let Some(message) = condition.as_send_message() {
            for receiver in &message.data {
                coin_ids.insert(Bytes32::from_clvm(&allocator, *receiver)?);
            }
        }
    }

    Ok(coin_ids)
}

/// Only the vault can take back what its coins create. Whoever sends something with a take-back can
/// still undo that, even though it's shown to be for whoever receives it.
fn check_take_backs(
    transaction: &VaultTransaction,
    inputs: &[OpenedInput],
    certain: &CertainSpends,
) -> Result<(), VaultSafetyError> {
    let is_own = |puzzle_hash: &Bytes32| transaction.p2_puzzle_hashes.contains(puzzle_hash);

    for output in inputs
        .iter()
        .filter(|input| certain.coin_ids.contains(&input.coin.coin_id()))
        .flat_map(|input| &input.outputs)
    {
        let is_taken_back_by_others = output
            .kind
            .clawback_puzzle_hashes()
            .is_some_and(|(sender, _)| !is_own(&sender));
        let is_received = output
            .kind
            .receiver_custody_p2_puzzle_hash()
            .is_some_and(|receiver| is_own(&receiver));

        if is_taken_back_by_others
            || (is_received && !output.kind.custody_p2_puzzle_hashes().iter().all(is_own))
        {
            return Err(VaultSafetyError::Retractable);
        }
    }

    Ok(())
}

/// Whatever the vault's coins don't create or pay as a fee goes to whoever submits the transaction,
/// which could be with other spends than the ones that were shown. It can only be for something else
/// that has to happen, such as a launcher that holds less than the NFT it creates.
///
/// This doesn't use the parser's own totals, since those also subtract payments that others make.
fn check_left_over(
    transaction: &VaultTransaction,
    inputs: &[OpenedInput],
    certain: &CertainSpends,
) -> Result<(), VaultSafetyError> {
    let mut left_over = HashMap::<Option<Bytes32>, i128>::new();

    for input in inputs {
        if certain.coin_ids.contains(&input.coin.coin_id()) {
            *left_over.entry(input.asset_id).or_default() +=
                i128::from(input.coin.amount) - input.created_amount();
        }
    }

    // Issuing a token takes XCH, and melting it gives XCH back.
    for issuance in &transaction.issuances {
        let issued = i128::from(issuance.extra_delta);

        if issuance.verified {
            *left_over.entry(Some(issuance.asset_id)).or_default() += issued;
        }

        if issuance.verified || issued < 0 {
            *left_over.entry(None).or_default() -= issued;
        }
    }

    *left_over.entry(None).or_default() -= i128::from(transaction.reserved_fee);

    if left_over.into_values().any(|amount| amount > 0) {
        return Err(VaultSafetyError::LeftOver);
    }

    Ok(())
}

/// Splits a transaction that Sage didn't make into what's certain to happen once the vault approves
/// it, and which payments the vault might not get. The received coins are the ones that seem to be
/// for the vault.
///
/// Unlike an ordinary wallet, a vault approves its coins with messages, and doesn't sign for them. So
/// what's certain is what it approves, along with what those coins insist on being paid.
pub(crate) fn split_request(
    launcher_id: Bytes32,
    coin_spends: Vec<CoinSpend>,
    received_coin_ids: &HashSet<Bytes32>,
) -> Result<RequestedTransaction, WalletError> {
    let approved = find_approved(launcher_id, &coin_spends)?;
    let added = added_amounts(&coin_spends, &approved)?;

    let mut transaction = Transaction::from_coin_spends(coin_spends)?;
    let opened = transaction
        .inputs
        .iter()
        .cloned()
        .map(OpenedInput::new)
        .collect::<Result<Vec<_>, _>>()?;
    // What the vault's own coins don't pass on, which goes to whoever submits the transaction. What
    // others add can't be relied on to use it.
    let left_over = opened
        .iter()
        .filter(|input| approved.contains(&input.coin.coin_id()) && input.asset_id.is_none())
        .map(|input| i128::from(input.coin.amount) - input.created_amount())
        .sum::<i128>()
        - added[&None];
    let certain = CertainSpends::from_approved(approved.clone(), &opened);
    let is_certain = |input: &OpenedInput| certain.coin_ids.contains(&input.coin.coin_id());
    let spent: HashSet<Bytes32> = opened.iter().map(|input| input.coin.coin_id()).collect();

    // Whoever submits a trade can replace everything that the vault's coins don't create themselves.
    let is_trade = opened
        .iter()
        .any(|input| input.is_settlement && !is_certain(input));

    let mut insisted: HashSet<Announcement> = opened
        .iter()
        .filter(|input| is_certain(input))
        .flat_map(|input| input.assertions.iter().copied())
        .collect();
    let is_own = |coin_id: &Bytes32| approved.contains(coin_id);
    // Even if all that an option holds is a payment that isn't guaranteed.
    let exercised = find_exercised(&transaction, is_own);
    let mut inputs = Vec::new();
    let mut unguaranteed = Vec::new();

    for (mut input, opened) in transaction.inputs.into_iter().zip(&opened) {
        if is_certain(opened) {
            inputs.push(input);
            continue;
        }

        // Each only has to be made once, no matter how many coins do.
        let mut paid: Vec<(Bytes32, u64)> = parse_payments(&input.coin_spend)?
            .iter()
            .filter(|_| !input.kind.has_other_owner())
            .filter(|payment| insisted.remove(&payment.announcement))
            .flat_map(|payment| payment.recipients.iter().copied())
            .collect();
        let mut payments = Vec::new();
        let mut outputs = Vec::new();

        for mut output in input.outputs {
            let coin_id = output.coin.coin_id();
            let payment = Payment::from(&output);
            let index = paid
                .iter()
                .position(|paid| *paid == (payment.p2_puzzle_hash, payment.amount));

            if let Some(index) = index {
                paid.swap_remove(index);
            } else if received_coin_ids.contains(&coin_id) && !spent.contains(&coin_id) {
                // The vault doesn't keep a coin that's spent again.
                payments.push(output);
                continue;
            } else {
                output.is_shared = is_trade;
            }

            outputs.push(output);
        }

        input.outputs = outputs;

        if !payments.is_empty() {
            unguaranteed.push(TransactionInput {
                outputs: payments,
                ..input.clone()
            });

            if input.outputs.is_empty() {
                continue;
            }
        }

        inputs.push(input);
    }

    transaction.actual_fee = transaction.actual_fee.max(u64::try_from(left_over).ok());
    transaction.inputs = inputs;

    Ok(RequestedTransaction {
        // An option is lost if what it holds is only for a payment that isn't guaranteed.
        unaccounted: find_unaccounted(&transaction, &find_exercised(&transaction, is_own), is_own),
        certain: transaction,
        unguaranteed,
        exercised,
        // This needs the wallet's database.
        unidentified: Vec::new(),
    })
}

/// Every payment to the vault which is shown has to be one that the vault insists on, or one from
/// its own coins. And whoever is shown to be paid with what the vault sends has to be who gets it,
/// unless it's offered for something that the vault insists on. Then whoever pays that gets it.
fn check_payments(
    transaction: &VaultTransaction,
    inputs: &[OpenedInput],
    certain: &CertainSpends,
) -> Result<(), VaultSafetyError> {
    // A revoker can make the announcement without paying. Don't use it as the
    // consideration for a trade or as proof of where the vault's money goes.
    let payments = transaction
        .received_payments
        .iter()
        .chain(&transaction.external_payments);
    if payments.clone().any(|asserted| {
        matches!(
            asserted.asset,
            ClearSigningAsset::Cat {
                hidden_puzzle_hash: Some(_),
                ..
            }
        )
    }) {
        return Err(VaultSafetyError::UncertainPayment);
    }

    let is_trade = is_trade(transaction, inputs, certain);
    let mut certain_payments: Vec<_> = payments
        .map(|asserted| {
            Payment::new(
                &asserted.asset,
                asserted.payment.puzzle_hash,
                asserted.payment.amount,
            )
        })
        .collect();

    // What the vault insists on paying is still its money, so where it goes from there matters too.
    // More than one coin can look like that payment, and any of them could be the real one.
    let paid_coins: HashSet<Bytes32> = inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .filter(|output| certain_payments.contains(&Payment::from(*output)))
        .map(|output| output.coin.coin_id())
        .collect();

    for input in inputs {
        let coin_id = input.coin.coin_id();

        if certain.coin_ids.contains(&coin_id) {
            continue;
        }

        let is_from_vault =
            certain.created_coin_ids.contains(&coin_id) || paid_coins.contains(&coin_id);
        let is_offered = is_trade && input.is_settlement;

        for output in &input.outputs {
            let payment = Payment::from(output);

            let index = certain_payments
                .iter()
                .position(|certain| *certain == payment);

            if let Some(index) = index {
                certain_payments.swap_remove(index);
            } else if transaction
                .p2_puzzle_hashes
                .contains(&payment.p2_puzzle_hash)
            {
                return Err(VaultSafetyError::UncertainPayment);
            } else if is_from_vault && !is_offered {
                return Err(VaultSafetyError::UncertainRecipient);
            }
        }
    }

    Ok(())
}

/// Whether the vault gets more of something than it offers. Otherwise, it only gets change back, so
/// what it offers isn't for anything, and whoever submits the transaction could take the rest.
fn is_trade(
    transaction: &VaultTransaction,
    inputs: &[OpenedInput],
    certain: &CertainSpends,
) -> bool {
    let mut gained = HashMap::<Asset, i128>::new();

    for asserted in &transaction.received_payments {
        let amount = asserted.payment.amount;
        *gained
            .entry(Asset::paid(&asserted.asset, amount))
            .or_default() += i128::from(amount);
    }

    for output in inputs
        .iter()
        .filter(|input| certain.coin_ids.contains(&input.coin.coin_id()))
        .flat_map(|input| &input.outputs)
    {
        let payment = Payment::from(output);

        if payment.p2_puzzle_hash == SETTLEMENT_PAYMENT_HASH.into() {
            *gained.entry(payment.asset).or_default() -= i128::from(payment.amount);
        }
    }

    gained.into_values().any(|amount| amount > 0)
}

/// The spends that can only do what they're shown to do. Those are the ones that the vault approves,
/// and any others of the coins that they create which can't do anything else, such as minting an NFT.
#[derive(Debug, Clone)]
struct CertainSpends {
    coin_ids: HashSet<Bytes32>,
    /// The coins that they create.
    created_coin_ids: HashSet<Bytes32>,
}

impl CertainSpends {
    fn require_spend(&self, coin_id: Bytes32) -> Result<(), VaultSafetyError> {
        if !self.coin_ids.contains(&coin_id) {
            return Err(VaultSafetyError::UncertainSpend(coin_id));
        }
        Ok(())
    }

    /// Finds the others, given the ones that the vault approves.
    fn from_approved<'a>(
        mut coin_ids: HashSet<Bytes32>,
        inputs: impl IntoIterator<Item = &'a OpenedInput>,
    ) -> Self {
        let inputs: Vec<_> = inputs.into_iter().collect();
        let mut created_coin_ids = HashSet::new();
        let mut asserted = Asserted::default();

        loop {
            let mut has_changed = false;

            for input in &inputs {
                let coin_id = input.coin.coin_id();

                if !coin_ids.contains(&coin_id) {
                    if !created_coin_ids.contains(&coin_id) || !input.is_certain(&asserted) {
                        continue;
                    }

                    coin_ids.insert(coin_id);
                    has_changed = true;
                }

                for announcement in &input.assertions {
                    has_changed |= asserted.announcements.insert(*announcement);
                }

                for coin_id in &input.asserted_spends {
                    has_changed |= asserted.spends.insert(*coin_id);
                }

                for output in &input.outputs {
                    has_changed |= created_coin_ids.insert(output.coin.coin_id());
                }
            }

            if !has_changed {
                return Self {
                    coin_ids,
                    created_coin_ids,
                };
            }
        }
    }
}

/// What the certain spends insist on.
#[derive(Debug, Clone, Default)]
struct Asserted {
    announcements: HashSet<Announcement>,
    /// The coins that have to be spent in the same transaction.
    spends: HashSet<Bytes32>,
}

/// How much of each token, and of XCH, has to be added to what these coins create, if they're the only
/// ones that count. The launcher of a singleton holds less than what it creates, for example. This can
/// be less than zero for XCH. Tokens are only counted if they're payments, since another coin could be
/// spent with the token's own program. Whoever can take a token back could announce a payment without
/// making it, so those aren't counted either.
pub(super) fn added_amounts(
    coin_spends: &[CoinSpend],
    coin_ids: &HashSet<Bytes32>,
) -> Result<HashMap<Option<Bytes32>, i128>, WalletError> {
    let inputs = Transaction::from_coin_spends(coin_spends.to_vec())?
        .inputs
        .into_iter()
        .map(OpenedInput::new)
        .collect::<Result<Vec<_>, _>>()?;
    let certain = CertainSpends::from_approved(coin_ids.clone(), &inputs);
    let asset_ids: HashMap<Bytes32, Option<Bytes32>> = inputs
        .iter()
        .map(|input| (input.coin.coin_id(), input.asset_id))
        .collect();
    let mut added = HashMap::from([(None, 0)]);
    let mut asserted = HashSet::<Announcement>::new();

    for input in &inputs {
        let coin_id = input.coin.coin_id();

        if !certain.coin_ids.contains(&coin_id) {
            continue;
        }

        asserted.extend(&input.assertions);

        if !coin_ids.contains(&coin_id) && input.asset_id.is_none() {
            *added.entry(None).or_default() +=
                input.created_amount() - i128::from(input.coin.amount);
        }
    }

    // A payment that's insisted on can also be more than what the coin that makes it holds. But if
    // something else makes the same one, that could be enough.
    let settlements = coin_spends
        .iter()
        .filter_map(|spend| {
            let asset_id = *asset_ids.get(&spend.coin.coin_id())?;
            let settlement = TreeHash::from(SETTLEMENT_PAYMENT_HASH);
            let puzzle_hash = asset_id.map_or(settlement, |asset_id| {
                CatArgs::curry_tree_hash(asset_id, settlement)
            });
            (spend.coin.puzzle_hash == puzzle_hash.into()).then_some((asset_id, spend))
        })
        .map(|(asset_id, spend)| Ok((asset_id, spend.coin, parse_payments(spend)?)))
        .collect::<Result<Vec<_>, WalletError>>()?;
    let made = settlements
        .iter()
        .flat_map(|(_, _, payments)| payments)
        .counts_by(|payment| payment.announcement);

    for (asset_id, coin, payments) in &settlements {
        if !certain.created_coin_ids.contains(&coin.coin_id()) {
            continue;
        }

        let paid: i128 = payments
            .iter()
            .filter(|payment| {
                asserted.contains(&payment.announcement) && made[&payment.announcement] == 1
            })
            .flat_map(|payment| &payment.recipients)
            .map(|&(_, amount)| i128::from(amount))
            .sum();
        *added.entry(*asset_id).or_default() += (paid - i128::from(coin.amount)).max(0);
    }

    Ok(added)
}

/// A spend, and what decides whether it's certain.
#[derive(Debug, Clone)]
struct OpenedInput {
    coin: Coin,
    /// The token that the coin is of.
    asset_id: Option<Bytes32>,
    outputs: Vec<TransactionOutput>,
    /// Whether anyone can spend it, as part of an offer.
    is_settlement: bool,
    /// Whether its puzzle ignores the solution, and nothing else about the spend makes a difference
    /// either, so it always does the same thing. All of its conditions have to be written the usual
    /// way as well.
    is_fixed: bool,
    /// Whether nodes accept it without anything else, such as somebody's signature. It could still
    /// assert what other spends announce.
    is_accepted: bool,
    /// The announcement that says everything about what a singleton launcher does.
    launch_announcement: Option<Announcement>,
    announcements: Vec<Announcement>,
    assertions: Vec<Announcement>,
    asserted_spends: Vec<Bytes32>,
}

impl OpenedInput {
    fn new(input: TransactionInput) -> Result<Self, WalletError> {
        let spend = &input.coin_spend;
        let coin = spend.coin;
        let mut allocator = Allocator::new();
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle);
        let solution = spend.solution.to_clvm(&mut allocator)?;

        let p2_puzzle = p2_spend(&allocator, coin, puzzle, solution)?.map(|(puzzle, _)| puzzle);

        let is_launcher = coin.puzzle_hash == SINGLETON_LAUNCHER_HASH.into();
        let is_fixed = is_intermediate_launcher(&allocator, puzzle)
            || (!input.kind.has_other_owner()
                && !has_unknown_rules(&mut allocator, coin, puzzle, solution)?
                && p2_puzzle.is_some_and(|puzzle| {
                    <match_quote!(NodePtr)>::from_clvm(&allocator, puzzle.ptr()).is_ok()
                }));

        let mut needs_more = false;
        let mut announcements = Vec::new();
        let mut assertions = Vec::new();
        let mut asserted_spends = Vec::new();

        let conditions = run_usual_conditions(spend)?;
        let is_usual = conditions.is_some();

        for condition in conditions.into_iter().flatten() {
            announcements.extend(Announcement::made(coin, &condition));
            assertions.extend(Announcement::asserted(&condition));
            asserted_spends.extend(
                condition
                    .as_assert_concurrent_spend()
                    .map(|condition| condition.coin_id),
            );

            needs_more |= match condition {
                Condition::CreateCoin(_)
                | Condition::Remark(_)
                | Condition::CreateCoinAnnouncement(_)
                | Condition::CreatePuzzleAnnouncement(_)
                | Condition::AssertCoinAnnouncement(_)
                | Condition::AssertPuzzleAnnouncement(_) => false,
                Condition::AssertMyCoinId(condition) => condition.coin_id != coin.coin_id(),
                Condition::AssertMyParentId(condition) => {
                    condition.parent_id != coin.parent_coin_info
                }
                Condition::AssertMyPuzzleHash(condition) => {
                    condition.puzzle_hash != coin.puzzle_hash
                }
                Condition::AssertMyAmount(condition) => condition.amount != coin.amount,
                _ => true,
            };
        }

        Ok(Self {
            coin,
            asset_id: match input.kind {
                CoinKind::Cat { info } => Some(info.asset_id),
                _ => None,
            },
            is_settlement: p2_puzzle.is_some_and(|puzzle| {
                puzzle.curried_puzzle_hash() == SETTLEMENT_PAYMENT_HASH.into()
            }),
            is_fixed: is_fixed && is_usual,
            is_accepted: is_fixed && !needs_more && do_nodes_accept(spend),
            launch_announcement: is_launcher.then(|| {
                Announcement::Coin(announcement_id(
                    coin.coin_id(),
                    Bytes32::from(tree_hash(&allocator, solution)),
                ))
            }),
            announcements,
            assertions,
            asserted_spends,
            outputs: input.outputs,
        })
    }

    fn created_amount(&self) -> i128 {
        self.outputs
            .iter()
            .map(|output| i128::from(output.coin.amount))
            .sum()
    }

    /// Whether the spend can't be changed, and either the vault insists on it, or it can still happen
    /// at any time if it's left out. The assertions are the ones of other certain spends.
    fn is_certain(&self, asserted: &Asserted) -> bool {
        if self
            .launch_announcement
            .is_some_and(|announcement| asserted.announcements.contains(&announcement))
        {
            return true;
        }

        if !self.is_fixed {
            return false;
        }

        // Another coin with the same puzzle could make a puzzle announcement instead.
        let is_insisted_on = asserted.spends.contains(&self.coin.coin_id())
            || self.announcements.iter().any(|announcement| {
                matches!(announcement, Announcement::Coin(_))
                    && asserted.announcements.contains(announcement)
            });

        // Other spends could be missing by then. That goes for what they announce, and for anything
        // that they add to what this coin holds.
        let can_happen_alone = self.is_accepted
            && self.created_amount() <= i128::from(self.coin.amount)
            && self
                .assertions
                .iter()
                .all(|announcement| self.announcements.contains(announcement));

        is_insisted_on || can_happen_alone
    }
}

/// Whether nodes accept a spend that doesn't need a signature, before the 3.0 hard fork as well as
/// after it. There are limits to what one can do, cost, and take up in memory.
fn do_nodes_accept(spend: &CoinSpend) -> bool {
    let constants = &*MAINNET_CONSTANTS;
    let spend_bundle = SpendBundle::new(vec![spend.clone()], Signature::default());
    let fork_height = constants.hard_fork2_height;

    [fork_height.saturating_sub(1), fork_height]
        .into_iter()
        .all(|height| {
            let mut allocator = Allocator::new();

            get_conditions_from_spendbundle(
                &mut allocator,
                &spend_bundle,
                MAX_COST_IN_BETWEEN,
                height,
                constants,
            )
            .is_ok_and(|conditions| {
                let max_count = u128::from(conditions.cost) * MAX_BLOCK_NODES
                    / u128::from(constants.max_block_cost_clvm);

                [allocator.atom_count(), allocator.pair_count()]
                    .into_iter()
                    .all(|count| count as u128 <= max_count)
            })
        })
}

/// Whether it's what NFTs are minted through, with everything that decides what it does.
fn is_intermediate_launcher(allocator: &Allocator, puzzle: Puzzle) -> bool {
    puzzle
        .as_curried()
        .filter(|curried| curried.mod_hash == NFT_INTERMEDIATE_LAUNCHER_HASH.into())
        .and_then(|curried| NftIntermediateLauncherArgs::from_clvm(allocator, curried.args).ok())
        .is_some_and(|args| {
            let expected =
                NftIntermediateLauncherArgs::curry_tree_hash(args.mint_number, args.mint_total);
            puzzle.curried_puzzle_hash() == expected
        })
}

/// What a payment is of, with everything about it that matters to whoever gets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Asset {
    Xch,
    Cat {
        asset_id: Bytes32,
        hidden_puzzle_hash: Option<Bytes32>,
    },
    Nft {
        launcher_id: Bytes32,
        metadata_hash: Option<Bytes32>,
        metadata_updater_puzzle_hash: Bytes32,
        royalty_puzzle_hash: Bytes32,
        royalty_basis_points: u16,
    },
    Singleton(Bytes32),
}

impl Asset {
    /// What a payment is of that a settlement coin of this asset makes. Only an odd amount is the NFT
    /// itself, and its coin can also pay out XCH.
    fn paid(asset: &ClearSigningAsset, amount: u64) -> Self {
        match asset {
            ClearSigningAsset::Xch => Self::Xch,
            ClearSigningAsset::Nft { .. } if amount.is_multiple_of(2) => Self::Xch,
            ClearSigningAsset::Cat {
                asset_id,
                hidden_puzzle_hash,
            } => Self::Cat {
                asset_id: *asset_id,
                hidden_puzzle_hash: *hidden_puzzle_hash,
            },
            ClearSigningAsset::Nft {
                launcher_id,
                metadata,
                metadata_updater_puzzle_hash,
                royalty_puzzle_hash,
                royalty_basis_points,
            } => Self::Nft {
                launcher_id: *launcher_id,
                metadata_hash: Some(metadata.tree_hash().into()),
                metadata_updater_puzzle_hash: *metadata_updater_puzzle_hash,
                royalty_puzzle_hash: *royalty_puzzle_hash,
                royalty_basis_points: *royalty_basis_points,
            },
        }
    }
}

impl From<&ChildKind> for Asset {
    fn from(kind: &ChildKind) -> Self {
        let cat = |info: &CatInfo| Self::Cat {
            asset_id: info.asset_id,
            hidden_puzzle_hash: info.hidden_puzzle_hash,
        };

        match kind.asset() {
            ChildKind::Cat { info, .. } => cat(info),
            ChildKind::Nft { info, .. } => Self::Nft {
                launcher_id: info.launcher_id,
                metadata_hash: tree_hash_from_bytes(&info.metadata).ok().map(Into::into),
                metadata_updater_puzzle_hash: info.metadata_updater_puzzle_hash,
                royalty_puzzle_hash: info.royalty_puzzle_hash,
                royalty_basis_points: info.royalty_basis_points,
            },
            ChildKind::Did { info, .. } => Self::Singleton(info.launcher_id),
            ChildKind::Option { info, .. } => Self::Singleton(info.launcher_id),
            ChildKind::PartialOffer { cat: info, .. } => {
                info.as_ref().map_or(Self::Xch, |(info, _)| cat(info))
            }
            ChildKind::Unknown
            | ChildKind::Launcher
            | ChildKind::Clawback { .. }
            | ChildKind::ClawbackV1 { .. }
            | ChildKind::VaultReserved { .. } => Self::Xch,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Payment {
    asset: Asset,
    p2_puzzle_hash: Bytes32,
    amount: u64,
}

impl Payment {
    fn new(asset: &ClearSigningAsset, p2_puzzle_hash: Bytes32, amount: u64) -> Self {
        Self {
            asset: Asset::paid(asset, amount),
            p2_puzzle_hash,
            amount,
        }
    }
}

impl From<&TransactionOutput> for Payment {
    fn from(output: &TransactionOutput) -> Self {
        Self {
            asset: (&output.kind).into(),
            p2_puzzle_hash: output
                .kind
                .receiver_custody_p2_puzzle_hash()
                .unwrap_or(output.coin.puzzle_hash),
            amount: output.coin.amount,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chia_wallet_sdk::{
        chia::puzzle_types::Memos,
        clvm_traits::{clvm_list, clvm_quote},
    };

    // Exercise Sage's own certainty check independently. The SDK now refuses
    // the noncanonical opcode before check_request reaches this point.
    #[test]
    fn intermediate_spend_must_be_certain_even_if_required() -> anyhow::Result<()> {
        for opcode in [vec![63], vec![0, 63], vec![1, 63]] {
            let mut ctx = SpendContext::new();
            let parent = Bytes32::new([1; 32]);
            let assertion = clvm_list!(Bytes::new(opcode.clone()), Bytes32::new([2; 32]));
            let puzzle = ctx.alloc(&clvm_quote!(clvm_list!(assertion)))?;
            let hash = ctx.tree_hash(puzzle).into();
            let funding = crate::quoted_spend(
                parent,
                100,
                Conditions::new().create_coin(hash, 100, Memos::None),
            )?;
            let intermediate = Coin::new(funding.coin.coin_id(), hash, 100);
            let id = intermediate.coin_id();
            let child = CoinSpend::new(
                intermediate,
                ctx.serialize(&puzzle)?,
                ctx.serialize(&NodePtr::NIL)?,
            );
            // Use a separate approved spend to require this coin, so the
            // funding puzzle doesn't depend on its own coin ID.
            let insist = crate::quoted_spend(
                Bytes32::new([3; 32]),
                1,
                Conditions::new().assert_concurrent_spend(id),
            )?;
            let approved = HashSet::from([funding.coin.coin_id(), insist.coin.coin_id()]);
            let inputs = Transaction::from_coin_spends(vec![funding, insist, child])?
                .inputs
                .into_iter()
                .map(OpenedInput::new)
                .collect::<Result<Vec<_>, _>>()?;
            let certain = CertainSpends::from_approved(approved, &inputs);
            if opcode == [63] {
                certain.require_spend(id)?;
            } else {
                assert_eq!(
                    certain.require_spend(id),
                    Err(VaultSafetyError::UncertainSpend(id))
                );
            }
        }
        Ok(())
    }
}
