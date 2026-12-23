//! Transactions that Sage didn't make.

use chia_wallet_sdk::{
    chia::puzzle_types::offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    driver::{NftMint, VaultTransaction},
    puzzles::{SETTLEMENT_PAYMENT_HASH, SINGLETON_LAUNCHER_HASH},
    types::{payment_assertion, tree_hash_notarized_payment},
};

use crate::MAX_REQUEST_DURATION;

use super::*;

type Request = Result<(CheckedVaultSpends, VaultTransaction), WalletError>;

const THIEF: Bytes32 = Bytes32::new([9; 32]);

fn request_at(test: &Test, coin_spends: Vec<CoinSpend>, now: u64) -> Request {
    let constants = AggSigConstants::from(&*TESTNET11_CONSTANTS);

    VaultCheck {
        launcher_id: test.launcher_id(),
        status: &test.status,
        keys: &[key(1).pk],
        agg_sig_constants: &constants,
        action: SPEND,
    }
    .check_request(coin_spends, 0..3, now)
}

fn request(test: &Test, coin_spends: Vec<CoinSpend>) -> Request {
    request_at(test, coin_spends, EXPIRES_AT - MAX_REQUEST_DURATION)
}

fn assert_refused(result: Request, expected: &VaultSafetyError) {
    match result {
        Err(WalletError::VaultSafety(error)) if error == *expected => {}
        Err(error) => panic!("expected {expected:?}, got {error:?}"),
        Ok(..) => panic!("expected {expected:?}, but it's allowed"),
    }
}

#[test]
fn test_requests_have_to_be_understood() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.everyday(&mut ctx, &conditions)?;
    let (_, transaction) = request(&test, coin_spends)?;
    assert_eq!(transaction.reserved_fee, 100);
    assert_eq!(transaction.spends.len(), 1);

    // A coin that isn't the vault's gets its approval, which could mean anything.
    let approved = ctx.alloc(&clvm_quote!(Conditions::new().reserve_fee(1)))?;
    let hash: Bytes32 = ctx.tree_hash(approved).into();
    let sender = ctx.alloc(&test.vault.coin.puzzle_hash)?;
    let puzzle = ctx.alloc(&clvm_quote!(Conditions::new().receive_message(
        VAULT_MESSAGE_MODE,
        hash.to_vec().into(),
        vec![sender],
    )))?;
    let puzzle_hash = ctx.tree_hash(puzzle).into();
    let coin = test.sim.new_coin(puzzle_hash, 1);
    ctx.spend(coin, Spend::new(puzzle, approved))?;
    let approval = message(&mut ctx, coin.coin_id(), &hash)?;
    let coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    test.check(SPEND, coin_spends.clone())?;
    let error = request(&test, coin_spends).expect_err("the coin isn't understood");
    assert!(
        matches!(
            error,
            WalletError::VaultSafety(VaultSafetyError::Unverifiable(_))
        ),
        "{error:?}"
    );

    // The parser only handles vaults that are worth a single mojo.
    let mut test = Test::with(VaultLayout::Active(config(1, 2)), 3)?;
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.everyday(&mut ctx, &conditions)?;
    test.check(SPEND, coin_spends.clone())?;
    assert!(matches!(
        request(&test, coin_spends),
        Err(WalletError::VaultSafety(VaultSafetyError::Unverifiable(_)))
    ));

    Ok(())
}

/// An app could show the change coming back from a coin that doesn't exist, and take it instead.
#[test]
fn test_requests_cant_leave_anything_over() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 10_000);

    let conditions = Conditions::new().create_coin(THIEF, 1, Memos::None);
    let approval = test.use_coin(&mut ctx, coin, conditions.clone())?;
    let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;

    // It isn't even shown as a fee once the other coin is there.
    assert_refused(
        request(&test, coin_spends.clone()),
        &VaultSafetyError::LeftOver,
    );

    let made_up = Coin::new(Bytes32::new([77; 32]), address, 0);
    test.use_coin(
        &mut ctx,
        made_up,
        Conditions::new().create_coin(address, 9_999, Memos::None),
    )?;
    coin_spends.extend(ctx.take());
    assert_refused(request(&test, coin_spends), &VaultSafetyError::LeftOver);

    // It's fine if it's a fee, since that can't be taken.
    let approval = test.use_coin(&mut ctx, coin, conditions.reserve_fee(9_999))?;
    let coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    request(&test, coin_spends)?;

    Ok(())
}

/// An app could show that it pays the vault, and leave that out of what it submits.
#[test]
fn test_requests_cant_show_uncertain_payments() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let mut coin_spends = test.everyday(&mut ctx, &conditions)?;

    let app = test.sim.bls(1_000_000);
    let address: Bytes32 = test.address().tree_hash().into();

    for (puzzle_hash, is_allowed) in [(THIEF, true), (address, false)] {
        StandardLayer::new(app.pk).spend(
            &mut ctx,
            app.coin,
            Conditions::new().create_coin(puzzle_hash, 1_000_000, Memos::None),
        )?;

        let mut coin_spends = coin_spends.clone();
        coin_spends.extend(ctx.take());

        if is_allowed {
            request(&test, coin_spends)?;
        } else {
            assert_refused(
                request(&test, coin_spends),
                &VaultSafetyError::UncertainPayment,
            );
        }
    }

    // A payment that nobody insists on, from a coin that doesn't exist.
    let payment = NotarizedPayment::new(
        Bytes32::default(),
        vec![Payment::new(address, 5000, Memos::None)],
    );
    let settlement = SettlementLayer.construct_coin_spend(
        &mut ctx,
        Coin::new(Bytes32::default(), SETTLEMENT_PAYMENT_HASH.into(), 5000),
        SettlementPaymentsSolution::new(vec![payment.clone()]),
    )?;
    coin_spends.push(settlement.clone());
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::UncertainPayment,
    );

    // It's certain once one of the vault's coins insists on it, but only that one payment.
    let coin = test.sim.new_coin(address, 1000);
    let assertion = payment_assertion(
        SETTLEMENT_PAYMENT_HASH.into(),
        tree_hash_notarized_payment(&ctx, &payment),
    );
    let approval = test.use_coin(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(THIEF, 1000, Memos::None)
            .with(assertion),
    )?;
    let conditions = [test.recreate(), approval, expires()];
    let mut coin_spends = test.everyday(&mut ctx, &conditions)?;
    coin_spends.push(settlement.clone());
    request(&test, coin_spends.clone())?;

    coin_spends.push(settlement);
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::UncertainPayment,
    );

    Ok(())
}

/// Whoever submits a transaction can change who gets what's in a coin that anyone can spend. So it
/// can't be shown as a payment to somebody, unless the vault gets something for it.
#[test]
fn test_requests_cant_show_replaceable_recipients() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let between = Coin::new(coin.coin_id(), SETTLEMENT_PAYMENT_HASH.into(), 1000);

    let payment = |to| {
        NotarizedPayment::new(
            Bytes32::default(),
            vec![Payment::new(to, 1000, Memos::None)],
        )
    };
    let pay = |ctx: &mut SpendContext, coin, to| {
        SettlementLayer.construct_coin_spend(
            ctx,
            coin,
            SettlementPaymentsSolution::new(vec![payment(to)]),
        )
    };

    let conditions =
        Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000, Memos::None);
    let approval = test.use_coin(&mut ctx, coin, conditions.clone())?;
    let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    coin_spends.push(pay(&mut ctx, between, THIEF)?);
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::UncertainRecipient,
    );

    // It's fine if the vault insists on that payment, or on being paid itself.
    let incoming = test.sim.new_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000);

    for insists_on in [THIEF, address] {
        let assertion = payment_assertion(
            SETTLEMENT_PAYMENT_HASH.into(),
            tree_hash_notarized_payment(&ctx, &payment(insists_on)),
        );
        let approval = test.use_coin(&mut ctx, coin, conditions.clone().with(assertion))?;
        let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
        coin_spends.push(pay(&mut ctx, between, THIEF)?);

        if insists_on == address {
            coin_spends.push(pay(&mut ctx, incoming, address)?);
        }

        request(&test, coin_spends)?;
    }

    Ok(())
}

/// In a trade, only what's offered is up for grabs, and not any other coins that the vault creates.
#[test]
fn test_trades_cant_show_other_replaceable_recipients() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let incoming = test.sim.new_coin(SETTLEMENT_PAYMENT_HASH.into(), 5000);

    let payment = NotarizedPayment::new(
        Bytes32::default(),
        vec![Payment::new(address, 5000, Memos::None)],
    );
    let assertion = payment_assertion(
        SETTLEMENT_PAYMENT_HASH.into(),
        tree_hash_notarized_payment(&ctx, &payment),
    );

    // Anyone can decide what this puzzle does.
    let puzzle = ctx.alloc(&1)?;
    let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
    let approval = test.use_coin(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(puzzle_hash, 1000, Memos::None)
            .with(assertion),
    )?;
    let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    coin_spends.push(SettlementLayer.construct_coin_spend(
        &mut ctx,
        incoming,
        SettlementPaymentsSolution::new(vec![payment]),
    )?);
    let solution = ctx.alloc(&Conditions::new().create_coin(THIEF, 1000, Memos::None))?;
    let created = Coin::new(coin.coin_id(), puzzle_hash, 1000);
    ctx.spend(created, Spend::new(puzzle, solution))?;
    coin_spends.extend(ctx.take());
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::UncertainRecipient,
    );

    Ok(())
}

/// Minting an NFT spends coins that the vault doesn't approve, but which can't do anything else.
#[test]
fn test_requests_can_mint_nfts() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1);

    for to in [address, THIEF] {
        let metadata = ctx.alloc_hashed(&())?;
        let (conditions, _) = Launcher::new(coin.coin_id(), 1)
            .mint_nft(&mut ctx, &NftMint::new(metadata, to, 300, None))?;
        let approval = test.use_coin(&mut ctx, coin, conditions)?;
        let coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
        request(&test, coin_spends)?;
    }

    // Without the launcher's announcement, somebody else could mint a different one.
    let metadata = ctx.alloc_hashed(&())?;
    let (_, nft) = Launcher::new(coin.coin_id(), 1)
        .mint_nft(&mut ctx, &NftMint::new(metadata, address, 300, None))?;
    let conditions = Conditions::new().create_coin(SINGLETON_LAUNCHER_HASH.into(), 1, Memos::None);
    let approval = test.use_coin(&mut ctx, coin, conditions)?;
    let coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    assert_eq!(nft.info.p2_puzzle_hash, address);
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::UncertainRecipient,
    );

    Ok(())
}

#[test]
fn test_requests_cant_last_for_long() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.everyday(&mut ctx, &conditions)?;

    let earliest = EXPIRES_AT - MAX_REQUEST_DURATION;
    request_at(&test, coin_spends.clone(), earliest)?;
    assert_refused(
        request_at(&test, coin_spends, earliest - 1),
        &VaultSafetyError::LateExpiration,
    );

    let mut conditions = test.send(&mut ctx)?;
    conditions[2] =
        Condition::AssertBeforeSecondsAbsolute(AssertBeforeSecondsAbsolute::new(u64::MAX));
    let coin_spends = test.everyday(&mut ctx, &conditions)?;
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::LateExpiration,
    );

    Ok(())
}
