//! The ninth rule, which is about coins that the vault isn't the only one who can spend.

use std::collections::HashSet;

use chia_wallet_sdk::{
    clvm_traits::{FromClvm, match_quote},
    clvmr::{Allocator, NodePtr},
    driver::{Cat, Did, Nft, OptionContract, Puzzle},
    prelude::*,
    types::run_puzzle,
};
use indexmap::IndexMap;

use crate::{
    WalletError, parse_vault_address, run_usual_conditions,
    vault::{request::added_amounts, token_rules::has_unknown_rules},
};

use super::{Approval, Spends, VaultCheck, VaultSafetyError};

/// Who can spend a coin that the vault approves the spend of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Only the vault can, or the coin can only do one thing.
    Vault,
    /// The vault can, and so can whoever is able to take back this token.
    Issuer {
        asset_id: Bytes32,
        hidden_puzzle_hash: Bytes32,
    },
    /// Somebody else might be able to as well.
    Shared,
}

/// A coin that the vault approves the spend of.
#[derive(Debug)]
struct ApprovedCoin {
    coin: Coin,
    access: Access,
    /// The token that it's of, if it's one.
    asset_id: Option<Bytes32>,
    /// What its spend was approved to do.
    conditions: Vec<Condition>,
}

/// What a set of coins takes in, and what it creates.
#[derive(Debug, Default)]
struct Balance {
    input: i128,
    output: i128,
}

impl VaultCheck<'_> {
    /// Checks that whoever else can spend one of the coins could only change what happens to that
    /// coin. What the vault approves for a coin counts no matter how it's spent, so nothing else can
    /// be up to the coin. Returns the coins that only the vault can spend.
    pub(super) fn check_shared_coins(
        &self,
        allocator: &mut Allocator,
        spends: &Spends<'_>,
        approvals: &[Approval],
    ) -> Result<HashSet<Bytes32>, WalletError> {
        let coins = self.approved_coins(allocator, spends, approvals)?;

        let only_vault = coins
            .iter()
            .filter(|(_, coin)| coin.access == Access::Vault)
            .map(|(&coin_id, _)| coin_id)
            .collect::<HashSet<_>>();

        // If it's just one coin, or if they can all be taken back anyway, there's nothing else that
        // could be affected.
        let first_access = coins.values().next().map(|coin| coin.access);
        let is_one_issuer = matches!(first_access, Some(Access::Issuer { .. }))
            && coins.values().all(|coin| Some(coin.access) == first_access);

        if coins.len() <= 1 || is_one_issuer || only_vault.len() == coins.len() {
            return Ok(only_vault);
        }

        // The rest of the coins, which have to add up without the shared ones.
        let mut xch = Balance::default();
        let mut tokens = IndexMap::<Bytes32, Balance>::new();

        for (&coin_id, coin) in &coins {
            let created = created_amount(&coin.conditions);

            // Only the vault makes sure that other coins are spent.
            let is_harmless_condition = |condition: &Condition| match condition {
                Condition::AssertConcurrentSpend(other) => coins.contains_key(&other.coin_id),
                _ => only_affects_coin(condition),
            };

            if coin.access != Access::Vault {
                let is_harmless = match coin.access {
                    Access::Shared => {
                        created == i128::from(coin.coin.amount)
                            && coin.conditions.iter().all(is_harmless_condition)
                    }
                    // Whoever takes the token back can do the same with more of it.
                    _ => coin.conditions.iter().all(|condition| {
                        is_harmless_condition(condition) || condition.is_run_cat_tail()
                    }),
                };

                if !is_harmless {
                    return Err(VaultSafetyError::SharedCoin(coin_id).into());
                }

                continue;
            }

            let balance = coin
                .asset_id
                .map_or(&mut xch, |asset_id| tokens.entry(asset_id).or_default());

            balance.input += i128::from(coin.coin.amount);
            balance.output += created;
        }

        let coin_spends: Vec<CoinSpend> = spends.values().map(|&spend| spend.clone()).collect();

        for (asset_id, added) in added_amounts(&coin_spends, &only_vault)? {
            asset_id
                .map_or(&mut xch, |asset_id| tokens.entry(asset_id).or_default())
                .output += added;
        }

        // Another coin can insist on the fee as well, such as one that's part of a partial offer.
        // It's shown as the fee, no matter which one does.
        for spend in &coin_spends {
            xch.output += run_usual_conditions(spend)?
                .iter()
                .flatten()
                .filter_map(Condition::as_reserve_fee)
                .map(|fee| i128::from(fee.amount))
                .sum::<i128>();
        }

        let is_balanced = xch.input <= xch.output
            && tokens
                .values()
                .all(|balance| balance.input <= balance.output);

        if !is_balanced {
            return Err(VaultSafetyError::LeftOver.into());
        }

        Ok(only_vault)
    }

    fn approved_coins(
        &self,
        allocator: &mut Allocator,
        spends: &Spends<'_>,
        approvals: &[Approval],
    ) -> Result<IndexMap<Bytes32, ApprovedCoin>, WalletError> {
        let mut coins = IndexMap::<Bytes32, ApprovedCoin>::new();
        let mut has_conditions = HashSet::new();

        for approval in approvals {
            let coin_id = approval.coin_id;

            if !coins.contains_key(&coin_id) {
                let spend = spends
                    .get(&coin_id)
                    .ok_or(VaultSafetyError::MissingSpend(coin_id))?;
                coins.insert(coin_id, self.approved_coin(allocator, spend)?);
            }

            let Some(conditions) = approval.conditions else {
                continue;
            };

            // None of the puzzles that are recognized can do two of these at once.
            if !has_conditions.insert(coin_id) {
                return Err(VaultSafetyError::WrongApproval(coin_id).into());
            }

            // A puzzle that can only do one thing does that, no matter what's approved.
            if coins[&coin_id].conditions.is_empty() {
                coins[&coin_id].conditions = Vec::<Condition>::from_clvm(allocator, conditions)?;
            }
        }

        Ok(coins)
    }

    /// Finds out who can spend a coin. Unless that's certain, it's shared.
    fn approved_coin(
        &self,
        allocator: &mut Allocator,
        spend: &CoinSpend,
    ) -> Result<ApprovedCoin, WalletError> {
        let coin = spend.coin;
        let puzzle = spend.puzzle_reveal.to_clvm(allocator)?;
        let puzzle = Puzzle::parse(allocator, puzzle);
        let solution = spend.solution.to_clvm(allocator)?;

        if has_unknown_rules(allocator, coin, puzzle, solution)? {
            return Err(VaultSafetyError::UnknownTokenRules(coin.coin_id()).into());
        }

        let mut asset_id = None;
        let mut issuer = None;

        let p2 = if let Ok(Some(parsed)) = Cat::parse(allocator, coin, puzzle, solution) {
            let info = parsed.cat.info;
            asset_id = Some(info.asset_id);
            issuer = info
                .hidden_puzzle_hash
                .map(|hidden_puzzle_hash| Access::Issuer {
                    asset_id: info.asset_id,
                    hidden_puzzle_hash,
                });
            (!parsed.revoked).then_some((parsed.p2_puzzle, parsed.p2_solution))
        } else if let Ok(Some((_, puzzle, solution))) =
            Nft::parse(allocator, coin, puzzle, solution)
        {
            Some((puzzle, solution))
        } else if let Ok(Some((_, p2))) = Did::parse(allocator, coin, puzzle, solution) {
            p2
        } else if let Ok(Some((_, puzzle, solution))) =
            OptionContract::parse(allocator, coin, puzzle, solution)
        {
            Some((puzzle, solution))
        } else {
            Some((puzzle, solution))
        };

        let mut access = Access::Shared;
        let mut conditions = Vec::new();

        if let Some((puzzle, solution)) = p2 {
            let is_quoted = <match_quote!(NodePtr)>::from_clvm(allocator, puzzle.ptr()).is_ok();
            let is_address = parse_vault_address(allocator, puzzle)
                .is_some_and(|address| address.launcher_id == self.launcher_id);

            if is_quoted || is_address {
                access = issuer.unwrap_or(Access::Vault);
            }

            // Nothing else says what it does, since the vault only approves an amount.
            if is_quoted {
                let output = run_puzzle(allocator, puzzle.ptr(), solution)?;
                conditions = Vec::<Condition>::from_clvm(allocator, output)?;
            }
        }

        Ok(ApprovedCoin {
            coin,
            access,
            asset_id,
            conditions,
        })
    }
}

fn created_amount(conditions: &[Condition]) -> i128 {
    conditions
        .iter()
        .filter_map(Condition::as_create_coin)
        .map(|coin| i128::from(coin.amount))
        .sum()
}

/// Whether nothing else is lost if the coin's spend doesn't have this condition.
fn only_affects_coin(condition: &Condition) -> bool {
    matches!(
        condition,
        Condition::CreateCoin(_)
            | Condition::Remark(_)
            | Condition::CreateCoinAnnouncement(_)
            | Condition::CreatePuzzleAnnouncement(_)
            | Condition::AssertMyCoinId(_)
            | Condition::AssertMyParentId(_)
            | Condition::AssertMyPuzzleHash(_)
            | Condition::AssertMyAmount(_)
    )
}
