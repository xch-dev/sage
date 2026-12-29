//! Tokens with rules that could do something else on chain than in the transaction that's checked.

use chia_wallet_sdk::{
    chia::puzzle_types::{LineageProof, cat::GenesisByCoinIdTailArgs},
    clvm_traits::clvm_list,
    driver::CatInfo,
    types::puzzles::EverythingWithSingletonTailArgs,
};

use crate::MAX_REQUEST_DURATION;

use super::*;

const MERCHANT: Bytes32 = Bytes32::new([8; 32]);

fn check_request(test: &Test, coin_spends: Vec<CoinSpend>) -> Result<(), WalletError> {
    let constants = AggSigConstants::from(&*TESTNET11_CONSTANTS);
    VaultCheck {
        launcher_id: test.launcher_id(),
        status: &test.status,
        keys: &[key(1).pk],
        agg_sig_constants: &constants,
        genesis_challenge: constants.me(),
        action: SPEND,
    }
    .check_request(coin_spends, 0..3, EXPIRES_AT - MAX_REQUEST_DURATION)?;
    Ok(())
}

pub(super) fn accept(test: &Test, coin_spends: Vec<CoinSpend>) -> anyhow::Result<()> {
    Ok(check_request(test, coin_spends)?)
}

pub(super) fn refuse(test: &Test, coin_spends: Vec<CoinSpend>, expected: &VaultSafetyError) {
    match check_request(test, coin_spends) {
        Err(WalletError::VaultSafety(error)) => assert_eq!(&error, expected),
        Err(error) => panic!("expected {expected}, but got {error}"),
        Ok(()) => panic!("expected {expected}"),
    }
}

/// What the token's rules return is what they're given, but only if the coin has a parent that's of the
/// same token.
fn changing_rules(ctx: &mut SpendContext) -> anyhow::Result<NodePtr> {
    Ok(ctx.alloc(&clvm_list!(3, 5, 95, ()))?)
}

/// A coin of a token that the vault has.
fn token(test: &Test, ctx: &SpendContext, rules: NodePtr) -> Cat {
    let address: Bytes32 = test.address().tree_hash().into();
    let info = CatInfo::new(ctx.tree_hash(rules).into(), None, address);
    let parent = Coin::new(Bytes32::new([5; 32]), info.puzzle_hash().into(), 1);
    let proof = LineageProof {
        parent_parent_coin_info: parent.parent_coin_info,
        parent_inner_puzzle_hash: address,
        parent_amount: 1,
    };
    let coin = Coin::new(parent.coin_id(), info.puzzle_hash().into(), 1);
    Cat::new(coin, Some(proof), info)
}

/// Moves the token to the vault itself. Returns the condition that approves it.
pub(super) fn move_token(
    test: &Test,
    ctx: &mut SpendContext,
    cat: Cat,
    conditions: Conditions,
) -> anyhow::Result<Condition> {
    let hint = ctx.hint(cat.info.p2_puzzle_hash)?;
    let conditions = conditions.create_coin(cat.info.p2_puzzle_hash, cat.coin.amount, hint);
    let delegated = ctx.delegated_spend(conditions)?;
    let spend = test.address().spend(
        ctx,
        test.vault.info.custody_hash.into(),
        test.vault.coin.amount,
        delegated,
    )?;
    Cat::spend_all(ctx, &[CatSpend::new(cat, spend)])?;
    let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
    message(ctx, cat.coin.coin_id(), &hash)
}

/// Without the token's lineage proof, the rules could take what's approved in another transaction, or
/// not make a payment that they're shown to make.
#[test]
fn test_rules_of_an_approved_token() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let rules = changing_rules(&mut ctx)?;
    let cat = token(&test, &ctx, rules);

    let payment = ctx.alloc(&Conditions::new().create_coin(address, 5000, Memos::None))?;
    let own_rules = ctx.curry(EverythingWithSingletonTailArgs::new(
        test.launcher_id(),
        Bytes::default(),
    ))?;

    // The amount can be written in more than one way, and there can be more after the usual parts.
    let written_differently = ctx.alloc(&clvm_list!(51, (), -113, rules, payment, 1))?;
    // The token's puzzle only runs the last ones.
    let hidden = Conditions::new()
        .run_cat_tail(None, own_rules, NodePtr::NIL)
        .run_cat_tail(None, rules, payment);

    for conditions in [
        Conditions::new().run_cat_tail(None, rules, NodePtr::NIL),
        Conditions::new().run_cat_tail(None, rules, payment),
        Conditions::new().with(Condition::Other(written_differently)),
        hidden,
    ] {
        let approve_token = move_token(&test, &mut ctx, cat, conditions)?;
        let coin = test.sim.new_coin(address, 1000);
        let approve_coin = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new().create_coin(MERCHANT, 1000, Memos::None),
        )?;
        let conditions = [test.recreate(), approve_token, approve_coin, expires()];
        let coin_spends = test.custody(&mut ctx, &conditions)?;
        let unknown = VaultSafetyError::UnknownTokenRules(cat.coin.coin_id());
        refuse(&test, coin_spends.clone(), &unknown);
        test.refuse(SPEND, coin_spends, unknown);
    }

    Ok(())
}

/// The change could be put in a new token, whose rules show that it goes back to the vault.
#[test]
fn test_rules_of_a_new_token() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 10_000);

    // This goes by whether the coin comes with a proof.
    let rules = ctx.alloc(&clvm_list!(3, 11, 95, ()))?;
    let back = ctx.alloc(&Conditions::new().create_coin(address, 9000, Memos::None))?;
    let puzzle = ctx.alloc(&clvm_quote!(
        Conditions::new().run_cat_tail(None, rules, back)
    ))?;
    let info = CatInfo::new(
        ctx.tree_hash(rules).into(),
        None,
        ctx.tree_hash(puzzle).into(),
    );
    let approval = test.use_coin(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(MERCHANT, 1000, Memos::None)
            .create_coin(info.puzzle_hash().into(), 9000, Memos::None),
    )?;

    // Nothing makes sure that this proof is right.
    let proof = LineageProof {
        parent_parent_coin_info: Bytes32::default(),
        parent_inner_puzzle_hash: Bytes32::default(),
        parent_amount: 1,
    };
    let new_token = Cat::new(
        Coin::new(coin.coin_id(), info.puzzle_hash().into(), 9000),
        Some(proof),
        info,
    );
    Cat::spend_all(
        &mut ctx,
        &[CatSpend::new(new_token, Spend::new(puzzle, NodePtr::NIL))],
    )?;

    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
    refuse(&test, coin_spends, &VaultSafetyError::UncertainPayment);
    Ok(())
}

/// A token that can only be issued once has rules that can't do anything else.
#[test]
fn test_new_token_with_known_rules() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);

    let hint = ctx.hint(address)?;
    let rules = ctx.curry(GenesisByCoinIdTailArgs::new(coin.coin_id()))?;
    let (issue, _) = Cat::issue(
        &mut ctx,
        coin.coin_id(),
        None,
        1000,
        RunCatTail::new(None, rules, NodePtr::NIL),
        Conditions::new().create_coin(address, 1000, hint),
    )?;
    let approval = test.use_coin(&mut ctx, coin, issue)?;
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

    accept(&test, coin_spends)
}
