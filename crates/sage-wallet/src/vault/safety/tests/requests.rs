//! Transactions that Sage didn't make.

use std::collections::HashSet;

use chia_wallet_sdk::{
    chia::puzzle_types::{
        LineageProof, Proof,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
        singleton::SingletonArgs,
    },
    clvm_traits::clvm_list,
    driver::{
        CatInfo, CatSpend, ClawbackV2, HashedPtr, IntermediateLauncher, NftMint, SingletonInfo,
        VaultTransaction,
    },
    puzzles::{SETTLEMENT_PAYMENT_HASH, SINGLETON_LAUNCHER_HASH},
    types::{
        announcement_id, conditions::AssertPuzzleAnnouncement, payment_assertion,
        tree_hash_notarized_payment,
    },
};

use crate::{
    ChildKind, MAX_REQUEST_DURATION, RequestedTransaction, Transaction, TransactionInput,
    TransactionOutput, split_request,
};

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
        genesis_challenge: constants.me(),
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

/// What's shown for a request, given the puzzle hashes that are the vault's.
fn split(
    test: &Test,
    coin_spends: &[CoinSpend],
    own_puzzle_hashes: &[Bytes32],
) -> anyhow::Result<RequestedTransaction> {
    let received_coin_ids = Transaction::from_coin_spends(coin_spends.to_vec())?
        .inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .filter(|output| {
            let receiver = output.kind.receiver_custody_p2_puzzle_hash();
            own_puzzle_hashes.contains(&receiver.unwrap_or(output.coin.puzzle_hash))
        })
        .map(|output| output.coin.coin_id())
        .collect();

    Ok(split_request(
        test.launcher_id(),
        coin_spends.to_vec(),
        &received_coin_ids,
    )?)
}

/// The coins that are shown to go to whoever completes the trade.
fn traded_coin_ids(requested: &RequestedTransaction) -> HashSet<Bytes32> {
    outputs(&requested.certain.inputs)
        .filter(|output| output.is_shared)
        .map(|output| output.coin.coin_id())
        .collect()
}

fn outputs(inputs: &[TransactionInput]) -> impl Iterator<Item = &TransactionOutput> {
    inputs.iter().flat_map(|input| &input.outputs)
}

#[test]
fn test_requests_have_to_be_understood() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.custody(&mut ctx, &conditions)?;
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
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
    let coin_spends = test.custody(&mut ctx, &conditions)?;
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
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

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
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
    let mut coin_spends = test.custody(&mut ctx, &conditions)?;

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
    let mut coin_spends = test.custody(&mut ctx, &conditions)?;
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
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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

    for (asked, hidden, is_allowed) in [
        (None, None, true),
        (revocable, revocable, false),
        (revocable, None, false),
    ] {
        let assertion = insist_on(&ctx, info(asked).puzzle_hash().into(), &paid);
        let approval = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(MERCHANT, 1000, Memos::None)
                .with(assertion),
        )?;
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

        // The other payment is how it's known which token the vault asks for.
        for (hidden, payment, parent) in [
            (hidden, paid.clone(), 21),
            (asked, payment(4, MERCHANT, 1), 22),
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

        let shown = split(&test, &coin_spends, &[address])?;
        assert_eq!(shown.unguaranteed.len(), usize::from(!is_allowed));
        let result = request(&test, coin_spends);

        if is_allowed {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainPayment);
        }
    }

    Ok(())
}

/// An NFT, profile, or option that's part of an offer.
#[derive(Debug, Clone, Copy)]
enum Offered {
    Nft(Nft),
    Did(Did),
    Option(OptionContract),
}

impl Offered {
    fn all() -> [Self; 3] {
        let launcher_id = Bytes32::new([30; 32]);
        let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
        let other = Bytes32::new([31; 32]);

        [
            Self::Nft(offered(NftInfo::new(
                launcher_id,
                HashedPtr::NIL,
                other,
                None,
                THIEF,
                300,
                settlement,
            ))),
            Self::Did(offered(DidInfo::new(
                launcher_id,
                None,
                1,
                HashedPtr::NIL,
                settlement,
            ))),
            Self::Option(offered(OptionInfo::new(
                launcher_id,
                other,
                other,
                settlement,
            ))),
        ]
    }

    fn puzzle_hash(&self) -> Bytes32 {
        match self {
            Self::Nft(nft) => nft.coin.puzzle_hash,
            Self::Did(did) => did.coin.puzzle_hash,
            Self::Option(option) => option.coin.puzzle_hash,
        }
    }

    fn settle(
        &self,
        ctx: &mut SpendContext,
        payments: Vec<NotarizedPayment>,
    ) -> anyhow::Result<()> {
        let inner =
            SettlementLayer.construct_spend(ctx, SettlementPaymentsSolution::new(payments))?;

        match self {
            Self::Nft(nft) => {
                let _ = nft.spend(ctx, inner)?;
            }
            Self::Did(did) => {
                let _ = did.spend(ctx, inner)?;
            }
            Self::Option(option) => {
                let _ = option.spend(ctx, inner)?;
            }
        }

        Ok(())
    }
}

fn offered<I: SingletonInfo>(info: I) -> Singleton<I> {
    let parent_inner_puzzle_hash = Bytes32::new([1; 32]);
    let parent = Coin::new(
        Bytes32::new([32; 32]),
        SingletonArgs::curry_tree_hash(info.launcher_id(), parent_inner_puzzle_hash.into()).into(),
        1,
    );
    let proof = LineageProof {
        parent_parent_coin_info: parent.parent_coin_info,
        parent_inner_puzzle_hash,
        parent_amount: 1,
    };

    Singleton::new(
        Coin::new(parent.coin_id(), info.puzzle_hash().into(), 1),
        Proof::Lineage(proof),
        info,
    )
}

/// Only an odd amount is the NFT, profile, or option itself. An even amount is XCH that its coin
/// pays out, and whoever offered it can keep it.
#[test]
fn test_even_payments_arent_the_asset() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 100);
    let incoming = test.sim.new_coin(SETTLEMENT_PAYMENT_HASH.into(), 2);
    let created = Coin::new(coin.coin_id(), SETTLEMENT_PAYMENT_HASH.into(), 100);
    let hint = ctx.hint(address)?;
    let returned = NotarizedPayment::new(
        Bytes32::default(),
        vec![Payment::new(THIEF, 1, ctx.hint(THIEF)?)],
    );

    for offered in Offered::all() {
        for (amounts, is_paid_in_xch) in [
            (vec![1], false),
            (vec![2], false),
            (vec![2], true),
            (vec![2, 2], false),
            (vec![2, 1], false),
        ] {
            let has_asset = amounts.contains(&1);
            let is_nft = matches!(offered, Offered::Nft(_));
            let paid = NotarizedPayment::new(
                coin.coin_id(),
                amounts
                    .iter()
                    .map(|&amount| Payment::new(address, amount, hint))
                    .collect(),
            );

            let mut conditions = Conditions::new()
                .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 100, Memos::None)
                .with(insist_on(&ctx, offered.puzzle_hash(), &paid));

            // The same payment from another coin doesn't make up for it.
            if is_paid_in_xch {
                conditions =
                    conditions.with(insist_on(&ctx, SETTLEMENT_PAYMENT_HASH.into(), &paid));
            }

            let approval = test.use_coin(&mut ctx, coin, conditions)?;
            let mut coin_spends =
                test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

            let mut payments = vec![paid.clone()];
            if !has_asset {
                payments.push(returned.clone());
            }
            offered.settle(&mut ctx, payments)?;
            coin_spends.extend(ctx.take());
            coin_spends.push(settle(&mut ctx, created, vec![payment(0, THIEF, 90)])?);
            if is_paid_in_xch {
                coin_spends.push(settle(&mut ctx, incoming, vec![paid])?);
            }

            // What's shown to the user goes by this. A DID that's paid to a plain address isn't one
            // anymore.
            let shown = Transaction::from_coin_spends(coin_spends.clone())?;
            for output in shown
                .inputs
                .iter()
                .filter(|input| input.coin_spend.coin.puzzle_hash == offered.puzzle_hash())
                .flat_map(|input| &input.outputs)
            {
                assert_eq!(
                    matches!(output.kind, ChildKind::Unknown),
                    output.coin.amount % 2 == 0 || matches!(offered, Offered::Did(_)),
                    "{output:?}"
                );
            }

            let result = request(&test, coin_spends);

            // The rest isn't what the vault insists on. An option's coin doesn't pay out XCH at all.
            let has_other_payment = match offered {
                Offered::Nft(_) => false,
                Offered::Did(_) => amounts != [1] && !is_paid_in_xch,
                Offered::Option(_) => has_asset,
            };

            if is_nft && amounts != [1] {
                // The SDK requires exactly one odd payment. Even a valid
                // NFT payment accompanied by an even amount is rejected.
                assert_refused(
                    result,
                    &VaultSafetyError::Unverifiable(
                        WalletError::Driver(DriverError::UnsupportedSingletonPayment).to_string(),
                    ),
                );
            } else if is_nft {
                result?;
            } else if has_other_payment {
                assert_refused(result, &VaultSafetyError::UncertainPayment);
            } else {
                // It isn't a trade, so it matters who gets what the vault sends.
                assert_refused(result, &VaultSafetyError::UncertainRecipient);
            }
        }
    }

    Ok(())
}

/// An app can add what an offer asks for, which isn't a coin that pays anything.
#[test]
fn test_requested_nfts_arent_payments() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 100);

    for offered in Offered::all() {
        for amount in [1, 2] {
            let paid = payment(3, address, amount);
            let assertion = insist_on(&ctx, offered.puzzle_hash(), &paid);
            let approval = test.use_coin(
                &mut ctx,
                coin,
                Conditions::new()
                    .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 100, Memos::None)
                    .with(assertion),
            )?;
            let mut coin_spends =
                test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

            offered.settle(&mut ctx, vec![paid.clone(), payment(0, THIEF, 1)])?;
            let mut placeholder = ctx.take().remove(0);
            placeholder.coin = Coin::new(Bytes32::default(), offered.puzzle_hash(), 0);
            placeholder.solution = ctx.serialize(&SettlementPaymentsSolution::new(vec![paid]))?;
            coin_spends.push(placeholder);

            let result = request(&test, coin_spends);
            assert!(result.is_err(), "{offered:?} {amount}");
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
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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

/// Whoever a trade's money goes to can be somebody else than what's shown, unless the vault insists on
/// it. One worthless token is enough to make something a trade.
#[test]
fn test_recipients_that_can_be_replaced() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let coin = test.sim.new_coin(address, 10_000);
    let incoming = test.sim.new_coin(settlement, 20_000);
    let price = payment(1, address, 20_000);
    let paid = payment(2, MERCHANT, 5000);
    let clawback = ClawbackV2::new(THIEF, MERCHANT, EXPIRES_AT, 100, false);
    let memos = ctx.memos(&clvm_list!(MERCHANT, clawback.memo()))?;
    let retractable = NotarizedPayment::new(
        Bytes32::new([3; 32]),
        vec![Payment::new(clawback.tree_hash().into(), 100, memos)],
    );
    let anyone = ctx.alloc(&1)?;
    let anyone_hash: Bytes32 = ctx.tree_hash(anyone).into();

    let conditions = Conditions::new()
        .create_coin(settlement, 6000, Memos::None)
        .create_coin(settlement, 4000, Memos::None)
        .with(insist_on(&ctx, settlement, &price))
        .with(insist_on(&ctx, settlement, &paid))
        .with(insist_on(&ctx, settlement, &retractable));
    let approval = test.use_coin(&mut ctx, coin, conditions)?;
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

    let first = Coin::new(coin.coin_id(), settlement, 6000);
    let second = Coin::new(coin.coin_id(), settlement, 4000);
    let between = Coin::new(second.coin_id(), anyone_hash, 4000);
    coin_spends.push(settle(&mut ctx, incoming, vec![price])?);
    coin_spends.push(settle(
        &mut ctx,
        first,
        vec![paid, retractable, payment(4, MERCHANT, 900)],
    )?);
    coin_spends.push(settle(
        &mut ctx,
        second,
        vec![payment(5, anyone_hash, 4000)],
    )?);
    let solution = ctx.alloc(&Conditions::new().create_coin(MERCHANT, 4000, Memos::None))?;
    ctx.spend(between, Spend::new(anyone, solution))?;
    coin_spends.extend(ctx.take());

    let traded = traded_coin_ids(&split(&test, &coin_spends, &[address])?);
    let child = |parent: Coin, puzzle_hash, amount| {
        Coin::new(parent.coin_id(), puzzle_hash, amount).coin_id()
    };
    assert_eq!(
        traded,
        HashSet::from([
            // It's shown to be for the merchant, but the thief can take it back.
            child(first, clawback.tree_hash().into(), 100),
            child(first, MERCHANT, 900),
            between.coin_id(),
            child(between, MERCHANT, 4000),
        ])
    );
    request(&test, coin_spends)?;

    // Without a trade, everything is what it seems.
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    let requested = split(&test, &coin_spends, &[address])?;
    assert!(traded_coin_ids(&requested).is_empty());
    assert!(requested.unguaranteed.is_empty());

    Ok(())
}

/// Somebody else's coins can pay the vault, but whoever submits the transaction can leave them out.
#[test]
fn test_payments_that_arent_guaranteed() -> anyhow::Result<()> {
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let incoming = test.sim.new_coin(settlement, 5000);
    let other = test.sim.new_coin(settlement, 700);
    let price = payment(3, address, 5000);
    let extra = payment(4, address, 600);
    let price_id = Coin::new(incoming.coin_id(), address, 5000).coin_id();
    let extra_id = Coin::new(other.coin_id(), address, 600).coin_id();
    let change_id = Coin::new(coin.coin_id(), address, 300).coin_id();
    let ids = |inputs: &[TransactionInput]| -> HashSet<Bytes32> {
        outputs(inputs)
            .map(|output| output.coin.coin_id())
            .collect()
    };

    for has_price in [false, true] {
        for has_extra in [false, true] {
            // Without a trade, the vault only gets its change back.
            let mut conditions = Conditions::new()
                .create_coin(address, 300, Memos::None)
                .reserve_fee(100);
            conditions = if has_price {
                conditions
                    .create_coin(settlement, 600, Memos::None)
                    .with(insist_on(&ctx, settlement, &price))
            } else {
                conditions.create_coin(MERCHANT, 600, Memos::None)
            };
            let approval = test.use_coin(&mut ctx, coin, conditions)?;
            let mut coin_spends =
                test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

            if has_price {
                let offered = Coin::new(coin.coin_id(), settlement, 600);
                coin_spends.push(settle(&mut ctx, offered, vec![payment(5, MERCHANT, 600)])?);
                coin_spends.push(settle(&mut ctx, incoming, vec![price.clone()])?);
            }

            if has_extra {
                coin_spends.push(settle(&mut ctx, other, vec![extra.clone()])?);
            }

            let requested = split(&test, &coin_spends, &[address])?;
            let certain = ids(&requested.certain.inputs);
            let unguaranteed = ids(&requested.unguaranteed);

            assert!(certain.contains(&change_id));
            assert_eq!(certain.contains(&price_id), has_price);
            assert!(!certain.contains(&extra_id));
            assert_eq!(
                unguaranteed,
                if has_extra {
                    HashSet::from([extra_id])
                } else {
                    HashSet::new()
                }
            );

            // The vault doesn't sign anything that shows a payment which might not happen.
            if has_extra {
                assert_refused(
                    request(&test, coin_spends),
                    &VaultSafetyError::UncertainPayment,
                );
            } else {
                request(&test, coin_spends)?;
            }
        }
    }

    // A payment can't hide that the vault leaves something for whoever submits the transaction.
    let conditions = Conditions::new().create_coin(MERCHANT, 400, Memos::None);
    let approval = test.use_coin(&mut ctx, coin, conditions)?;
    let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
    coin_spends.push(settle(&mut ctx, other, vec![payment(6, address, 1300)])?);
    let requested = split(&test, &coin_spends, &[address])?;
    assert_eq!(requested.certain.actual_fee, Some(600));
    assert_eq!(outputs(&requested.unguaranteed).count(), 1);
    assert_refused(request(&test, coin_spends), &VaultSafetyError::LeftOver);

    // If the vault doesn't approve anything, it doesn't insist on anything either.
    let coin_spends = vec![settle(&mut ctx, incoming, vec![price])?];
    let requested = split(&test, &coin_spends, &[address])?;
    assert_eq!(ids(&requested.unguaranteed), HashSet::from([price_id]));
    assert!(requested.certain.inputs.is_empty());

    Ok(())
}

/// The review shows who a payment is for, which it isn't if somebody else can take it back.
#[test]
fn test_payments_cant_be_taken_back_by_others() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 10_000);
    let vault_id = test.launcher_id();
    let asset_id = Bytes32::new([4; 32]);

    for (sender, is_allowed) in [(address, true), (THIEF, false)] {
        let clawback = ClawbackV2::new(sender, MERCHANT, EXPIRES_AT, 9000, false);
        let memos = ctx.memos(&clvm_list!(MERCHANT, clawback.memo()))?;
        let conditions = Conditions::new()
            .create_coin(clawback.tree_hash().into(), 9000, memos)
            .reserve_fee(1000);
        let approval = test.use_coin(&mut ctx, coin, conditions)?;
        let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
        let result = request(&test, coin_spends);

        if is_allowed {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::Retractable);
        }

        // The same goes for a token, which says who it's for in its first memo.
        let clawback = ClawbackV2::new(sender, MERCHANT, EXPIRES_AT, 9000, true);
        let memos = ctx.memos(&clvm_list!(MERCHANT, clawback.memo()))?;
        let info = CatInfo::new(asset_id, None, address);
        let parent_inner_puzzle_hash = Bytes32::new([1; 32]);
        let parent = Coin::new(
            Bytes32::new([2; 32]),
            CatInfo::new(asset_id, None, parent_inner_puzzle_hash)
                .puzzle_hash()
                .into(),
            9000,
        );
        let proof = LineageProof {
            parent_parent_coin_info: parent.parent_coin_info,
            parent_inner_puzzle_hash,
            parent_amount: 9000,
        };
        let token = Coin::new(parent.coin_id(), info.puzzle_hash().into(), 9000);
        let delegated = ctx.delegated_spend(Conditions::new().create_coin(
            clawback.tree_hash().into(),
            9000,
            memos,
        ))?;
        let spend = P2Singleton::new(vault_id, 0).spend(
            &mut ctx,
            test.vault.info.custody_hash.into(),
            1,
            delegated,
        )?;
        let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
        Cat::spend_all(
            &mut ctx,
            &[CatSpend::new(Cat::new(token, Some(proof), info), spend)],
        )?;
        let approval = message(&mut ctx, token.coin_id(), &hash)?;
        let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
        let result = request(&test, coin_spends);

        if is_allowed {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::Retractable);
        }
    }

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
        let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
    request(&test, coin_spends)?;

    // Without the launcher's announcement, somebody else could mint a different one.
    let metadata = ctx.alloc_hashed(&())?;
    let (_, nft) = Launcher::new(coin.coin_id(), 1)
        .mint_nft(&mut ctx, &NftMint::new(metadata, address, 300, None))?;
    let conditions = Conditions::new().create_coin(SINGLETON_LAUNCHER_HASH.into(), 1, Memos::None);
    let approval = test.use_coin(&mut ctx, coin, conditions)?;
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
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
    let coin_spends = test.custody(&mut ctx, &conditions)?;

    let earliest = EXPIRES_AT - MAX_REQUEST_DURATION;
    request_at(&test, coin_spends.clone(), earliest)?;
    assert_refused(
        request_at(&test, coin_spends, earliest - 1),
        &VaultSafetyError::LateExpiration,
    );

    let mut conditions = test.send(&mut ctx)?;
    conditions[2] =
        Condition::AssertBeforeSecondsAbsolute(AssertBeforeSecondsAbsolute::new(u64::MAX));
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    assert_refused(
        request(&test, coin_spends),
        &VaultSafetyError::LateExpiration,
    );

    Ok(())
}

/// XCH that goes into a profile isn't a payment, whatever kind of profile it is.
#[test]
fn test_requests_cant_move_xch_into_a_did() -> anyhow::Result<()> {
    for recovery_list_hash in [None, Some(Bytes32::new([5; 32]))] {
        let mut test = Test::new()?;
        let mut ctx = SpendContext::new();
        let address: Bytes32 = test.address().tree_hash().into();
        let coin = test.sim.new_coin(address, 1000);
        let alice = test.sim.bls(1);
        let (create, did) = Launcher::new(alice.coin.coin_id(), 1).create_eve_did(
            &mut ctx,
            address,
            recovery_list_hash,
            1,
            HashedPtr::NIL,
        )?;
        StandardLayer::new(alice.pk).spend(&mut ctx, alice.coin, create)?;
        test.sim.spend_coins(ctx.take(), &[alice.sk])?;

        let left_over = test.use_coin(&mut ctx, coin, Conditions::new())?;
        let hint = ctx.hint(address)?;
        let delegated = ctx.delegated_spend(Conditions::new().create_coin(
            did.info.inner_puzzle_hash().into(),
            1001,
            hint,
        ))?;
        let spend = test.address().spend(
            &mut ctx,
            test.vault.info.custody_hash.into(),
            test.vault.coin.amount,
            delegated,
        )?;
        let _ = did.spend(&mut ctx, spend)?;
        let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
        let approval = message(&mut ctx, did.coin.coin_id(), &hash)?;
        let coin_spends =
            test.custody(&mut ctx, &[test.recreate(), left_over, approval, expires()])?;

        // It would be valid otherwise.
        test.check(SPEND, coin_spends.clone())?;
        let error = request(&test, coin_spends).expect_err("the review can't show this");
        assert!(
            matches!(
                error,
                WalletError::VaultSafety(VaultSafetyError::Unverifiable(_))
            ),
            "{error:?}"
        );
    }

    Ok(())
}

/// If the vault doesn't insist on what a coin in between does, that has to be possible later too.
#[test]
fn test_coins_in_between_can_be_spent() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let announcement = |size| Bytes::from(vec![1; size]);
    let back = |amount| Conditions::new().create_coin(address, amount, Memos::None);
    let large = ctx.new_atom(&vec![1; 50_000])?;

    // This only costs too much after the 3.0 hard fork.
    let many = (0..8000u32)
        .map(|value| ctx.alloc(&value))
        .collect::<Result<Vec<_>, _>>()?;
    let many = ctx.alloc(&many)?;

    for (conditions, is_possible) in [
        (back(1000), true),
        (
            back(1000).create_coin_announcement(announcement(1024)),
            true,
        ),
        (
            back(1000).create_coin_announcement(announcement(1025)),
            false,
        ),
        (back(500).create_coin(address, 500, Memos::None), false),
        (
            back(1000).extend((0..1025).map(|_| {
                Condition::CreateCoinAnnouncement(CreateCoinAnnouncement::new(announcement(1)))
            })),
            false,
        ),
        (back(1000).remark(large), false),
        (back(1000).remark(many), false),
    ] {
        let coin = test.sim.new_coin(address, 1000);
        let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
        let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
        let between = Coin::new(coin.coin_id(), puzzle_hash, 1000);
        let approval = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new().create_coin(puzzle_hash, 1000, Memos::None),
        )?;
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
        ctx.spend(between, Spend::new(puzzle, NodePtr::NIL))?;
        coin_spends.extend(ctx.take());

        let result = request(&test, coin_spends);

        if is_possible {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainPayment);
        }
    }

    Ok(())
}

/// An NFT could have a program for its metadata that takes up more memory than nodes allow.
#[test]
fn test_nfts_in_between_can_be_spent() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();

    for (rounds, is_possible) in [(0, true), (20_000, false)] {
        let coin = test.sim.new_coin(address, 1001);

        // Makes a lot of pairs that aren't used, again and again until there are no rounds left.
        let mut pairs = ctx.one();
        for _ in 0..20 {
            pairs = ctx.alloc(&clvm_list!(4, 1, pairs))?;
        }
        let next = clvm_list!(2, 2, clvm_list!(4, 2, clvm_list!(17, 3, clvm_quote!(1))));
        let again = ctx.alloc(&clvm_list!(4, pairs, next))?;
        let round = ctx.alloc(&clvm_list!(
            2,
            clvm_list!(3, 3, clvm_quote!(again), clvm_quote!(())),
            1
        ))?;
        let waste = clvm_list!(
            2,
            clvm_quote!(round),
            clvm_list!(4, clvm_quote!(round), clvm_quote!(rounds))
        );

        // It returns the same metadata and program.
        let updater = ctx.alloc(&clvm_list!(
            4,
            clvm_list!(4, 2, clvm_list!(4, 5, ())),
            clvm_list!(4, clvm_list!(6, clvm_list!(4, waste, ())), ())
        ))?;
        let updater_hash = ctx.tree_hash(updater).into();

        let hint = ctx.hint(address)?;
        let conditions = Conditions::new()
            .create_coin(address, 1, hint)
            .create_coin(address, 1000, Memos::None)
            .update_nft_metadata(updater, NodePtr::NIL);
        let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let metadata = ctx.alloc_hashed(&())?;
        let (launch, nft) = Launcher::new(coin.coin_id(), 1001).mint_eve_nft(
            &mut ctx,
            puzzle_hash,
            metadata,
            updater_hash,
            address,
            0,
        )?;
        let _ = nft.spend(&mut ctx, Spend::new(puzzle, NodePtr::NIL))?;

        let approval = test.use_coin(&mut ctx, coin, launch)?;
        let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
        let result = request(&test, coin_spends);

        if is_possible {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UncertainPayment);
        }
    }

    Ok(())
}

/// An NFT can have the same puzzle again later in the same transaction. Both of its coins make the
/// announcement that the vault insists on then, so the second one could be left out.
#[test]
fn test_nft_with_the_same_puzzle_twice() -> anyhow::Result<()> {
    for is_repeated in [false, true] {
        let mut test = Test::new()?;
        let mut ctx = SpendContext::new();
        let address: Bytes32 = test.address().tree_hash().into();
        let coin = test.sim.new_coin(address, 1001);
        let message = Bytes::from(vec![5]);

        let hint = ctx.hint(address)?;
        let puzzle = ctx.alloc(&clvm_quote!(
            Conditions::new()
                .create_coin(address, 1, hint)
                .create_coin(address, 1000, Memos::None)
                .create_puzzle_announcement(message.clone())
        ))?;
        let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
        let repeated = Spend::new(puzzle, NodePtr::NIL);
        let metadata = ctx.alloc_hashed(&())?;
        let (launch, first) = Launcher::new(coin.coin_id(), 1).mint_eve_nft(
            &mut ctx,
            puzzle_hash,
            metadata,
            Bytes32::default(),
            address,
            0,
        )?;
        let conditions = launch
            .create_coin(MERCHANT, 1000, Memos::None)
            .assert_concurrent_spend(first.coin.coin_id())
            .assert_puzzle_announcement(announcement_id(first.coin.puzzle_hash, message));
        let mut approvals = vec![test.recreate(), test.use_coin(&mut ctx, coin, conditions)?];
        let second = first.spend(&mut ctx, repeated)?;

        // Somebody else adds what the NFT pays.
        let anyone = ctx.alloc(&1)?;
        let anyone_hash = ctx.tree_hash(anyone).into();
        let incoming = test.sim.new_coin(anyone_hash, 2000);
        ctx.spend(incoming, Spend::new(anyone, NodePtr::NIL))?;

        if is_repeated {
            let hint = ctx.hint(puzzle_hash)?;
            let delegated =
                ctx.delegated_spend(Conditions::new().create_coin(puzzle_hash, 1, hint))?;
            let approved: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
            let spend = test.address().spend(
                &mut ctx,
                test.vault.info.custody_hash.into(),
                test.vault.coin.amount,
                delegated,
            )?;
            approvals.push(super::message(&mut ctx, second.coin.coin_id(), &approved)?);
            let third = second.spend(&mut ctx, spend)?;
            assert_eq!(third.coin.puzzle_hash, first.coin.puzzle_hash);
            let _ = third.spend(&mut ctx, repeated)?;
        }

        approvals.push(expires());
        let coin_spends = test.custody(&mut ctx, &approvals)?;
        let result = request(&test, coin_spends);

        if is_repeated {
            assert_refused(result, &VaultSafetyError::UncertainPayment);
        } else {
            result?;
        }
    }

    Ok(())
}

/// A coin in between can insist on the price, but only with a condition that nodes know too.
#[test]
fn test_conditions_in_between_are_written_the_usual_way() -> anyhow::Result<()> {
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();

    for (opcode, is_usual) in [(vec![63], true), (vec![0, 63], false), (vec![1, 63], false)] {
        let mut test = Test::new()?;
        let mut ctx = SpendContext::new();
        let address: Bytes32 = test.address().tree_hash().into();
        let coin = test.sim.new_coin(address, 1000);
        let incoming = test.sim.new_coin(settlement, 5000);

        let price = payment(3, address, 5000);
        let assertion = insist_on(&ctx, settlement, &price);
        let opcode = ctx.new_atom(&opcode)?;
        let assertion = ctx.alloc(&clvm_list!(opcode, assertion.announcement_id))?;
        let puzzle = ctx.alloc(&clvm_quote!(
            Conditions::new()
                .create_coin(settlement, 1000, Memos::None)
                .with(Condition::Other(assertion))
        ))?;
        let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
        let between = Coin::new(coin.coin_id(), puzzle_hash, 1000);

        let approval = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(puzzle_hash, 1000, Memos::None)
                .assert_concurrent_spend(between.coin_id()),
        )?;
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
        ctx.spend(between, Spend::new(puzzle, NodePtr::NIL))?;
        coin_spends.extend(ctx.take());

        let offered = Coin::new(between.coin_id(), settlement, 1000);
        coin_spends.push(settle(
            &mut ctx,
            offered,
            vec![payment(3, MERCHANT, offered.amount)],
        )?);
        coin_spends.push(settle(&mut ctx, incoming, vec![price])?);

        let result = request(&test, coin_spends);

        if is_usual {
            result?;
        } else {
            assert_refused(
                result,
                &VaultSafetyError::Unverifiable(
                    WalletError::Driver(DriverError::InvalidDelegatedSpendFormat).to_string(),
                ),
            );
        }
    }

    Ok(())
}

/// What a coin does can share its parts, so that it would take forever to go through all of it.
#[test]
fn test_conditions_can_share_their_parts() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let mut coin_spends = test.custody(&mut ctx, &conditions)?;

    let mut shared = ctx.alloc(&clvm_quote!(5))?;
    for _ in 0..60 {
        shared = ctx.alloc(&clvm_list!(2, clvm_quote!(clvm_list!(4, 1, 1)), shared))?;
    }
    let puzzle = ctx.alloc(&clvm_list!(4, clvm_list!(4, clvm_quote!(1), shared), ()))?;
    let puzzle_hash = ctx.tree_hash(puzzle).into();
    let coin = test.sim.new_coin(puzzle_hash, 0);
    ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;
    coin_spends.extend(ctx.take());

    request(&test, coin_spends)?;

    Ok(())
}

/// Whoever can revoke a token can keep it from insisting on anything, so it can't be what makes sure
/// that the coin which insists on the price is spent.
#[test]
fn test_revocable_tokens_cant_insist_on_other_coins() -> anyhow::Result<()> {
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();

    for is_revocable in [false, true] {
        let mut test = Test::new()?;
        let mut ctx = SpendContext::new();
        let address: Bytes32 = test.address().tree_hash().into();
        let issuer = test.sim.bls(10);
        let hint = ctx.hint(address)?;
        let (issue, cats) = Cat::single_issuance(
            &mut ctx,
            issuer.coin.coin_id(),
            is_revocable.then_some(issuer.puzzle_hash),
            10,
            Conditions::new().create_coin(address, 10, hint),
        )?;
        StandardLayer::new(issuer.pk).spend(&mut ctx, issuer.coin, issue)?;
        test.sim.spend_coins(ctx.take(), &[issuer.sk])?;

        let coin = test.sim.new_coin(address, 1000);
        let incoming = test.sim.new_coin(settlement, 5000);
        let price = payment(3, address, 5000);
        let puzzle = Conditions::new().with(insist_on(&ctx, settlement, &price));
        let puzzle = ctx.alloc(&clvm_quote!(puzzle))?;
        let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
        let between = Coin::new(coin.coin_id(), puzzle_hash, 0);

        let approve_coin = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(settlement, 1000, Memos::None)
                .create_coin(puzzle_hash, 0, Memos::None),
        )?;
        let approve_token = token_rules::move_token(
            &test,
            &mut ctx,
            cats[0],
            Conditions::new().assert_concurrent_spend(between.coin_id()),
        )?;

        let mut coin_spends = test.custody(
            &mut ctx,
            &[test.recreate(), approve_coin, approve_token, expires()],
        )?;
        ctx.spend(between, Spend::new(puzzle, NodePtr::NIL))?;
        coin_spends.extend(ctx.take());

        let offered = Coin::new(coin.coin_id(), settlement, 1000);
        coin_spends.push(settle(&mut ctx, offered, vec![payment(4, MERCHANT, 1000)])?);
        coin_spends.push(settle(&mut ctx, incoming, vec![price])?);

        let result = request(&test, coin_spends);

        if is_revocable {
            assert_refused(
                result,
                &VaultSafetyError::SharedCoin(cats[0].coin.coin_id()),
            );
        } else {
            result?;
        }
    }

    Ok(())
}

/// Anyone can finish a payment with a take-back once it expired, without doing what its receiver
/// would. So the vault can't count on the receiver's conditions, even if they can't be changed.
#[test]
fn test_take_backs_cant_insist_on_payments() -> anyhow::Result<()> {
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();

    for has_take_back in [false, true] {
        let mut test = Test::new()?;
        let mut ctx = SpendContext::new();
        let address: Bytes32 = test.address().tree_hash().into();
        let coin = test.sim.new_coin(address, 1000);
        let incoming = test.sim.new_coin(settlement, 5000);
        let price = payment(3, address, 5000);

        let receiver = Conditions::new().with(insist_on(&ctx, settlement, &price));
        let receiver = ctx.alloc(&clvm_quote!(receiver))?;
        let receiver_hash: Bytes32 = ctx.tree_hash(receiver).into();
        let clawback = ClawbackV2::new(address, receiver_hash, 1, 0, false);
        let memos = ctx.memos(&clvm_list!(receiver_hash, clawback.memo()))?;
        let spend = Spend::new(receiver, NodePtr::NIL);
        let (puzzle_hash, spend) = if has_take_back {
            let spend = clawback.receiver_spend(&mut ctx, spend)?;
            (clawback.tree_hash().into(), spend)
        } else {
            (receiver_hash, spend)
        };
        let between = Coin::new(coin.coin_id(), puzzle_hash, 0);

        let approval = test.use_coin(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(settlement, 1000, Memos::None)
                .create_coin(puzzle_hash, 0, memos)
                .assert_seconds_absolute(1)
                .assert_concurrent_spend(between.coin_id()),
        )?;
        let mut coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
        ctx.spend(between, spend)?;
        coin_spends.extend(ctx.take());

        let offered = Coin::new(coin.coin_id(), settlement, 1000);
        coin_spends.push(settle(&mut ctx, offered, vec![payment(4, MERCHANT, 1000)])?);
        coin_spends.push(settle(&mut ctx, incoming, vec![price])?);

        let paid = Coin::new(incoming.coin_id(), address, 5000).coin_id();
        let requested = split(&test, &coin_spends, &[address])?;
        let is_unguaranteed =
            outputs(&requested.unguaranteed).any(|output| output.coin.coin_id() == paid);
        assert_eq!(is_unguaranteed, has_take_back);

        let result = request(&test, coin_spends);

        if has_take_back {
            assert_refused(result, &VaultSafetyError::UncertainRecipient);
        } else {
            result?;
        }
    }

    Ok(())
}

/// The review only shows the coins at addresses that Sage knows as the vault's.
#[test]
fn test_requests_only_use_known_addresses() -> anyhow::Result<()> {
    for (nonce, is_known) in [(1, true), (100, false)] {
        let mut test = Test::new()?;
        let mut ctx = SpendContext::new();
        let address = P2Singleton::new(test.launcher_id(), nonce);
        let coin = test.sim.new_coin(address.tree_hash().into(), 5000);
        let conditions = Conditions::new().create_coin(MERCHANT, 5000, Memos::None);
        let delegated = ctx.delegated_spend(conditions)?;
        let spend = address.spend(&mut ctx, test.vault.info.custody_hash.into(), 1, delegated)?;
        ctx.spend(coin, spend)?;
        let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
        let approval = message(&mut ctx, coin.coin_id(), &hash)?;
        let mut conditions = test.send(&mut ctx)?;
        conditions.insert(1, approval);
        let coin_spends = test.custody(&mut ctx, &conditions)?;
        let result = request(&test, coin_spends);

        if is_known {
            result?;
        } else {
            assert_refused(result, &VaultSafetyError::UnknownAddress(coin.coin_id()));
        }
    }

    Ok(())
}
