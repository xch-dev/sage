//! A token's own rules, which are a program that decides when it can be issued or melted (its TAIL).
//!
//! Whoever approves the spend of a token decides whether that program runs, and with what solution. But
//! it also gets to see parts of the spend that nobody approves, such as where the coin says that it came
//! from. So one can be written to do something else once whoever submits the transaction changes those
//! parts. That includes what it creates, and which messages it receives.

use chia_wallet_sdk::{
    clvm_traits::FromClvm,
    clvmr::{Allocator, NodePtr, SExp},
    driver::{Cat, Puzzle},
    prelude::*,
    puzzles::{EVERYTHING_WITH_SIGNATURE_HASH, GENESIS_BY_COIN_ID_HASH},
    types::{Mod, puzzles::EverythingWithSingletonTailArgs, run_puzzle},
};

use crate::WalletError;

/// What a condition of the token's puzzle starts with if it runs the token's rules. It would create a
/// coin otherwise, but not with this amount.
const OPCODE: &[u8] = &[51];
const AMOUNT: &[u8] = &[0x8f];

/// Whether a coin is of a token, and its spend runs rules that could do something else than they do
/// now. Unless the vault issues the token itself, only the rules that everyone uses are known not to.
pub(super) fn has_unknown_rules(
    allocator: &mut Allocator,
    coin: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
) -> Result<bool, WalletError> {
    let rules = token_rules(allocator, coin, puzzle, solution)?;

    // All that these do is to check something, or to ask for a signature or a message.
    Ok(!rules.iter().all(|rules| {
        [
            GENESIS_BY_COIN_ID_HASH.into(),
            EVERYTHING_WITH_SIGNATURE_HASH.into(),
            EverythingWithSingletonTailArgs::mod_hash(),
        ]
        .contains(&rules.mod_hash())
    }))
}

/// Whether a coin is of a token, and its spend runs other rules than those of a token that the vault
/// issues. Those have the vault approve the amount, and can't do anything else.
pub(super) fn has_foreign_rules(
    allocator: &mut Allocator,
    launcher_id: Bytes32,
    coin: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
) -> Result<bool, WalletError> {
    let rules = token_rules(allocator, coin, puzzle, solution)?;

    // The token's puzzle would only run one of them.
    Ok(match rules.as_slice() {
        [] => false,
        [rules] => !are_vault_rules(allocator, launcher_id, *rules),
        _ => true,
    })
}

/// Whether these are the rules of a token that the vault issues.
pub(super) fn are_vault_rules(allocator: &Allocator, launcher_id: Bytes32, rules: Puzzle) -> bool {
    rules
        .as_curried()
        .filter(|curried| curried.mod_hash == EverythingWithSingletonTailArgs::mod_hash())
        .and_then(|curried| {
            EverythingWithSingletonTailArgs::from_clvm(allocator, curried.args).ok()
        })
        .is_some_and(|args| {
            // There could be more arguments than there should be.
            let expected = EverythingWithSingletonTailArgs::new(launcher_id, args.nonce);
            rules.curried_puzzle_hash() == expected.curry_tree_hash()
        })
}

/// The rules that the spend runs, if the coin is of a token.
pub(super) fn token_rules(
    allocator: &mut Allocator,
    coin: Coin,
    puzzle: Puzzle,
    solution: NodePtr,
) -> Result<Vec<Puzzle>, WalletError> {
    let Some(cat) = Cat::parse(allocator, coin, puzzle, solution)? else {
        return Ok(Vec::new());
    };

    let mut conditions = run_puzzle(allocator, cat.p2_puzzle.ptr(), cat.p2_solution)?;
    let mut rules = Vec::new();

    // The condition can be written so that the token's puzzle takes it for one of these, but the SDK
    // doesn't. So this goes by what the token's puzzle looks at.
    while let SExp::Pair(condition, rest) = allocator.sexp(conditions) {
        conditions = rest;

        let Ok((opcode, (_, (amount, (program, _))))) =
            <(NodePtr, (NodePtr, (NodePtr, (NodePtr, NodePtr))))>::from_clvm(allocator, condition)
        else {
            continue;
        };

        if is_atom(allocator, opcode, OPCODE) && is_atom(allocator, amount, AMOUNT) {
            rules.push(Puzzle::parse(allocator, program));
        }
    }

    Ok(rules)
}

fn is_atom(allocator: &Allocator, node: NodePtr, value: &[u8]) -> bool {
    matches!(allocator.sexp(node), SExp::Atom) && allocator.atom(node).as_ref() == value
}
