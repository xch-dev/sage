//! Coins that somebody else can spend too, along with other coins.

use chia_wallet_sdk::{
    chia::puzzle_types::{
        LineageProof, Memos,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::{clvm_list, clvm_quote},
    clvm_utils::ToTreeHash,
    driver::{Cat, CatInfo, CatSpend, ClawbackV2},
    prelude::*,
    puzzles::{SETTLEMENT_PAYMENT_HASH, SINGLETON_LAUNCHER_HASH},
    types::{payment_assertion, puzzles::RevocationArgs, tree_hash_notarized_payment},
};

use crate::{VAULT_MESSAGE_MODE, VaultSafetyError};

use super::{EXPIRES_AT, SPEND, Test, expires, message};

const STRANGER: Bytes32 = Bytes32::new([50; 32]);

/// A coin that the vault can take back until it's too late.
fn take_back(test: &Test, amount: u64) -> ClawbackV2 {
    let address = test.address().tree_hash().into();
    ClawbackV2::new(address, STRANGER, EXPIRES_AT, amount, false)
}

/// Takes a coin back with these conditions, and returns the message that approves it.
fn use_shared(
    test: &Test,
    ctx: &mut SpendContext,
    coin: Coin,
    conditions: Conditions,
) -> anyhow::Result<Condition> {
    let delegated = ctx.delegated_spend(conditions)?;
    let inner_spend = test.address().spend(
        ctx,
        test.vault.info.custody_hash.into(),
        test.vault.coin.amount,
        delegated,
    )?;
    let spend = take_back(test, coin.amount).sender_spend(ctx, inner_spend)?;
    ctx.spend(coin, spend)?;
    let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
    message(ctx, coin.coin_id(), &hash)
}

/// Spends a shared coin of 100 mojos and one of 1000 that only the vault can spend.
fn both(shared: Conditions, own: Conditions) -> anyhow::Result<(Test, Vec<CoinSpend>, Bytes32)> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let shared_hash = take_back(&test, 100).tree_hash().into();
    let shared_coin = test.sim.new_coin(shared_hash, 100);
    let coin = test.sim.new_coin(test.address().tree_hash().into(), 1000);

    let conditions = [
        test.recreate(),
        use_shared(&test, &mut ctx, shared_coin, shared)?,
        test.use_coin(&mut ctx, coin, own)?,
        expires(),
    ];
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    Ok((test, coin_spends, shared_coin.coin_id()))
}

fn pay(amount: u64) -> Conditions {
    Conditions::new().create_coin(Bytes32::new([9; 32]), amount, Memos::None)
}

#[tokio::test]
async fn test_rule_9_shared_coins_stand_alone() -> anyhow::Result<()> {
    for (shared, own) in [
        (pay(100), pay(1000)),
        (pay(60).create_coin(STRANGER, 40, Memos::None), pay(1000)),
        (pay(100).remark(NodePtr::NIL), pay(990).reserve_fee(10)),
    ] {
        let (mut test, coin_spends, _) = both(shared, own)?;
        test.accept(SPEND, coin_spends, &[1]).await?;
    }

    Ok(())
}

#[test]
fn test_rule_9_nothing_depends_on_shared_coins() -> anyhow::Result<()> {
    let announcement = Bytes32::new([7; 32]);

    for (shared, own) in [
        // It has the change of both coins, or none of it.
        (pay(1100), Conditions::new()),
        (pay(1099), pay(1)),
        (pay(1), pay(1099)),
        (Conditions::new(), pay(1100)),
        // The fee would be up to whoever spends it.
        (pay(100).reserve_fee(10), pay(990)),
        (pay(90).reserve_fee(10), pay(1000)),
        // So would the payment that the other coin is meant for.
        (pay(100).assert_puzzle_announcement(announcement), pay(1000)),
        (pay(100).assert_coin_announcement(announcement), pay(1000)),
        (pay(100).assert_before_seconds_absolute(5), pay(1000)),
    ] {
        let (test, coin_spends, coin_id) = both(shared, own)?;
        test.refuse(SPEND, coin_spends, VaultSafetyError::SharedCoin(coin_id));
    }

    // What's missing isn't insisted on, so whoever changes the transaction could have it.
    for own in [pay(990), pay(990).reserve_fee(9)] {
        let (test, coin_spends, _) = both(pay(100), own)?;
        test.refuse(SPEND, coin_spends, VaultSafetyError::LeftOver);
    }

    Ok(())
}

/// If there's nothing else, whoever else can spend it can only have what they could have anyway.
#[tokio::test]
async fn test_rule_9_shared_coin_by_itself() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let shared_hash = take_back(&test, 100).tree_hash().into();
    let coin = test.sim.new_coin(shared_hash, 100);

    let conditions = [
        test.recreate(),
        use_shared(&test, &mut ctx, coin, pay(90).reserve_fee(10))?,
        expires(),
    ];
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.accept(SPEND, coin_spends, &[1]).await?;

    Ok(())
}

/// A launcher can be spent by anyone, so a coin that insists on how has to be certain to.
#[test]
fn test_rule_9_launchers_need_a_coin_of_the_vault() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let shared_hash = take_back(&test, 100).tree_hash().into();
    let coin = test.sim.new_coin(shared_hash, 100);

    let launcher = Launcher::new(test.coin_id(), 0).with_singleton_amount(1);
    let launcher_id = launcher.coin().coin_id();
    let (launch, _) = launcher.spend(&mut ctx, STRANGER, ())?;

    let conditions = [
        test.recreate(),
        test.names_coin(),
        Condition::CreateCoin(CreateCoin::new(
            SINGLETON_LAUNCHER_HASH.into(),
            0,
            Memos::None,
        )),
        use_shared(&test, &mut ctx, coin, launch.extend(pay(99)))?,
        expires(),
    ];
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(
        SPEND,
        coin_spends,
        VaultSafetyError::WrongApproval(launcher_id),
    );

    Ok(())
}

/// Whoever can take a token back can't have anything else because of it.
#[test]
fn test_rule_9_revocable_tokens() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let info = |seed: u8, hidden| CatInfo::new(Bytes32::new([seed; 32]), hidden, address);
    let assertion = || Conditions::new().assert_puzzle_announcement(Bytes32::new([7; 32]));

    // The coins don't have to be real to find out what can be signed.
    let cat = |info: CatInfo, amount| {
        let puzzle_hash = info.puzzle_hash().into();
        let parent = Coin::new(Bytes32::default(), puzzle_hash, amount);
        let proof = LineageProof {
            parent_parent_coin_info: parent.parent_coin_info,
            parent_inner_puzzle_hash: info.inner_puzzle_hash().into(),
            parent_amount: amount,
        };
        Cat::new(
            Coin::new(parent.coin_id(), puzzle_hash, amount),
            Some(proof),
            info,
        )
    };
    let first = cat(info(1, Some(STRANGER)), 10);
    let second = cat(info(1, Some(STRANGER)), 20);
    let other = cat(info(2, None), 30);

    let mut check = |cats: &[(Cat, Conditions)], own: Option<Conditions>| {
        let mut conditions = vec![test.recreate(), expires()];

        for (cat, more) in cats {
            let delegated = ctx.delegated_spend(more.clone().create_coin(
                STRANGER,
                cat.coin.amount,
                Memos::None,
            ))?;
            let spend = test.address().spend(
                &mut ctx,
                test.vault.info.custody_hash.into(),
                test.vault.coin.amount,
                delegated,
            )?;
            Cat::spend_all(&mut ctx, &[CatSpend::new(*cat, spend)])?;
            let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
            conditions.push(message(&mut ctx, cat.coin.coin_id(), &hash)?);
        }

        if let Some(own) = own {
            conditions.push(test.use_coin(&mut ctx, coin, own)?);
        }

        let coin_spends = test.custody(&mut ctx, &conditions)?;
        anyhow::Ok(match test.check(SPEND, coin_spends) {
            Err(crate::WalletError::VaultSafety(error)) => Some(error),
            Err(error) => panic!("{error:?}"),
            Ok(_) => None,
        })
    };

    let none = Conditions::new;
    let shared = Some(VaultSafetyError::SharedCoin(first.coin.coin_id()));
    assert_eq!(
        check(&[(first, assertion()), (second, none())], None)?,
        None
    );
    assert_eq!(check(&[(first, none())], Some(pay(1000)))?, None);
    assert_eq!(check(&[(first, none()), (other, assertion())], None)?, None);
    assert_eq!(
        check(&[(first, assertion()), (other, none())], None)?,
        shared
    );
    assert_eq!(check(&[(first, assertion())], Some(pay(1000)))?, shared);

    Ok(())
}

/// If a coin also took what another transaction approves, both could happen at once.
#[test]
fn test_rule_2_coins_take_nothing_else() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let coin = test.sim.new_coin(test.address().tree_hash().into(), 1000);
    let sender = ctx.alloc(&test.vault.coin.puzzle_hash)?;

    let conditions = [
        test.recreate(),
        test.use_coin(
            &mut ctx,
            coin,
            pay(1000).receive_message(VAULT_MESSAGE_MODE, vec![1; 32].into(), vec![sender]),
        )?,
        expires(),
    ];
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(
        SPEND,
        coin_spends,
        VaultSafetyError::WrongApproval(coin.coin_id()),
    );

    Ok(())
}

/// Another coin can insist on the fee, but only with a condition that nodes know too.
#[test]
fn test_rule_9_fee_of_another_coin() -> anyhow::Result<()> {
    for (opcode, is_usual) in [(vec![52], true), (vec![0, 52], false)] {
        let (mut test, mut coin_spends, _) = both(pay(100), pay(990))?;
        let mut ctx = SpendContext::new();
        let opcode = ctx.new_atom(&opcode)?;
        let puzzle = ctx.alloc(&clvm_quote!(clvm_list!(clvm_list!(opcode, 10))))?;
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let coin = test.sim.new_coin(puzzle_hash, 0);
        ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;
        coin_spends.extend(ctx.take());

        if is_usual {
            test.check(SPEND, coin_spends)?;
        } else {
            test.refuse(SPEND, coin_spends, VaultSafetyError::LeftOver);
        }
    }

    Ok(())
}

/// A node could read a condition differently than Sage if it isn't written the usual way.
#[test]
fn test_rule_2_coins_have_the_usual_conditions() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let sender = test.vault.coin.puzzle_hash;
    let message = Bytes32::new([1; 32]);
    let padded_opcode = ctx.new_atom(&[0, 60])?;
    let one = ctx.one();

    let unusual = [
        // A list that doesn't end with nil.
        ctx.alloc(&(67, (VAULT_MESSAGE_MODE, (message, (sender, one)))))?,
        ctx.alloc(&(1, (padded_opcode, (message, ()))))?,
        ctx.alloc(&(padded_opcode, (message, ())))?,
        // More than what it needs.
        ctx.alloc(&(60, (message, (message, ()))))?,
        // One that isn't known.
        ctx.alloc(&(99, (message, ())))?,
    ];

    for (index, condition) in unusual.into_iter().enumerate() {
        let coin = test.sim.new_coin(address, 1000);
        let approval =
            test.use_coin(&mut ctx, coin, pay(1000).with(Condition::Other(condition)))?;
        let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

        // The rest of a remark can be anything.
        if index == 1 {
            test.check(SPEND, coin_spends)?;
        } else {
            test.refuse(
                SPEND,
                coin_spends,
                VaultSafetyError::UnusualCondition(coin.coin_id()),
            );
        }
    }

    Ok(())
}

/// What the vault pays through a settlement coin can come from what's left over. But if another coin
/// makes the same payment, nothing says that this one has to.
#[tokio::test]
async fn test_rule_9_payments_count_once() -> anyhow::Result<()> {
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(STRANGER, 300, Memos::None)],
    );
    let assertion = payment_assertion(
        settlement,
        tree_hash_notarized_payment(&SpendContext::new(), &payment),
    );
    let pay = |left: u64| {
        pay(left)
            .create_coin(settlement, 0, Memos::None)
            .with(assertion)
    };
    let settle = |coin: Coin| {
        SettlementLayer.construct_coin_spend(
            &mut SpendContext::new(),
            coin,
            SettlementPaymentsSolution::new(vec![payment.clone()]),
        )
    };

    for (left, is_made_twice, is_accepted) in
        [(700, false, true), (699, false, false), (700, true, false)]
    {
        let shared = Conditions::new().create_coin(Bytes32::new([9; 32]), 100, Memos::None);
        let (mut test, mut coin_spends, shared_id) = both(shared, pay(left))?;
        let own = coin_spends
            .iter()
            .find(|spend| spend.coin.amount == 1000)
            .expect("a coin")
            .coin;
        assert_ne!(own.coin_id(), shared_id);
        coin_spends.push(settle(Coin::new(own.coin_id(), settlement, 0))?);

        if is_made_twice {
            coin_spends.push(settle(test.sim.new_coin(settlement, 300))?);
        }

        if is_accepted {
            test.accept(SPEND, coin_spends, &[1]).await?;
        } else {
            test.refuse(SPEND, coin_spends, VaultSafetyError::LeftOver);
        }
    }

    Ok(())
}

/// Where the tokens go that a coin of the vault leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payee {
    Settlement,
    /// Whoever can take the token back could announce the payment without making it.
    RevocableSettlement,
    /// It's paid with another token.
    OtherToken,
    /// Any other coin could be spent with the token's own program.
    InBetween,
}

/// The same goes for tokens, but only if somebody has to pay them.
#[test]
fn test_rule_9_payments_of_tokens() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let address: Bytes32 = test.address().tree_hash().into();
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let cat_at = |asset: u8, parent: u8, p2_puzzle_hash, amount| {
        let info = CatInfo::new(Bytes32::new([asset; 32]), None, p2_puzzle_hash);
        let puzzle_hash = info.puzzle_hash().into();
        let parent = Coin::new(Bytes32::new([parent; 32]), puzzle_hash, amount);
        let proof = LineageProof {
            parent_parent_coin_info: parent.parent_coin_info,
            parent_inner_puzzle_hash: p2_puzzle_hash,
            parent_amount: amount,
        };
        Cat::new(
            Coin::new(parent.coin_id(), puzzle_hash, amount),
            Some(proof),
            info,
        )
    };
    let shared_hash = take_back(&test, 100).tree_hash().into();
    let shared_coin = test.sim.new_coin(shared_hash, 100);
    let own = cat_at(1, 2, address, 1000);
    let other = cat_at(2, 2, address, 1000);
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(STRANGER, 300, Memos::None)],
    );

    for (left, payee, is_made_twice, is_accepted) in [
        (700, Payee::Settlement, false, true),
        (699, Payee::Settlement, false, false),
        (700, Payee::Settlement, true, false),
        (700, Payee::RevocableSettlement, false, false),
        (700, Payee::OtherToken, false, false),
        (700, Payee::InBetween, false, false),
    ] {
        let mut ctx = SpendContext::new();
        let in_between = ctx.delegated_spend(pay(300))?;
        let revocable = RevocationArgs::new(STRANGER, settlement).curry_tree_hash();
        let child_hash = match payee {
            Payee::Settlement | Payee::OtherToken => settlement,
            Payee::RevocableSettlement => revocable.into(),
            Payee::InBetween => ctx.tree_hash(in_between.puzzle).into(),
        };
        let from = if payee == Payee::OtherToken {
            other
        } else {
            own
        };
        let mut child = from.child(child_hash, 0);
        if payee == Payee::RevocableSettlement {
            child.info = CatInfo::new(own.info.asset_id, Some(STRANGER), settlement);
        }
        assert_eq!(child.coin.puzzle_hash, child.info.puzzle_hash().into());

        let mut pays = Conditions::new().create_coin(child_hash, 0, Memos::None);
        if payee != Payee::InBetween {
            pays = pays.with(payment_assertion(
                child.coin.puzzle_hash,
                tree_hash_notarized_payment(&ctx, &payment),
            ));
        }

        let settle = |ctx: &mut SpendContext| {
            let solution = SettlementPaymentsSolution::new(vec![payment.clone()]);
            SettlementLayer.construct_spend(ctx, solution)
        };
        let child_spend = if payee == Payee::InBetween {
            in_between
        } else {
            settle(&mut ctx)?
        };
        let mut others = vec![CatSpend::new(child, child_spend)];
        if is_made_twice {
            let spend = settle(&mut ctx)?;
            others.push(CatSpend::new(cat_at(1, 3, settlement, 300), spend));
        }

        let mut conditions = vec![
            test.recreate(),
            use_shared(&test, &mut ctx, shared_coin, pay(100))?,
            expires(),
        ];
        let created = if payee == Payee::OtherToken {
            vec![(own, pay(left)), (other, pay(1000).extend(pays))]
        } else {
            vec![(own, pay(left).extend(pays))]
        };
        for (cat, created) in created {
            let delegated = ctx.delegated_spend(created)?;
            let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
            let custody_hash = test.vault.info.custody_hash.into();
            let amount = test.vault.coin.amount;
            let spend = test
                .address()
                .spend(&mut ctx, custody_hash, amount, delegated)?;
            let mut cats = vec![CatSpend::new(cat, spend)];
            if cat == from {
                cats.append(&mut others);
            }
            Cat::spend_all(&mut ctx, &cats)?;
            conditions.push(message(&mut ctx, cat.coin.coin_id(), &hash)?);
        }

        let coin_spends = test.custody(&mut ctx, &conditions)?;

        if is_accepted {
            test.check(SPEND, coin_spends)?;
        } else {
            test.refuse(SPEND, coin_spends, VaultSafetyError::LeftOver);
        }
    }

    Ok(())
}
