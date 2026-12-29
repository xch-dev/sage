//! What the vault doesn't sign, so whoever submits a transaction can change it, or undo it later.

use chia_wallet_sdk::{
    chia::puzzle_types::cat::{EverythingWithSignatureTailArgs, GenesisByCoinIdTailArgs},
    clvm_traits::clvm_list,
    driver::ClawbackV2,
    puzzles::NFT_INTERMEDIATE_LAUNCHER,
};

use super::{
    token_rules::{accept, move_token, refuse},
    *,
};

const MERCHANT: Bytes32 = Bytes32::new([8; 32]);
const SOMEBODY: Bytes32 = Bytes32::new([9; 32]);

/// Pays 1000, and puts the other 9000 of a coin into something else that it has to be spent with.
/// Returns the vault's spend and that coin's, before what comes after.
fn put_change_into(
    test: &mut Test,
    ctx: &mut SpendContext,
    puzzle_hash: Bytes32,
) -> anyhow::Result<(Vec<CoinSpend>, Coin)> {
    let coin = test.sim.new_coin(test.address().tree_hash().into(), 10_000);
    let change = Coin::new(coin.coin_id(), puzzle_hash, 9000);
    let approval = test.use_coin(
        ctx,
        coin,
        Conditions::new()
            .create_coin(MERCHANT, 1000, Memos::None)
            .create_coin(puzzle_hash, 9000, Memos::None)
            .assert_concurrent_spend(change.coin_id()),
    )?;
    let coin_spends = test.custody(ctx, &[test.recreate(), approval, expires()])?;
    Ok((coin_spends, change))
}

/// A new token that gives the change back to the vault, unless it's spent in another way.
fn check_new_token(
    test: &mut Test,
    ctx: &mut SpendContext,
    rules: NodePtr,
    returned: NodePtr,
    conditions: Conditions,
    hidden_puzzle_hash: Option<Bytes32>,
) -> anyhow::Result<()> {
    let puzzle = ctx.alloc(&clvm_quote!(conditions.run_cat_tail(None, rules, returned)))?;
    let info = CatInfo::new(
        ctx.tree_hash(rules).into(),
        hidden_puzzle_hash,
        ctx.tree_hash(puzzle).into(),
    );
    let (mut coin_spends, coin) = put_change_into(test, ctx, info.puzzle_hash().into())?;
    Cat::spend_all(
        ctx,
        &[CatSpend::new(
            Cat::new(coin, None, info),
            Spend::new(puzzle, NodePtr::NIL),
        )],
    )?;
    coin_spends.extend(ctx.take());
    refuse(
        test,
        coin_spends,
        &VaultSafetyError::UncertainSpend(coin.coin_id()),
    );
    Ok(())
}

/// That a coin has to be spent doesn't say how, even if the vault creates it.
#[test]
fn test_change_that_has_to_be_spent() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();

    // These rules only give it back if the token's lineage proof is missing.
    let rules = ctx.alloc(&clvm_list!(3, 11, (), 95))?;
    let back = ctx.alloc(&Conditions::new().create_coin(address, 9000, Memos::None))?;
    check_new_token(&mut test, &mut ctx, rules, back, Conditions::new(), None)?;

    // These always do the same thing, but whoever issues the token could take it.
    let issuer = test.sim.bls(1);
    let rules = ctx.curry(EverythingWithSignatureTailArgs::new(issuer.pk))?;
    let hint = ctx.hint(address)?;
    check_new_token(
        &mut test,
        &mut ctx,
        rules,
        NodePtr::NIL,
        Conditions::new().create_coin(address, 9000, hint),
        Some(SOMEBODY),
    )
}

/// A coin that can only do one thing is fine to insist on.
#[test]
fn test_fixed_change_that_has_to_be_spent() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let puzzle = ctx.alloc(&clvm_quote!(Conditions::new().create_coin(
        address,
        9000,
        Memos::None
    )))?;
    let puzzle_hash = ctx.tree_hash(puzzle).into();
    let (mut coin_spends, coin) = put_change_into(&mut test, &mut ctx, puzzle_hash)?;
    ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;
    coin_spends.extend(ctx.take());
    accept(&test, coin_spends)
}

/// Whoever sends something with a take-back can still undo that.
#[test]
fn test_change_that_can_be_taken_back() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();

    for (sender, is_refused) in [(SOMEBODY, true), (address, false)] {
        let coin = test.sim.new_coin(address, 10_000);
        let clawback = ClawbackV2::new(sender, address, EXPIRES_AT, 9000, false);
        let memos = ctx.memos(&clvm_list!(address, clawback.memo()))?;
        let approval = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(MERCHANT, 1000, Memos::None)
                .create_coin(clawback.tree_hash().into(), 9000, memos),
        )?;
        let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

        if is_refused {
            refuse(&test, coin_spends, &VaultSafetyError::Retractable);
        } else {
            accept(&test, coin_spends)?;
        }
    }

    Ok(())
}

/// What NFTs are minted through only always does the same thing if its puzzle has all of the arguments.
#[test]
fn test_intermediate_launcher_without_arguments() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1001);
    let program = ctx.alloc(&Program::from(NFT_INTERMEDIATE_LAUNCHER.to_vec()))?;
    let puzzle = ctx.alloc(&clvm_list!(2, (1, program), 1))?;
    let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
    let approval = test.use_coin(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(MERCHANT, 1000, Memos::None)
            .create_coin(puzzle_hash, 1, Memos::None),
    )?;
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
    let solution = ctx.alloc(&clvm_list!(address, 1, 1))?;
    ctx.spend(
        Coin::new(coin.coin_id(), puzzle_hash, 1),
        Spend::new(puzzle, solution),
    )?;
    coin_spends.extend(ctx.take());
    refuse(&test, coin_spends, &VaultSafetyError::UncertainPayment);
    Ok(())
}

/// The vault can approve a coin that runs the rules of a token that's only issued once.
#[test]
fn test_approved_token_with_known_rules() -> anyhow::Result<()> {
    let test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let parent_coin_id = Bytes32::new([5; 32]);
    let rules = ctx.curry(GenesisByCoinIdTailArgs::new(parent_coin_id))?;
    let info = CatInfo::new(ctx.tree_hash(rules).into(), None, address);
    let coin = Coin::new(parent_coin_id, info.puzzle_hash().into(), 1);
    let approval = move_token(
        &test,
        &mut ctx,
        Cat::new(coin, None, info),
        Conditions::new().run_cat_tail(None, rules, NodePtr::NIL),
    )?;
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
    accept(&test, coin_spends)
}
