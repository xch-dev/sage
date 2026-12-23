//! Transactions that Sage didn't make.

use chia_wallet_sdk::{
    chia::puzzle_types::{
        LineageProof,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    driver::{CatInfo, CatSpend, IntermediateLauncher, NftMint, VaultTransaction},
    puzzles::{SETTLEMENT_PAYMENT_HASH, SINGLETON_LAUNCHER_HASH},
    types::{
        announcement_id, conditions::AssertPuzzleAnnouncement, payment_assertion,
        tree_hash_notarized_payment,
    },
};

use crate::MAX_REQUEST_DURATION;

use super::*;

type Request = Result<(CheckedVaultSpends, VaultTransaction), WalletError>;

const MERCHANT: Bytes32 = Bytes32::new([8; 32]);
const THIEF: Bytes32 = Bytes32::new([9; 32]);

fn payment(nonce: u8, puzzle_hash: Bytes32, amount: u64) -> NotarizedPayment {
    NotarizedPayment::new(
        Bytes32::new([nonce; 32]),
        vec![Payment::new(puzzle_hash, amount, Memos::None)],
    )
}

/// What a coin has to say to insist on a payment, in the asset with this puzzle hash.
fn insist_on(
    ctx: &SpendContext,
    settlement_puzzle_hash: Bytes32,
    payment: &NotarizedPayment,
) -> AssertPuzzleAnnouncement {
    payment_assertion(
        settlement_puzzle_hash,
        tree_hash_notarized_payment(ctx, payment),
    )
}

fn settle(
    ctx: &mut SpendContext,
    coin: Coin,
    payments: Vec<NotarizedPayment>,
) -> anyhow::Result<CoinSpend> {
    Ok(SettlementLayer.construct_coin_spend(
        ctx,
        coin,
        SettlementPaymentsSolution::new(payments),
    )?)
}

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

/// A coin can only pay the vault what it holds, unless the vault insists on it.
#[test]
fn test_requests_cant_show_money_that_isnt_there() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 10_000);

    for (paid_back, is_insisted_on, expected) in [
        (1000, false, None),
        (1001, false, Some(VaultSafetyError::UncertainPayment)),
        (1_000_000, false, Some(VaultSafetyError::UncertainPayment)),
        (1001, true, None),
        // The rest would go to whoever submits it.
        (999, false, Some(VaultSafetyError::LeftOver)),
        (999, true, Some(VaultSafetyError::LeftOver)),
    ] {
        let puzzle = ctx.alloc(&clvm_quote!(
            Conditions::new()
                .create_coin(address, paid_back, Memos::None)
                .create_coin_announcement(b"paid".to_vec().into())
        ))?;
        let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
        let between = Coin::new(coin.coin_id(), puzzle_hash, 1000);

        let mut conditions = Conditions::new()
            .create_coin(THIEF, 9000, Memos::None)
            .create_coin(puzzle_hash, 1000, Memos::None);
        if is_insisted_on {
            conditions =
                conditions.assert_coin_announcement(announcement_id(between.coin_id(), b"paid"));
        }

        let approval = test.use_coin(&mut ctx, coin, conditions)?;
        let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
        ctx.spend(between, Spend::new(puzzle, NodePtr::NIL))?;
        coin_spends.extend(ctx.take());
        let result = request(&test, coin_spends);

        if let Some(expected) = expected {
            assert_refused(result, &expected);
        } else {
            result?;
        }
    }

    Ok(())
}

/// A coin that isn't there could make up for the fee, so that a smaller one is shown.
#[test]
fn test_requests_cant_hide_the_fee() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 10_000);

    let approval = test.use_coin(&mut ctx, coin, Conditions::new().reserve_fee(10_000))?;
    let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    request(&test, coin_spends.clone())?;

    let made_up = ctx.alloc(&clvm_quote!(Conditions::new().create_coin(
        MERCHANT,
        9_999,
        Memos::None
    )))?;
    let puzzle_hash = ctx.tree_hash(made_up).into();
    ctx.spend(
        Coin::new(Bytes32::new([77; 32]), puzzle_hash, 0),
        Spend::new(made_up, NodePtr::NIL),
    )?;
    coin_spends.extend(ctx.take());
    assert_refused(request(&test, coin_spends), &VaultSafetyError::WrongFee);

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

    let conditions =
        Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000, Memos::None);
    let approval = test.use_coin(&mut ctx, coin, conditions.clone())?;
    let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    coin_spends.push(settle(&mut ctx, between, vec![payment(0, THIEF, 1000)])?);
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::UncertainRecipient,
    );

    // It's fine if the vault insists on that payment, or on getting something for it. Getting as
    // much back doesn't count.
    for (insists_on, is_allowed) in [
        (payment(0, THIEF, 1000), true),
        (payment(1, address, 1000), false),
        (payment(1, address, 1001), true),
    ] {
        let assertion = insist_on(&ctx, SETTLEMENT_PAYMENT_HASH.into(), &insists_on);
        let approval = test.use_coin(&mut ctx, coin, conditions.clone().with(assertion))?;
        let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
        coin_spends.push(settle(&mut ctx, between, vec![payment(0, THIEF, 1000)])?);

        if insists_on.payments[0].puzzle_hash == address {
            let incoming = test.sim.new_coin(
                SETTLEMENT_PAYMENT_HASH.into(),
                insists_on.payments[0].amount,
            );
            coin_spends.push(settle(&mut ctx, incoming, vec![insists_on])?);
        }

        let result = request(&test, coin_spends);

        if is_allowed {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainRecipient);
        }
    }

    Ok(())
}

/// Getting change back from what it offers isn't a trade, so the rest still has to go to whoever
/// it's shown to go to.
#[test]
fn test_change_doesnt_make_it_a_trade() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let settlement = Coin::new(coin.coin_id(), SETTLEMENT_PAYMENT_HASH.into(), 1000);
    let change = payment(1, address, 1);
    let rest = payment(2, MERCHANT, 999);

    for insists_on_both in [false, true] {
        let mut conditions = Conditions::new()
            .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000, Memos::None)
            .with(insist_on(&ctx, SETTLEMENT_PAYMENT_HASH.into(), &change));

        if insists_on_both {
            conditions = conditions.with(insist_on(&ctx, SETTLEMENT_PAYMENT_HASH.into(), &rest));
        }

        let approval = test.use_coin(&mut ctx, coin, conditions)?;
        let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
        coin_spends.push(settle(
            &mut ctx,
            settlement,
            vec![change.clone(), rest.clone()],
        )?);
        let result = request(&test, coin_spends);

        if insists_on_both {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainRecipient);
        }
    }

    Ok(())
}

/// The vault can insist on paying a coin that anyone can spend. Then it matters where that goes.
#[test]
fn test_insisted_payments_cant_be_passed_on() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let coin = test.sim.new_coin(test.address().tree_hash().into(), 1000);
    let settlement = Coin::new(coin.coin_id(), SETTLEMENT_PAYMENT_HASH.into(), 1000);

    let puzzle = ctx.alloc(&1)?;
    let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
    let between = Coin::new(settlement.coin_id(), puzzle_hash, 1000);
    let paid = payment(0, puzzle_hash, 1000);

    let conditions = Conditions::new()
        .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000, Memos::None)
        .with(insist_on(&ctx, SETTLEMENT_PAYMENT_HASH.into(), &paid));
    let approval = test.use_coin(&mut ctx, coin, conditions)?;
    let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    coin_spends.push(settle(&mut ctx, settlement, vec![paid])?);
    request(&test, coin_spends.clone())?;

    let solution = ctx.alloc(&Conditions::new().create_coin(MERCHANT, 1000, Memos::None))?;
    ctx.spend(between, Spend::new(puzzle, solution))?;
    let last = ctx.take().remove(0);

    for index in 0..=coin_spends.len() {
        let mut coin_spends = coin_spends.clone();
        coin_spends.insert(index, last.clone());
        assert_refused(
            request(&test, coin_spends),
            &VaultSafetyError::UncertainRecipient,
        );
    }

    Ok(())
}

/// A coin that can only pay the vault back doesn't have to do that, if it needs something else.
#[test]
fn test_requests_cant_hold_change_back() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 10_000);
    let coin_id = coin.coin_id();
    let back = Conditions::new().create_coin(address, 9_000, Memos::None);

    let announced = |message: &'static [u8]| announcement_id(coin_id, message);

    for (conditions, is_allowed) in [
        (back.clone(), true),
        (
            // That's only announced in the block where the vault's coin is spent. If this is left out
            // of it, it can't be made up for later.
            back.clone().assert_coin_announcement(announced(b"certain")),
            false,
        ),
        (
            back.clone().assert_coin_announcement(announced(b"other")),
            false,
        ),
        // The vault's coin doesn't make this kind of announcement.
        (
            back.clone()
                .assert_puzzle_announcement(announced(b"certain")),
            false,
        ),
        (back.clone().agg_sig_me(key(77).pk, vec![1].into()), false),
        (
            back.clone().assert_concurrent_spend(Bytes32::new([7; 32])),
            false,
        ),
        (back.clone().assert_seconds_absolute(EXPIRES_AT), false),
        (back.assert_my_amount(1), false),
    ] {
        let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
        let locked: Bytes32 = ctx.tree_hash(puzzle).into();
        let between = Coin::new(coin_id, locked, 9_000);

        let approval = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(MERCHANT, 1000, Memos::None)
                .create_coin(locked, 9_000, Memos::None)
                .create_coin_announcement(b"certain".to_vec().into()),
        )?;
        let mut coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
        ctx.spend(between, Spend::new(puzzle, NodePtr::NIL))?;
        coin_spends.extend(ctx.take());
        let result = request(&test, coin_spends);

        if is_allowed {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainPayment);
        }
    }

    Ok(())
}

/// A token that its issuer can take back isn't the same as one that they can't.
#[test]
fn test_requests_show_the_token_that_is_paid() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let asset_id = Bytes32::new([4; 32]);
    let revocable = Some(Bytes32::new([13; 32]));
    let paid = payment(3, address, 5000);
    let info = |hidden| CatInfo::new(asset_id, hidden, SETTLEMENT_PAYMENT_HASH.into());

    let assertion = insist_on(&ctx, info(revocable).puzzle_hash().into(), &paid);
    let approval = test.use_coin(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(MERCHANT, 1000, Memos::None)
            .with(assertion),
    )?;
    let coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;

    // The other payment is how it's known which token the vault asks for.
    for (hidden, is_allowed) in [(revocable, true), (None, false)] {
        let mut coin_spends = coin_spends.clone();

        for (hidden, payment, parent) in [
            (hidden, paid.clone(), 21),
            (revocable, payment(4, MERCHANT, 1), 22),
        ] {
            let amount = payment.payments[0].amount;
            let parent_inner_puzzle_hash = Bytes32::new([1; 32]);
            let parent = Coin::new(
                Bytes32::new([parent; 32]),
                CatInfo::new(asset_id, None, parent_inner_puzzle_hash)
                    .puzzle_hash()
                    .into(),
                amount,
            );
            let info = info(hidden);
            let proof = LineageProof {
                parent_parent_coin_info: parent.parent_coin_info,
                parent_inner_puzzle_hash,
                parent_amount: amount,
            };
            let cat = Cat::new(
                Coin::new(parent.coin_id(), info.puzzle_hash().into(), amount),
                Some(proof),
                info,
            );
            let inner = SettlementLayer
                .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
            Cat::spend_all(&mut ctx, &[CatSpend::new(cat, inner)])?;
            coin_spends.extend(ctx.take());
        }

        let result = request(&test, coin_spends);

        if is_allowed {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainPayment);
        }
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

    let payment = payment(0, address, 5000);
    let assertion = insist_on(&ctx, SETTLEMENT_PAYMENT_HASH.into(), &payment);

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
    coin_spends.push(settle(&mut ctx, incoming, vec![payment])?);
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

    // The launchers of these are worth nothing until the vault adds to them.
    let pair = test.sim.new_coin(address, 2);
    let mut conditions = Conditions::new();
    for index in 0..2 {
        let metadata = ctx.alloc_hashed(&())?;
        let (mint, _) = IntermediateLauncher::new(pair.coin_id(), index, 2)
            .create(&mut ctx)?
            .mint_nft(&mut ctx, &NftMint::new(metadata, address, 300, None))?;
        conditions = conditions.extend(mint);
    }
    let approval = test.use_coin(&mut ctx, pair, conditions)?;
    let coin_spends = test.everyday(&mut ctx, &[test.recreate(), approval, expires()])?;
    request(&test, coin_spends)?;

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
