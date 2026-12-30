use std::{mem, ops::RangeInclusive, slice};

use chia_wallet_sdk::{
    chia::{
        bls::master_to_wallet_unhardened,
        puzzle_types::{
            CoinProof, DeriveSynthetic, EveProof, LineageProof, Proof,
            cat::{CatSolution, EverythingWithSignatureTailArgs, GenesisByCoinIdTailArgs},
            did::{DidRecoverySolution, DidSolution},
            nft::NftMetadata,
            offer::{NotarizedPayment, Payment},
            singleton::SingletonSolution,
            standard::StandardArgs,
        },
    },
    clvm_traits::{clvm_list, clvm_quote},
    clvm_utils::CurriedProgram,
    driver::{
        CatSpend, ClawbackV2, IntermediateLauncher, NftMint, OptionType, OptionUnderlying,
        PartialOffer, PartialOfferAsset, PartialOfferInfo, SettlementLayer, SingletonLayer,
    },
    puzzles::{NFT_INTERMEDIATE_LAUNCHER, NFT_METADATA_UPDATER_DEFAULT_HASH},
    test::K1Pair,
    types::{conditions::TransferNft, puzzles::SettlementPayment},
};
use test_log::test;

use crate::{ChildKind, TestWallet, WalletNftMint, WalletOptionMint, quoted_spend};

use super::*;

const OTHER: Bytes32 = Bytes32::new([9; 32]);

fn settlement_puzzle_hash() -> Bytes32 {
    SETTLEMENT_PAYMENT_HASH.into()
}

fn wallet_coin(alice: &TestWallet, parent: u8) -> Coin {
    Coin::new(Bytes32::new([parent; 32]), alice.puzzle_hash, 1000)
}

fn public_key(alice: &TestWallet) -> PublicKey {
    master_to_wallet_unhardened(&alice.master_sk, 0)
        .derive_synthetic()
        .public_key()
}

/// One of the wallet's token coins.
fn wallet_cat(alice: &TestWallet, amount: u64, hidden_puzzle_hash: Option<Bytes32>) -> Cat {
    cat_at(OTHER, alice.puzzle_hash, amount, hidden_puzzle_hash)
}

fn cat_at(
    parent_parent_coin_info: Bytes32,
    p2_puzzle_hash: Bytes32,
    amount: u64,
    hidden_puzzle_hash: Option<Bytes32>,
) -> Cat {
    let sender = CatInfo::new(OTHER, None, OTHER);
    let parent = Coin::new(parent_parent_coin_info, sender.puzzle_hash().into(), amount);
    let info = CatInfo::new(OTHER, hidden_puzzle_hash, p2_puzzle_hash);
    Cat::new(
        Coin::new(parent.coin_id(), info.puzzle_hash().into(), amount),
        Some(LineageProof {
            parent_parent_coin_info,
            parent_inner_puzzle_hash: OTHER,
            parent_amount: amount,
        }),
        info,
    )
}

/// Spends one of the wallet's coins.
fn spend(alice: &TestWallet, coin: Coin, conditions: Conditions) -> anyhow::Result<CoinSpend> {
    let mut ctx = SpendContext::new();
    StandardLayer::new(public_key(alice)).spend(&mut ctx, coin, conditions)?;
    Ok(ctx.take().remove(0))
}

/// Pays from a settlement coin, and returns what asserts the payment.
fn settle(
    parent_coin_id: Bytes32,
    coin_amount: u64,
    nonce: Bytes32,
    payments: &[(Bytes32, u64)],
) -> anyhow::Result<(CoinSpend, AssertPuzzleAnnouncement)> {
    let mut ctx = SpendContext::new();
    let coin = Coin::new(parent_coin_id, settlement_puzzle_hash(), coin_amount);
    let payments = payments
        .iter()
        .map(|&(puzzle_hash, amount)| Payment::new(puzzle_hash, amount, Memos::None))
        .collect();
    let payment = NotarizedPayment::new(nonce, payments);
    let assertion = payment_assertion(
        coin.puzzle_hash,
        tree_hash_notarized_payment(&ctx, &payment),
    );
    let spend = SettlementLayer
        .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
    ctx.spend(coin, spend)?;
    Ok((ctx.take().remove(0), assertion))
}

async fn requested(
    alice: &TestWallet,
    coin_spends: Vec<CoinSpend>,
) -> anyhow::Result<RequestedTransaction> {
    let signed = alice
        .wallet
        .find_signed_coins(&coin_spends, &alice.agg_sig, None)
        .await?;
    Ok(alice
        .wallet
        .requested_transaction(coin_spends, &signed)
        .await?)
}

async fn certain(alice: &TestWallet, coin_spends: Vec<CoinSpend>) -> anyhow::Result<Transaction> {
    Ok(requested(alice, coin_spends).await?.certain)
}

/// The coins that are spent, and who gets how much from each.
fn shown(transaction: &Transaction) -> Vec<(Bytes32, Vec<(Bytes32, u64)>)> {
    payments(&transaction.inputs)
}

fn payments(inputs: &[TransactionInput]) -> Vec<(Bytes32, Vec<(Bytes32, u64)>)> {
    inputs
        .iter()
        .map(|input| {
            let outputs = input
                .outputs
                .iter()
                .map(|output| (output.coin.puzzle_hash, output.coin.amount))
                .collect();
            (input.coin_spend.coin.coin_id(), outputs)
        })
        .collect()
}

/// The payments that another transaction could count on as well.
fn shared_amounts(transaction: &Transaction) -> Vec<u64> {
    transaction
        .inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .filter(|output| output.is_shared)
        .map(|output| output.coin.amount)
        .collect()
}

/// A coin that anyone can spend doesn't have to be spent in the way that the transaction does.
#[test(tokio::test)]
async fn test_spend_that_can_be_replaced() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut ctx = SpendContext::new();

    let puzzle = ctx.alloc(&1)?;
    let anyone_can_spend: Bytes32 = ctx.tree_hash(puzzle).into();
    let coin = wallet_coin(&alice, 1);
    let sent = spend(
        &alice,
        coin,
        Conditions::new().create_coin(anyone_can_spend, 1000, Memos::None),
    )?;
    let returned = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
    let returned = CoinSpend::new(
        Coin::new(coin.coin_id(), anyone_can_spend, 1000),
        ctx.serialize(&puzzle)?,
        ctx.serialize(&returned)?,
    );

    let transaction = certain(&alice, vec![sent, returned]).await?;
    assert_eq!(
        shown(&transaction),
        [(coin.coin_id(), vec![(anyone_can_spend, 1000)])]
    );

    Ok(())
}

/// A coin that has nothing to do with the wallet can be left out, along with what it pays.
#[test(tokio::test)]
async fn test_spend_that_can_be_left_out() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let given = spend(&alice, coin, Conditions::new().reserve_fee(10))?;
    let received = quoted_spend(
        OTHER,
        5000,
        Conditions::new().create_coin(alice.puzzle_hash, 5990, Memos::None),
    )?;

    let transaction = certain(&alice, vec![given, received.clone()]).await?;
    assert_eq!(shown(&transaction), [(coin.coin_id(), vec![])]);
    assert_eq!(transaction.actual_fee, Some(1000));

    // It's shown if the wallet has nothing to lose.
    let transaction = certain(&alice, vec![received]).await?;
    assert_eq!(transaction.inputs.len(), 1);

    Ok(())
}

/// It isn't known what a signature for a custom puzzle is for, so nothing is promised.
#[test(tokio::test)]
async fn test_custom_puzzle() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin_spend = quoted_spend(
        OTHER,
        1000,
        Conditions::new()
            .create_coin(alice.puzzle_hash, 1000, Memos::None)
            .with(AggSigMe::new(public_key(&alice), vec![7; 32].into())),
    )?;
    let coin_id = coin_spend.coin.coin_id();

    let requested = requested(&alice, vec![coin_spend]).await?;
    assert_eq!(shown(&requested.certain), [(coin_id, vec![])]);
    // It isn't at the wallet's address, so it isn't a part of the fee either.
    assert_eq!(requested.certain.actual_fee, Some(0));
    assert_eq!(requested.unaccounted, [Unaccounted::Xch(1000)]);

    Ok(())
}

/// It isn't certain what a custom puzzle is for, so whoever it seems to belong to doesn't receive
/// anything if it's spent again.
#[test(tokio::test)]
async fn test_custom_puzzle_child() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let custody = StandardLayer::new(public_key(&alice));
    let coin = wallet_coin(&alice, 1);
    let sent = |puzzle_hash| Conditions::new().create_coin(puzzle_hash, 1000, Memos::None);

    let custom = sent(OTHER).with(AggSigMe::new(public_key(&alice), vec![7; 32].into()));
    let custom = quoted_spend(coin.coin_id(), 1000, custom)?;
    let given = spend(&alice, coin, sent(custom.coin.puzzle_hash))?;
    let from_wallet = requested(&alice, vec![given, custom.clone()]).await?;
    assert_eq!(shown(&from_wallet.certain), [(coin.coin_id(), vec![])]);
    // What isn't shown counts as a part of the fee instead.
    assert_eq!(from_wallet.certain.actual_fee, Some(1000));
    // It only has what the wallet's own coin gives it, which is known.
    assert!(from_wallet.unidentified.is_empty());

    // Somebody else's coin doesn't have to be spent, so this could have been the wallet's before.
    // It doesn't matter what somebody else's spend seems to do, since it could be made up.
    for amount in [1000, 999] {
        let foreign = quoted_spend(OTHER, amount, sent(custom.coin.puzzle_hash))?;
        let mut custom = custom.clone();
        custom.coin.parent_coin_info = foreign.coin.coin_id();
        let given = spend(&alice, coin, sent(OTHER))?;
        let transaction = certain(&alice, vec![given, foreign, custom.clone()]).await?;
        assert_eq!(
            shown(&transaction),
            [
                (coin.coin_id(), vec![(OTHER, 1000)]),
                (custom.coin.coin_id(), vec![])
            ]
        );
    }

    for receiver in [alice.puzzle_hash, OTHER] {
        for cat in [
            None,
            Some(wallet_cat(&alice, 1000, None)),
            Some(wallet_cat(&alice, 1000, Some(OTHER))),
        ] {
            let mut ctx = SpendContext::new();
            let clawback = ClawbackV2::new(alice.puzzle_hash, receiver, 1 << 40, 1000, false);
            let puzzle_hash = clawback.tree_hash().into();
            let memos = ctx.memos(&(receiver, (clawback.memo(), ())))?;
            let given = Conditions::new().create_coin(puzzle_hash, 1000, memos);
            let given = custody.spend_with_conditions(&mut ctx, given)?;
            let returned = custody.spend_with_conditions(&mut ctx, sent(OTHER))?;
            let returned = clawback.sender_spend(&mut ctx, returned)?;

            let coin_id = if let Some(cat) = cat {
                let child = cat.child(puzzle_hash, 1000);
                Cat::spend_all(
                    &mut ctx,
                    &[CatSpend::new(cat, given), CatSpend::new(child, returned)],
                )?;
                cat.coin.coin_id()
            } else {
                ctx.spend(coin, given)?;
                ctx.spend(Coin::new(coin.coin_id(), puzzle_hash, 1000), returned)?;
                coin.coin_id()
            };

            let mut coin_spends = ctx.take();
            let transaction = certain(&alice, coin_spends.clone()).await?;
            assert_eq!(shown(&transaction), [(coin_id, vec![])]);

            // It's received or sent if it isn't spent again.
            coin_spends.retain(|coin_spend| coin_spend.coin.coin_id() == coin_id);
            let transaction = certain(&alice, coin_spends).await?;
            assert_eq!(transaction.inputs[0].outputs.len(), 1);
        }
    }

    Ok(())
}

/// The same goes for a payment that's spent by a puzzle like that.
#[test(tokio::test)]
async fn test_payment_for_custom_puzzle_child() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();

    let clawback = ClawbackV2::new(alice.puzzle_hash, alice.puzzle_hash, 1 << 40, 7000, false);
    let payments = [(clawback.tree_hash().into(), 7000)];
    let (paid, assertion) = settle(OTHER, 7000, coin.coin_id(), &payments)?;
    let received = Coin::new(paid.coin.coin_id(), payments[0].0, 7000);
    let sent = Conditions::new().create_coin(OTHER, 7000, Memos::None);
    let sent = StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, sent)?;
    let sent = clawback.sender_spend(&mut ctx, sent)?;
    ctx.spend(received, sent)?;

    let given = Conditions::new()
        .create_coin(OTHER, 1000, Memos::None)
        .with(assertion);
    let mut coin_spends = ctx.take();
    coin_spends.extend([spend(&alice, coin, given)?, paid]);
    let transaction = certain(&alice, coin_spends).await?;
    assert_eq!(
        shown(&transaction),
        [
            (received.coin_id(), vec![]),
            (coin.coin_id(), vec![(OTHER, 1000)])
        ]
    );

    Ok(())
}

/// The same goes for an NFT with a metadata updater that isn't known.
#[test(tokio::test)]
async fn test_custom_updater_child() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let custody = StandardLayer::new(public_key(&alice));
    let mut ctx = SpendContext::new();

    // It keeps the metadata, but it could add any conditions.
    let updater = ctx.alloc(&clvm_list!(
        4,
        clvm_list!(4, 2, clvm_list!(4, 5, ())),
        clvm_list!(4, (), ())
    ))?;
    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let launcher = Coin::new(OTHER, SINGLETON_LAUNCHER_HASH.into(), 1);
    let updater_puzzle_hash = ctx.tree_hash(updater).into();
    let info = NftInfo::new(
        launcher.coin_id(),
        metadata,
        updater_puzzle_hash,
        None,
        OTHER,
        300,
        alice.puzzle_hash,
    );
    let proof = Proof::Eve(EveProof {
        parent_parent_coin_info: OTHER,
        parent_amount: 1,
    });
    let nft = Nft::new(
        Coin::new(launcher.coin_id(), info.puzzle_hash().into(), 1),
        proof,
        info,
    );

    let hint = ctx.hint(alice.puzzle_hash)?;
    let kept = Conditions::new().create_coin(alice.puzzle_hash, 1, hint);
    let kept = custody.spend_with_conditions(&mut ctx, kept)?;
    let child = nft.spend(&mut ctx, kept)?;

    let given = Conditions::new()
        .create_coin(OTHER, 1, Memos::None)
        .update_nft_metadata(updater, NodePtr::NIL);
    let given = custody.spend_with_conditions(&mut ctx, given)?;
    let _ = child.spend(&mut ctx, given)?;

    let transaction = certain(&alice, ctx.take()).await?;
    assert_eq!(shown(&transaction), [(nft.coin.coin_id(), vec![])]);

    Ok(())
}

#[test(tokio::test)]
async fn test_trade() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let nonce = Offer::nonce(vec![coin.coin_id()]);
    let offered = Conditions::new().create_coin(settlement_puzzle_hash(), 1000, Memos::None);

    let (taken, _) = settle(coin.coin_id(), 1000, nonce, &[(OTHER, 1000)])?;
    let (paid, assertion) = settle(OTHER, 7000, nonce, &[(alice.puzzle_hash, 6000)])?;
    let paid_coin_id = paid.coin.coin_id();
    let given = spend(&alice, coin, offered.clone().with(assertion))?;

    // Anyone can take what's offered, but only by paying what's asked for.
    let expected = [
        (coin.coin_id(), vec![(settlement_puzzle_hash(), 1000)]),
        (paid_coin_id, vec![(alice.puzzle_hash, 6000)]),
    ];
    let transaction = certain(&alice, vec![given.clone(), taken.clone(), paid.clone()]).await?;
    assert_eq!(shown(&transaction), expected);

    // Two coins that make the same payment only have to make it once.
    let (again, _) = settle(alice.puzzle_hash, 7000, nonce, &[(alice.puzzle_hash, 6000)])?;
    let transaction = certain(&alice, vec![given, paid.clone(), again]).await?;
    assert_eq!(shown(&transaction), expected);

    // Without insisting on the payment, it doesn't have to be made.
    let given = spend(&alice, coin, offered)?;
    let transaction = certain(&alice, vec![given, taken, paid]).await?;
    assert_eq!(shown(&transaction), expected[..1]);

    Ok(())
}

/// Payments to the wallet that it doesn't insist on are listed separately. They don't change anything
/// else, such as the fee.
#[test(tokio::test)]
async fn test_unguaranteed_payments() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let own = alice.puzzle_hash;
    let coin = wallet_coin(&alice, 1);
    let nonce = coin.coin_id();
    let pay = |amount| Conditions::new().create_coin(own, amount, Memos::None);

    // The settlement coin makes one payment that the wallet insists on, and one that it doesn't.
    let (paid, assertion) = settle(OTHER, 6000, nonce, &[(own, 6000)])?;
    let (again, _) = settle(own, 700, nonce, &[(own, 500), (OTHER, 200)])?;
    let given = Conditions::new()
        .create_coin(OTHER, 400, Memos::None)
        .reserve_fee(100)
        .with(assertion);
    let given = spend(&alice, coin, given)?;
    let gift = quoted_spend(OTHER, 600, pay(600))?;

    let expected = requested(&alice, vec![given.clone(), paid.clone()]).await?;
    assert!(expected.unguaranteed.is_empty());
    assert_eq!(shown(&expected.certain)[1].1, [(own, 6000)]);
    // The wallet leaves 600, which is exactly what somebody else seems to give back.
    assert_eq!(expected.certain.actual_fee, Some(600));
    assert_eq!(expected.certain.fee, 100);

    let coin_spends = vec![given, paid, again.clone(), gift.clone()];
    let mixed = requested(&alice, coin_spends).await?;
    assert_eq!(shown(&mixed.certain), shown(&expected.certain));
    assert_eq!(mixed.certain.actual_fee, Some(600));
    assert_eq!(mixed.certain.fee, 100);
    assert_eq!(
        payments(&mixed.unguaranteed),
        [
            (again.coin.coin_id(), vec![(own, 500)]),
            (gift.coin.coin_id(), vec![(own, 600)]),
        ]
    );

    // A swap can ask for a payment that another one could count on as well.
    let (paid, assertion) = settle(OTHER, 6000, Bytes32::default(), &[(own, 6000)])?;
    let given = Conditions::new()
        .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
        .with(assertion);
    let swap = requested(&alice, vec![spend(&alice, coin, given)?, paid.clone()]).await?;
    assert_eq!(shown(&swap.certain).len(), 1);
    assert_eq!(
        payments(&swap.unguaranteed),
        [(paid.coin.coin_id(), vec![(own, 6000)])]
    );

    // The wallet doesn't insist on anything if it doesn't sign.
    let unsigned = requested(&alice, vec![gift.clone()]).await?;
    assert_eq!(
        shown(&unsigned.certain),
        [(gift.coin.coin_id(), Vec::new())]
    );
    assert_eq!(
        payments(&unsigned.unguaranteed),
        [(gift.coin.coin_id(), vec![(own, 600)])]
    );

    // The wallet spends the coin again, so it doesn't keep it.
    let received = Coin::new(gift.coin.coin_id(), own, 600);
    let passed_on = Conditions::new().create_coin(OTHER, 600, Memos::None);
    let passed_on = requested(&alice, vec![gift, spend(&alice, received, passed_on)?]).await?;
    assert!(passed_on.unguaranteed.is_empty());

    Ok(())
}

/// The wallet can insist on a payment by a coin that anyone can take the rest of. That payment is still
/// guaranteed, as long as it isn't made twice.
#[test(tokio::test)]
async fn test_guaranteed_payment_next_to_another() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let own = alice.puzzle_hash;
    let coin = wallet_coin(&alice, 1);
    let settlement = Coin::new(coin.coin_id(), settlement_puzzle_hash(), 1000);
    let mut ctx = SpendContext::new();

    let pay = |nonce, puzzle_hash, amount| {
        let payment = Payment::new(puzzle_hash, amount, Memos::None);
        NotarizedPayment::new(nonce, vec![payment])
    };
    let change = pay(coin.coin_id(), own, 100);
    let hash = tree_hash_notarized_payment(&ctx, &change);
    let given = Conditions::new()
        .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
        .with(payment_assertion(settlement_puzzle_hash(), hash));
    let given = spend(&alice, coin, given)?;

    let payments_of = vec![change, pay(OTHER, OTHER, 800), pay(OTHER, own, 50)];
    let paid =
        SettlementLayer.construct_spend(&mut ctx, SettlementPaymentsSolution::new(payments_of))?;
    ctx.spend(settlement, paid)?;
    let paid = ctx.take().remove(0);
    let left_out = [(settlement.coin_id(), vec![(own, 50)])];

    let result = requested(&alice, vec![given.clone(), paid.clone()]).await?;
    assert_eq!(result.certain.inputs.len(), 1);
    assert_eq!(payments(&result.unguaranteed), left_out);

    // Another coin makes the same payment, and it only has to be made once.
    let (again, _) = settle(OTHER, 100, coin.coin_id(), &[(own, 100)])?;
    let again_coin_id = again.coin.coin_id();
    let shown_again = (again_coin_id, vec![(own, 100)]);
    for coin_spends in [
        vec![given.clone(), paid.clone(), again.clone()],
        vec![given, again, paid],
    ] {
        let result = requested(&alice, coin_spends).await?;
        assert!(shown(&result.certain).contains(&shown_again));
        assert_eq!(
            payments(&result.unguaranteed),
            [(settlement.coin_id(), vec![(own, 100), (own, 50)])]
        );
    }

    Ok(())
}

/// If the change is insisted on, it's clear where all of the coin goes.
#[test(tokio::test)]
async fn test_payment_from_own_settlement_coin() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let settlement = Coin::new(coin.coin_id(), settlement_puzzle_hash(), 1000);
    let payments = [(OTHER, 900), (alice.puzzle_hash, 100)];
    let (paid, assertion) = settle(coin.coin_id(), 1000, settlement.coin_id(), &payments)?;
    let given = spend(
        &alice,
        coin,
        Conditions::new()
            .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
            .with(assertion),
    )?;

    let transaction = certain(&alice, vec![given, paid]).await?;
    assert_eq!(
        shown(&transaction),
        [
            (coin.coin_id(), vec![(settlement_puzzle_hash(), 1000)]),
            (settlement.coin_id(), payments.to_vec()),
        ]
    );

    Ok(())
}

/// Otherwise, it isn't certain that any of it comes back.
#[test(tokio::test)]
async fn test_uncertain_return_from_own_settlement_coin() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let custody = StandardLayer::new(public_key(&alice));
    let sent = Conditions::new().create_coin(settlement_puzzle_hash(), 1000, Memos::None);

    let returned = [(alice.puzzle_hash, 1000)];
    let (returned, _) = settle(coin.coin_id(), 1000, coin.coin_id(), &returned)?;
    let given = spend(&alice, coin, sent.clone())?;
    let transaction = certain(&alice, vec![given, returned]).await?;
    assert_eq!(
        shown(&transaction),
        [(coin.coin_id(), vec![(settlement_puzzle_hash(), 1000)])]
    );

    for hidden_puzzle_hash in [None, Some(OTHER)] {
        let mut ctx = SpendContext::new();
        let cat = wallet_cat(&alice, 1000, hidden_puzzle_hash);
        let settlement = cat.child(settlement_puzzle_hash(), 1000);
        let payment = Payment::new(alice.puzzle_hash, 1000, Memos::None);
        let payment = NotarizedPayment::new(cat.coin.coin_id(), vec![payment]);
        let returned = SettlementLayer
            .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
        let given = custody.spend_with_conditions(&mut ctx, sent.clone())?;
        Cat::spend_all(
            &mut ctx,
            &[
                CatSpend::new(cat, given),
                CatSpend::new(settlement, returned),
            ],
        )?;

        let transaction = certain(&alice, ctx.take()).await?;
        assert_eq!(
            shown(&transaction),
            [(
                cat.coin.coin_id(),
                vec![(settlement.coin.puzzle_hash, 1000)]
            )]
        );
    }

    Ok(())
}

/// The same payment could be asked for by another transaction, unless the nonce is made from the
/// wallet's coins.
#[test(tokio::test)]
async fn test_payment_that_could_count_twice() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let first = wallet_coin(&alice, 1);
    let second = wallet_coin(&alice, 2);

    let is_shown = async |nonce: Bytes32| -> anyhow::Result<bool> {
        let (paid, assertion) = settle(OTHER, 7000, nonce, &[(alice.puzzle_hash, 6000)])?;
        let paid_coin_id = paid.coin.coin_id();
        let coin_spends = vec![
            spend(&alice, first, Conditions::new().with(assertion))?,
            spend(&alice, second, Conditions::new())?,
            paid,
        ];
        let transaction = certain(&alice, coin_spends).await?;
        Ok(shown(&transaction)
            .iter()
            .any(|(coin_id, _)| *coin_id == paid_coin_id))
    };

    let both = Offer::nonce(vec![first.coin_id(), second.coin_id()]);
    assert!(is_shown(both).await?);
    assert!(is_shown(first.coin_id()).await?);
    assert!(is_shown(Offer::nonce(vec![second.coin_id()])).await?);
    assert!(!is_shown(OTHER).await?);
    assert!(!is_shown(Offer::nonce(Vec::new())).await?);
    assert!(!is_shown(Offer::nonce(vec![first.coin_id(), OTHER])).await?);

    Ok(())
}

/// A payment isn't shown for two trades, whether they're signed separately or together.
#[test(tokio::test)]
async fn test_payment_for_two_trades() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coins = [wallet_coin(&alice, 1), wallet_coin(&alice, 2)];

    for (nonce, is_shown) in [
        (Bytes32::default(), [false, false, false]),
        (coins[0].coin_id(), [true, false, true]),
    ] {
        let (paid, assertion) = settle(OTHER, 6000, nonce, &[(alice.puzzle_hash, 6000)])?;
        let paid_coin_id = paid.coin.coin_id();
        let given = Conditions::new()
            .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
            .with(assertion);
        let first = spend(&alice, coins[0], given.clone())?;
        let second = spend(&alice, coins[1], given)?;

        for (trades, is_shown) in [
            (vec![first.clone()], is_shown[0]),
            (vec![second.clone()], is_shown[1]),
            (vec![first, second], is_shown[2]),
        ] {
            let count = trades.len();
            let transaction = certain(&alice, [trades, vec![paid.clone()]].concat()).await?;
            let received: Vec<_> = shown(&transaction)
                .into_iter()
                .filter(|(coin_id, _)| *coin_id == paid_coin_id)
                .collect();
            let expected = (paid_coin_id, vec![(alice.puzzle_hash, 6000)]);
            assert_eq!(received, vec![expected; usize::from(is_shown)]);
            assert_eq!(transaction.inputs.len(), count + usize::from(is_shown));
        }
    }

    Ok(())
}

/// A payment can't count for this transaction because of a coin that might not be spent in it, or
/// that another transaction can use as well.
#[test(tokio::test)]
async fn test_payment_for_other_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let change = Coin::new(coin.coin_id(), alice.puzzle_hash, 500);
    let revocable = wallet_cat(&alice, 5, Some(OTHER));

    // A token coin with a custom puzzle that needs the wallet's signature.
    let mut ctx = SpendContext::new();
    let custom =
        ctx.delegated_spend(Conditions::new().agg_sig_me(public_key(&alice), vec![7; 32].into()))?;
    let mut custom_cat = wallet_cat(&alice, 0, None);
    custom_cat.info.p2_puzzle_hash = ctx.tree_hash(custom.puzzle).into();
    custom_cat.coin.puzzle_hash = custom_cat.info.puzzle_hash().into();

    for coin_id in [
        change.coin_id(),
        revocable.coin.coin_id(),
        custom_cat.coin.coin_id(),
    ] {
        for nonce in [coin_id, Offer::nonce(vec![coin_id])] {
            let (paid, assertion) = settle(OTHER, 7000, nonce, &[(alice.puzzle_hash, 7000)])?;
            let given = Conditions::new()
                .create_coin(alice.puzzle_hash, 500, Memos::None)
                .with(assertion);
            let kept = Conditions::new().create_coin(alice.puzzle_hash, 5, Memos::None);
            let kept =
                StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, kept)?;
            Cat::spend_all(&mut ctx, &[CatSpend::new(revocable, kept)])?;
            Cat::spend_all(&mut ctx, &[CatSpend::new(custom_cat, custom)])?;
            let mut coin_spends = ctx.take();
            coin_spends.extend([spend(&alice, coin, given)?, paid]);

            let transaction = certain(&alice, coin_spends).await?;
            assert_eq!(transaction.inputs.len(), 3);
        }
    }

    Ok(())
}

/// A nonce can be made from all of the coins that the wallet had, as long as one of them can only be
/// spent in this transaction.
#[test(tokio::test)]
async fn test_payment_for_all_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let change = Coin::new(coin.coin_id(), alice.puzzle_hash, 500);
    let first = wallet_cat(&alice, 5, Some(OTHER));
    let second = wallet_cat(&alice, 6, Some(OTHER));

    for (coin_ids, is_shown) in [
        (vec![coin, first.coin, second.coin], true),
        (vec![coin, first.coin, second.coin, change], false),
        (vec![first.coin, second.coin], false),
    ] {
        let nonce = Offer::nonce(coin_ids.iter().map(Coin::coin_id).collect());
        let (paid, assertion) = settle(OTHER, 7000, nonce, &[(alice.puzzle_hash, 7000)])?;
        let paid_coin_id = paid.coin.coin_id();
        let given = Conditions::new()
            .create_coin(alice.puzzle_hash, 500, Memos::None)
            .with(assertion);

        let mut ctx = SpendContext::new();
        for cat in [first, second] {
            let kept =
                Conditions::new().create_coin(alice.puzzle_hash, cat.coin.amount, Memos::None);
            let kept =
                StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, kept)?;
            Cat::spend_all(&mut ctx, &[CatSpend::new(cat, kept)])?;
        }
        let mut coin_spends = ctx.take();
        coin_spends.extend([
            spend(&alice, coin, given)?,
            spend(&alice, change, Conditions::new().reserve_fee(500))?,
            paid,
        ]);

        let transaction = certain(&alice, coin_spends).await?;
        let mut coins = shown(&transaction).into_iter();
        assert_eq!(coins.any(|(id, _)| id == paid_coin_id), is_shown);
    }

    Ok(())
}

/// What a coin does isn't certain if somebody else can spend it, even if the wallet signs for it.
#[test(tokio::test)]
async fn test_coins_with_other_owners() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();
    let custody = StandardLayer::new(public_key(&alice));

    let clawback = ClawbackV2::new(OTHER, alice.puzzle_hash, 100, 1000, false);
    let returned = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
    let returned = custody.spend_with_conditions(&mut ctx, returned)?;
    let returned = clawback.receiver_spend(&mut ctx, returned)?;
    let clawback_coin = Coin::new(OTHER, clawback.tree_hash().into(), 1000);
    ctx.spend(clawback_coin, returned)?;

    let token = wallet_cat(&alice, 5, Some(OTHER));
    let nonce = Offer::nonce(vec![coin.coin_id()]);
    let (paid, assertion) = settle(OTHER, 7000, nonce, &[(alice.puzzle_hash, 7000)])?;
    let sent = Conditions::new()
        .create_coin(OTHER, 5, Memos::None)
        .with(assertion);
    let sent = custody.spend_with_conditions(&mut ctx, sent)?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(token, sent)])?;

    let mut coin_spends = ctx.take();
    coin_spends.extend([spend(&alice, coin, Conditions::new())?, paid]);
    let transaction = certain(&alice, coin_spends).await?;
    let sent = CatInfo::new(OTHER, Some(OTHER), OTHER).puzzle_hash().into();
    assert_eq!(
        shown(&transaction),
        [
            (clawback_coin.coin_id(), vec![]),
            (token.coin.coin_id(), vec![(sent, 5)]),
            (coin.coin_id(), vec![])
        ]
    );

    Ok(())
}

/// Only the first spend of an NFT is certain because of its announcement.
#[test(tokio::test)]
async fn test_nft_with_the_same_puzzle_twice() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let custody = StandardLayer::new(public_key(&alice));
    let coin = Coin::new(OTHER, alice.puzzle_hash, 2001);
    let message = Bytes::from(vec![5]);

    for is_own in [true, false] {
        let mut ctx = SpendContext::new();
        // Whoever gets the NFT in between gives it back.
        let give_back = |repeated: Bytes32| Conditions::new().create_coin(repeated, 1, Memos::None);
        let any_nft = ctx.alloc(&1)?;
        let between = if is_own {
            alice.puzzle_hash
        } else {
            ctx.tree_hash(any_nft).into()
        };

        let repeated = Conditions::new()
            .create_coin(between, 1, Memos::None)
            .create_coin(alice.puzzle_hash, 1000, Memos::None)
            .create_puzzle_announcement(message.clone());
        let repeated = Spend::new(ctx.alloc(&clvm_quote!(repeated))?, NodePtr::NIL);
        let repeated_hash = ctx.tree_hash(repeated.puzzle).into();

        let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
        let (mint, first) = Launcher::new(coin.coin_id(), 1).mint_eve_nft(
            &mut ctx,
            repeated_hash,
            metadata,
            NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
            OTHER,
            300,
        )?;
        let given = mint
            .assert_concurrent_spend(first.coin.coin_id())
            .assert_puzzle_announcement(announcement_id(first.coin.puzzle_hash, message.clone()));
        custody.spend(&mut ctx, coin, given)?;

        let next = first.spend(&mut ctx, repeated)?;
        let given_back = if is_own {
            custody.spend_with_conditions(&mut ctx, give_back(repeated_hash))?
        } else {
            Spend::new(any_nft, ctx.alloc(&give_back(repeated_hash))?)
        };
        let second = next.spend(&mut ctx, given_back)?;
        assert_eq!(second.coin.puzzle_hash, first.coin.puzzle_hash);
        let _ = second.spend(&mut ctx, repeated)?;

        // Only the first one is certain.
        let transaction = certain(&alice, ctx.take()).await?;
        let shown = shown(&transaction);
        assert!(
            shown
                .iter()
                .any(|(coin_id, _)| *coin_id == first.coin.coin_id())
        );
        assert!(
            shown
                .iter()
                .all(|(coin_id, _)| *coin_id != second.coin.coin_id())
        );
        assert_eq!(transaction.actual_fee, Some(1000));
    }

    Ok(())
}

/// Apps can mint an NFT that belongs to a DID from the start.
#[test(tokio::test)]
async fn test_mint_for_did() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let custody = StandardLayer::new(public_key(&alice));
    let empty_list = ().tree_hash().into();

    for (recovery_list_hash, num_verifications, has_other_owner) in [
        (None, 1, false),
        (Some(empty_list), 0, false),
        (Some(empty_list), 1, false),
        (Some(OTHER), 0, false),
        (Some(OTHER), 1, true),
    ] {
        for has_transfer in [false, true] {
            let mut ctx = SpendContext::new();
            let (_, did) = Launcher::new(OTHER, 1).create_did(
                &mut ctx,
                recovery_list_hash,
                num_verifications,
                HashedPtr::NIL,
                &custody,
            )?;
            ctx.take();

            let launcher_id = did.info.launcher_id;
            let inner_puzzle_hash = did.info.inner_puzzle_hash().into();
            let transfer = has_transfer
                .then(|| TransferNft::new(Some(launcher_id), Vec::new(), Some(inner_puzzle_hash)));
            let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
            let mint = NftMint::new(metadata, alice.puzzle_hash, 300, transfer);
            let (conditions, _) = IntermediateLauncher::new(did.coin.coin_id(), 0, 1)
                .create(&mut ctx)?
                .mint_nft(&mut ctx, &mint)?;
            let _ = did.update(&mut ctx, &custody, conditions)?;

            let coin_spends = ctx.take();
            let count = if has_other_owner {
                1
            } else {
                coin_spends.len()
            };
            let transaction = certain(&alice, coin_spends).await?;
            assert_eq!(transaction.inputs.len(), count);
        }
    }

    Ok(())
}

/// A DID can't be recovered without anyone who has to agree to that.
#[test]
fn test_recover_did_by_nobody() -> anyhow::Result<()> {
    let mut ctx = SpendContext::new();
    let solution = DidSolution::<NodePtr>::Recover(Box::new(DidRecoverySolution {
        amount: 1,
        new_inner_puzzle_hash: OTHER,
        recovery_coins: Vec::new(),
        public_key: PublicKey::default(),
        recovery_list_reveal: Vec::new(),
    }));
    let solution = ctx.alloc(&solution)?;

    for num_verifications in [0, 1] {
        let info = DidInfo::new(
            OTHER,
            Some(().tree_hash().into()),
            num_verifications,
            HashedPtr::NIL,
            OTHER,
        );
        let layers = info.into_layers(NodePtr::NIL);
        let puzzle = layers.inner_puzzle.construct_puzzle(&mut ctx)?;
        assert!(ctx.run(puzzle, solution).is_err());
    }

    Ok(())
}

/// What somebody else pays with one spend can't be shown for every transaction that needs it.
#[test(tokio::test)]
async fn test_spend_for_several_transactions() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let message = Bytes::from(vec![5]);

    for puzzle_hash in [alice.puzzle_hash, OTHER] {
        let pay = Conditions::new()
            .create_coin(puzzle_hash, 1000, Memos::None)
            .create_coin_announcement(message.clone());

        // The coin has nothing itself, so it uses what the wallet leaves.
        for amount in [0, 1000] {
            let paid = quoted_spend(OTHER, amount, pay.clone())?;
            let id = announcement_id(paid.coin.coin_id(), message.clone());
            let given = spend(&alice, coin, Conditions::new().assert_coin_announcement(id))?;
            let transaction = certain(&alice, vec![given, paid]).await?;
            assert_eq!(shown(&transaction), [(coin.coin_id(), vec![])]);
            assert_eq!(transaction.actual_fee, Some(1000));
        }

        // Only one transaction can spend a coin that comes from the wallet's.
        let settlement = settlement_puzzle_hash();
        let paid_hash = quoted_spend(OTHER, 1000, pay.clone())?.coin.puzzle_hash;
        let payments = [(paid_hash, 1000)];
        let (settled, assertion) = settle(coin.coin_id(), 1000, coin.coin_id(), &payments)?;
        let paid = quoted_spend(settled.coin.coin_id(), 1000, pay)?;
        let paid_id = paid.coin.coin_id();
        let given = Conditions::new()
            .create_coin(settlement, 1000, Memos::None)
            .with(assertion)
            .assert_concurrent_spend(paid_id);
        let given = spend(&alice, coin, given)?;
        let transaction = certain(&alice, vec![given, settled, paid]).await?;
        assert!(shown(&transaction).contains(&(paid_id, vec![(puzzle_hash, 1000)])));
        assert_eq!(transaction.actual_fee, Some(0));

        // The same goes for a payment with a nonce that comes from them.
        for (nonce, is_shared) in [(coin.coin_id(), false), (Bytes32::default(), true)] {
            let payments = [(puzzle_hash, 1000)];
            let (paid, assertion) = settle(coin.coin_id(), 1000, nonce, &payments)?;
            let paid_id = paid.coin.coin_id();
            let given = Conditions::new()
                .create_coin(settlement, 1000, Memos::None)
                .with(assertion);
            let given = spend(&alice, coin, given)?;
            let transaction = certain(&alice, vec![given, paid]).await?;
            let mut expected = vec![(coin.coin_id(), vec![(settlement, 1000)])];
            if !is_shared || puzzle_hash == OTHER {
                expected.push((paid_id, vec![(puzzle_hash, 1000)]));
                assert_eq!(transaction.inputs[1].outputs[0].is_shared, is_shared);
            }
            assert_eq!(shown(&transaction), expected);
            assert_eq!(transaction.actual_fee, Some(0));
        }
    }

    Ok(())
}

/// Others can't make it seem like the wallet agreed to a fee.
#[test(tokio::test)]
async fn test_fee_declared_by_others() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let declare = Conditions::new().reserve_fee(600);
    let kept = Conditions::new().create_coin(alice.puzzle_hash, 400, Memos::None);

    let coin_spends = vec![spend(&alice, coin, kept.clone().reserve_fee(600))?];
    assert_eq!(certain(&alice, coin_spends).await?.fee, 600);

    // Another transaction could insist on the last one as well.
    for (parent, is_needed) in [(Bytes32::default(), false), (OTHER, false), (OTHER, true)] {
        let declared = quoted_spend(parent, 0, declare.clone())?;
        let mut given = kept.clone();
        if is_needed {
            given = given.assert_concurrent_spend(declared.coin.coin_id());
        }
        let coin_spends = vec![spend(&alice, coin, given)?, declared];
        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(transaction.fee, 0);
        assert_eq!(transaction.actual_fee, Some(600));
    }

    // The issuer of a revocable token could spend it without the fee.
    let mut ctx = SpendContext::new();
    let cat = wallet_cat(&alice, 1000, Some(OTHER));
    let sent = Conditions::new()
        .create_coin(OTHER, 1000, Memos::None)
        .reserve_fee(1000);
    let sent = StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, sent)?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, sent)])?;
    let mut coin_spends = ctx.take();
    coin_spends.push(spend(&alice, coin, Conditions::new())?);
    let transaction = certain(&alice, coin_spends).await?;
    assert_eq!(transaction.fee, 0);
    assert_eq!(transaction.actual_fee, Some(1000));

    // The wallet doesn't pay for a fee that somebody else has the money for.
    let declared = quoted_spend(OTHER, 600, declare)?;
    let sent = Conditions::new().create_coin(OTHER, 1000, Memos::None);
    let coin_spends = vec![spend(&alice, coin, sent)?, declared];
    let transaction = certain(&alice, coin_spends).await?;
    assert_eq!(transaction.fee, 0);
    assert_eq!(transaction.actual_fee, Some(0));

    Ok(())
}

/// Somebody else's part can be missing a signature that its puzzle checks.
#[test(tokio::test)]
async fn test_unfinished_spend_of_others() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();

    // This is `secp256k1_verify`.
    let verify = ctx.new_atom(&[0x13, 0xd6, 0x1f, 0x00])?;
    let key = Bytes::from(K1Pair::new(1).pk.to_bytes().to_vec());
    let args = clvm_list!(
        clvm_quote!(key),
        clvm_quote!(OTHER),
        clvm_quote!(Bytes::from(vec![1; 64]))
    );
    let puzzle = ctx.alloc(&(verify, args))?;
    let other = Coin::new(OTHER, ctx.tree_hash(puzzle).into(), 1000);
    ctx.spend(other, Spend::new(puzzle, NodePtr::NIL))?;
    let mut coin_spends = ctx.take();
    assert!(Transaction::from_coin_spends(coin_spends.clone()).is_err());

    let given = Conditions::new().create_coin(OTHER, 1000, Memos::None);
    coin_spends.push(spend(&alice, coin, given)?);
    let transaction = certain(&alice, coin_spends.clone()).await?;
    assert_eq!(shown(&transaction), [(coin.coin_id(), vec![(OTHER, 1000)])]);

    // It doesn't say anything about a coin that seems to come from it either.
    let signed = AggSigMe::new(public_key(&alice), vec![7; 32].into());
    let custom = quoted_spend(other.coin_id(), 1000, Conditions::new().with(signed))?;
    coin_spends.push(custom.clone());
    let requested = requested(&alice, coin_spends).await?;
    assert_eq!(requested.unidentified, [custom.coin]);

    Ok(())
}

/// What the wallet pays for is a part of the fee if it isn't shown, but not what others pay for.
#[test(tokio::test)]
async fn test_fee_with_uncertain_outputs() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let clawback = ClawbackV2::new(alice.puzzle_hash, OTHER, 1, 500, false);

    for (amount, fee) in [(0, 500), (200, 300), (500, 0), (600, 100)] {
        for is_clawback in [false, true] {
            // The memos only exist in the context that they're made in.
            let mut ctx = SpendContext::new();
            let created = if is_clawback {
                let memos = ctx.memos(&(OTHER, (clawback.memo(), ())))?;
                Conditions::new().create_coin(clawback.tree_hash().into(), 500, memos)
            } else {
                Conditions::new().create_coin(alice.puzzle_hash, 500, Memos::None)
            };
            let puzzle = ctx.alloc(&clvm_quote!(created))?;
            let other = Coin::new(OTHER, ctx.tree_hash(puzzle).into(), amount);
            ctx.spend(other, Spend::new(puzzle, NodePtr::NIL))?;
            let other = ctx.take().remove(0);

            let given = Conditions::new()
                .create_coin(
                    alice.puzzle_hash,
                    1000 - 500_u64.saturating_sub(amount),
                    Memos::None,
                )
                .assert_concurrent_spend(other.coin.coin_id());
            let given = spend(&alice, coin, given)?;

            let transaction = certain(&alice, vec![given, other]).await?;
            assert_eq!(transaction.inputs.len(), 1);
            assert_eq!(transaction.actual_fee, Some(fee));
        }
    }

    Ok(())
}

/// Somebody else's coin can create more than it has out of what the wallet's coins leave, so that's
/// the wallet's as well.
#[test(tokio::test)]
async fn test_fee_through_coins_that_create_more() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let returned = |amount: u64| {
        Conditions::new()
            .create_coin(alice.puzzle_hash, amount - 1, Memos::None)
            .create_coin(OTHER, 1, Memos::None)
    };

    // A coin with nothing in it, directly and through another coin.
    let puzzle_hash = quoted_spend(OTHER, 1000, returned(1000))?.coin.puzzle_hash;
    let passed_on = Conditions::new().create_coin(puzzle_hash, 1000, Memos::None);
    let passed_on_hash = quoted_spend(OTHER, 1000, passed_on.clone())?
        .coin
        .puzzle_hash;

    for is_direct in [true, false] {
        let next = if is_direct {
            puzzle_hash
        } else {
            passed_on_hash
        };
        let given = Conditions::new().create_coin(next, 1000, Memos::None);
        let other = quoted_spend(OTHER, 0, given)?;
        let mut parent = other.coin.coin_id();
        let spent = Conditions::new().assert_concurrent_spend(parent);
        let mut coin_spends = vec![spend(&alice, coin, spent)?, other];

        if !is_direct {
            coin_spends.push(quoted_spend(parent, 1000, passed_on.clone())?);
            parent = coin_spends[2].coin.coin_id();
        }

        coin_spends.push(quoted_spend(parent, 1000, returned(1000))?);

        // Another transaction could use the same coins.
        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(shown(&transaction), [(coin.coin_id(), vec![])]);
        assert_eq!(transaction.actual_fee, Some(1000));
    }

    // A settlement coin that pays more than it has. It isn't shown what becomes of that.
    let nonce = coin.coin_id();
    let (_, next_assertion) = settle(OTHER, 1000, nonce, &[(OTHER, 1)])?;
    for (next, fee) in [(puzzle_hash, 0), (settlement_puzzle_hash(), 999)] {
        let (paid, assertion) = settle(OTHER, 0, nonce, &[(next, 1000)])?;
        let paid_id = paid.coin.coin_id();
        let mut spent = Conditions::new().with(assertion);
        let last = if next == puzzle_hash {
            let last = quoted_spend(paid_id, 1000, returned(1000))?;
            spent = spent.assert_concurrent_spend(last.coin.coin_id());
            last
        } else {
            spent = spent.with(next_assertion);
            settle(paid_id, 1000, nonce, &[(OTHER, 1)])?.0
        };
        let spent = spend(&alice, coin, spent)?;
        let transaction = certain(&alice, vec![spent, paid, last]).await?;
        assert_eq!(
            shown(&transaction),
            [(coin.coin_id(), vec![]), (paid_id, vec![(next, 1000)])]
        );
        assert_eq!(transaction.actual_fee, Some(fee));
    }

    // Others can pay for something with several coins too, and one of them creates everything. Some
    // of it can be for somebody else.
    let (paid, assertion) = settle(OTHER, 8, coin.coin_id(), &[(alice.puzzle_hash, 6)])?;
    let given = Conditions::new().create_coin(settlement_puzzle_hash(), 8, Memos::None);
    let first = quoted_spend(OTHER, 5, given)?;
    let second = quoted_spend(OTHER, 3, Conditions::new())?;
    let mut paid = paid;
    paid.coin.parent_coin_info = first.coin.coin_id();
    let paid_id = paid.coin.coin_id();
    let spent = Conditions::new()
        .create_coin(OTHER, 1000, Memos::None)
        .with(assertion);
    let spent = spend(&alice, coin, spent)?;
    let transaction = certain(&alice, vec![spent, first, second, paid]).await?;
    assert_eq!(transaction.actual_fee, Some(2));
    assert!(shown(&transaction).contains(&(paid_id, vec![(alice.puzzle_hash, 6)])));

    Ok(())
}

/// It isn't certain what a coin does if the signature isn't for any conditions in particular.
#[test(tokio::test)]
async fn test_fee_of_own_coins_with_open_spends() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let layer = StandardLayer::new(public_key(&alice));
    let clawback = ClawbackV2::new(OTHER, alice.puzzle_hash, 1, 700, false);

    for is_saved in [false, true] {
        if is_saved {
            let mut tx = alice.wallet.db.tx().await?;
            tx.insert_clawback_p2_puzzle(clawback).await?;
            tx.commit().await?;
        }

        // The conditions come from the solution, which isn't signed.
        let mut ctx = SpendContext::new();
        let puzzle = ctx.alloc(&1)?;
        let kept = Conditions::new().create_coin(alice.puzzle_hash, 700, Memos::None);
        let solution = ctx.alloc(&kept)?;
        let spend = layer.delegated_inner_spend(&mut ctx, Spend::new(puzzle, solution))?;
        let spend = clawback.receiver_spend(&mut ctx, spend)?;
        let coin = Coin::new(OTHER, clawback.tree_hash().into(), 700);
        ctx.spend(coin, spend)?;

        let requested = requested(&alice, ctx.take()).await?;
        assert_eq!(shown(&requested.certain), [(coin.coin_id(), vec![])]);
        let (fee, unaccounted) = if is_saved {
            (700, Vec::new())
        } else {
            (0, vec![Unaccounted::Xch(700)])
        };
        assert_eq!(requested.certain.actual_fee, Some(fee));
        assert_eq!(requested.unaccounted, unaccounted);
        // It's one of the wallet's own puzzles once it's saved.
        assert_eq!(requested.unidentified.is_empty(), is_saved);
    }

    Ok(())
}

/// What the wallet gives is still its own after it goes through other coins, so none of it can be left
/// out without being a part of the fee.
#[test(tokio::test)]
async fn test_fee_through_other_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let settlement = Coin::new(coin.coin_id(), settlement_puzzle_hash(), 500);
    let custom = |amount| {
        Conditions::new()
            .create_coin(OTHER, amount, Memos::None)
            .agg_sig_me(public_key(&alice), vec![7; 32].into())
    };
    let given = Conditions::new()
        .create_coin(settlement_puzzle_hash(), 500, Memos::None)
        .create_coin(alice.puzzle_hash, 500, Memos::None);
    let expected = (
        coin.coin_id(),
        vec![(settlement_puzzle_hash(), 500), (alice.puzzle_hash, 500)],
    );

    // Everything that goes to the settlement coin is shown, since not all of its payments are.
    let hidden = quoted_spend(settlement.coin_id(), 499, custom(499))?;
    let payments = [(OTHER, 1), (hidden.coin.puzzle_hash, 499)];
    let (paid, assertion) = settle(coin.coin_id(), 500, coin.coin_id(), &payments)?;
    let spent = spend(&alice, coin, given.clone().with(assertion))?;
    let transaction = certain(&alice, vec![spent, paid, hidden]).await?;
    assert_eq!(shown(&transaction), slice::from_ref(&expected));
    assert_eq!(transaction.actual_fee, Some(0));

    // This coin always does the same thing, but the wallet doesn't own it.
    let hidden_puzzle_hash = quoted_spend(OTHER, 498, custom(498))?.coin.puzzle_hash;
    let passed_on = Conditions::new()
        .create_coin(hidden_puzzle_hash, 498, Memos::None)
        .create_coin(OTHER, 1, Memos::None);
    let passed_on = quoted_spend(settlement.coin_id(), 499, passed_on)?;
    let hidden = quoted_spend(passed_on.coin.coin_id(), 498, custom(498))?;
    let payments = [(OTHER, 1), (passed_on.coin.puzzle_hash, 499)];
    let (paid, assertion) = settle(coin.coin_id(), 500, coin.coin_id(), &payments)?;
    let spent = given
        .clone()
        .with(assertion)
        .assert_concurrent_spend(passed_on.coin.coin_id());
    let spent = spend(&alice, coin, spent)?;
    let passed_on_coin_id = passed_on.coin.coin_id();
    let transaction = certain(&alice, vec![spent, paid, passed_on, hidden]).await?;
    assert_eq!(
        shown(&transaction),
        [
            expected.clone(),
            (settlement.coin_id(), payments.to_vec()),
            (passed_on_coin_id, vec![(OTHER, 1)]),
        ]
    );
    assert_eq!(transaction.actual_fee, Some(498));

    // Only this transaction can spend a coin that comes from the wallet's.
    let returned = Conditions::new().create_coin(alice.puzzle_hash, 499, Memos::None);
    let returned = quoted_spend(settlement.coin_id(), 499, returned)?;
    let payments = [(OTHER, 1), (returned.coin.puzzle_hash, 499)];
    let (paid, assertion) = settle(coin.coin_id(), 500, coin.coin_id(), &payments)?;
    let returned_coin_id = returned.coin.coin_id();
    let spent = given
        .with(assertion)
        .assert_concurrent_spend(returned_coin_id);
    let spent = spend(&alice, coin, spent)?;
    let transaction = certain(&alice, vec![spent, paid, returned]).await?;
    assert_eq!(
        shown(&transaction),
        [
            expected,
            (settlement.coin_id(), payments.to_vec()),
            (returned_coin_id, vec![(alice.puzzle_hash, 499)]),
        ]
    );
    assert_eq!(transaction.actual_fee, Some(0));

    Ok(())
}

/// Two CHIP-0052 siblings can ask for the same payment. A separate signed spend
/// insisting on that payment must not turn it into additional income.
#[test(tokio::test)]
async fn test_payment_shared_by_sibling_fills_and_a_request() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut ctx = SpendContext::new();
    let info = PartialOfferInfo::from_amounts(
        PartialOfferAsset::Xch,
        PartialOfferAsset::Cat {
            asset_id: OTHER,
            hidden_puzzle_hash: None,
        },
        alice.puzzle_hash,
        600.try_into()?,
        300.try_into()?,
    );
    let parent = Bytes32::new([42; 32]);
    let sibling =
        |amount| PartialOffer::new(Coin::new(parent, info.puzzle_hash(), amount), None, info);
    let first = sibling(600);
    let second = sibling(800);
    let payment = first.notarized_payment(&mut ctx, 100)?;
    let hash = tree_hash_notarized_payment(&ctx, &payment);
    let other_payment = second.notarized_payment(&mut ctx, 100)?;
    assert_eq!(hash, tree_hash_notarized_payment(&ctx, &other_payment));
    for offer in [first, second] {
        let fill = offer.fill_spend(&mut ctx, 100)?;
        ctx.spend(offer.coin, fill)?;
    }

    let mut cat = wallet_cat(&alice, 100, None);
    cat.info.p2_puzzle_hash = settlement_puzzle_hash();
    cat.coin.puzzle_hash = cat.info.puzzle_hash().into();
    let paid = SettlementLayer
        .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, paid)])?;
    let mut spends = ctx.take();
    let signed = wallet_coin(&alice, 1);
    let assertion = payment_assertion(cat.coin.puzzle_hash, hash);
    spends.push(spend(&alice, signed, Conditions::new().with(assertion))?);
    let result = requested(&alice, spends).await?;
    assert_eq!(shown(&result.certain), [(signed.coin_id(), vec![])]);
    assert_eq!(result.unguaranteed.len(), 1);
    assert_eq!(result.unguaranteed[0].coin_spend.coin, cat.coin);
    assert_eq!(result.unguaranteed[0].outputs.len(), 1);
    assert_eq!(result.unguaranteed[0].outputs[0].coin.amount, 100);
    Ok(())
}

/// Even the wallet's own settlement coin has another spending path if it is revocable.
#[test(tokio::test)]
async fn test_revocable_receipt_from_own_settlement() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut ctx = SpendContext::new();
    let cat = wallet_cat(&alice, 1000, Some(OTHER));
    let settlement = cat.child(settlement_puzzle_hash(), 1000);
    let coin = wallet_coin(&alice, 1);
    let payment = NotarizedPayment::new(
        coin.coin_id(),
        vec![Payment::new(alice.puzzle_hash, 1000, Memos::None)],
    );
    let assertion = payment_assertion(
        settlement.coin.puzzle_hash,
        tree_hash_notarized_payment(&ctx, &payment),
    );
    let paid = SettlementLayer
        .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
    let given = StandardLayer::new(public_key(&alice)).spend_with_conditions(
        &mut ctx,
        Conditions::new().create_coin(settlement_puzzle_hash(), 1000, Memos::None),
    )?;
    Cat::spend_all(
        &mut ctx,
        &[CatSpend::new(cat, given), CatSpend::new(settlement, paid)],
    )?;
    let mut spends = ctx.take();
    spends.push(spend(&alice, coin, Conditions::new().with(assertion))?);
    let result = requested(&alice, spends).await?;
    assert!(
        !result
            .certain
            .inputs
            .iter()
            .any(|input| input.coin_spend.coin == settlement.coin)
    );
    assert_eq!(result.unguaranteed.len(), 1);
    assert_eq!(result.unguaranteed[0].coin_spend.coin, settlement.coin);
    Ok(())
}

/// Exercising an option doesn't prove that a revocable settlement paid its creator.
#[test(tokio::test)]
async fn test_revocable_strike_payment_is_not_guaranteed() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(10000).await?;
    let (spends, asset_id) = alice
        .wallet
        .issue_cat_with_hidden_puzzle_hash(1000, 0, None, Some(OTHER))
        .await?;
    alice.transact(spends).await?;
    alice.wait_for_coins().await;
    let mint = WalletOptionMint {
        expiration_seconds: 1 << 40,
        underlying_type: OptionType::Xch { amount: 3000 },
        strike_type: OptionType::RevocableCat {
            asset_id,
            hidden_puzzle_hash: OTHER,
            amount: 70,
        },
    };
    let (spends, option) = alice.wallet.mint_option(mint, 0).await?;
    alice.transact(spends).await?;
    alice.wait_for_coins().await;
    let spends = alice
        .wallet
        .exercise_options(vec![option.info.launcher_id], 0)
        .await?;
    let result = requested(&alice, spends).await?;
    let is_strike = |output: &TransactionOutput| pays(output, alice.puzzle_hash, 70);
    assert!(
        !result
            .certain
            .inputs
            .iter()
            .flat_map(|input| &input.outputs)
            .any(is_strike)
    );
    assert!(
        result
            .unguaranteed
            .iter()
            .flat_map(|input| &input.outputs)
            .any(is_strike)
    );
    Ok(())
}

/// The memos of a payment don't change who it's for.
#[test(tokio::test)]
async fn test_payment_with_other_memos() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();
    let memos = ctx.memos(&(OTHER, PartialOfferAsset::Xch))?;

    for (hidden, nonce, is_shown) in [
        (None, OTHER, false),
        (None, coin.coin_id(), true),
        (Some(OTHER), coin.coin_id(), false),
    ] {
        let mut cat = wallet_cat(&alice, 6000, hidden);
        cat.info.p2_puzzle_hash = settlement_puzzle_hash();
        cat.coin.puzzle_hash = cat.info.puzzle_hash().into();
        let payments = vec![Payment::new(alice.puzzle_hash, 6000, memos)];
        let payment = NotarizedPayment::new(nonce, payments);
        let hash = tree_hash_notarized_payment(&ctx, &payment);
        let assertion = payment_assertion(cat.coin.puzzle_hash, hash);
        let paid = SettlementLayer
            .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, paid)])?;
        let mut coin_spends = ctx.take();
        coin_spends.push(spend(&alice, coin, Conditions::new().with(assertion))?);

        let result = requested(&alice, coin_spends).await?;
        assert_eq!(result.certain.inputs.len() == 2, is_shown);
        assert_eq!(result.unguaranteed.len(), usize::from(!is_shown));
    }

    Ok(())
}

/// The programs of a token or NFT can add conditions that depend on more than what's signed.
#[test(tokio::test)]
async fn test_custom_programs() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let custody = StandardLayer::new(public_key(&alice));
    let mut ctx = SpendContext::new();

    // These add a payment to the wallet.
    let pay = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
    let tail = ctx.delegated_spend(pay.clone())?.puzzle;
    let pay = ctx.alloc(&pay)?;
    let updater = ctx.alloc(&clvm_list!(
        4,
        clvm_list!(4, 2, clvm_list!(4, 5, ())),
        clvm_list!(4, (1, pay), ())
    ))?;

    let info = CatInfo::new(ctx.tree_hash(tail).into(), None, alice.puzzle_hash);
    let cat = Cat::new(Coin::new(OTHER, info.puzzle_hash().into(), 5), None, info);
    let run_tail = Conditions::new().run_cat_tail(None, tail, NodePtr::NIL);
    let run_tail = custody.spend_with_conditions(&mut ctx, run_tail)?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, run_tail)])?;

    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let launcher = Coin::new(OTHER, SINGLETON_LAUNCHER_HASH.into(), 1);
    let updater_hash = ctx.tree_hash(updater).into();
    let info = NftInfo::new(
        launcher.coin_id(),
        metadata,
        updater_hash,
        None,
        OTHER,
        300,
        alice.puzzle_hash,
    );
    let proof = Proof::Eve(EveProof {
        parent_parent_coin_info: OTHER,
        parent_amount: 1,
    });
    let coin = Coin::new(launcher.coin_id(), info.puzzle_hash().into(), 1);
    let nft = Nft::new(coin, proof, info);
    let update = Conditions::new()
        .create_coin(OTHER, 1, Memos::None)
        .update_nft_metadata(updater, NodePtr::NIL);
    let update = custody.spend_with_conditions(&mut ctx, update)?;
    let _ = nft.spend(&mut ctx, update)?;

    let transaction = certain(&alice, ctx.take()).await?;
    assert_eq!(
        shown(&transaction),
        [(cat.coin.coin_id(), vec![]), (coin.coin_id(), vec![])]
    );

    // The same goes for a coin that the wallet creates.
    let coin = wallet_coin(&alice, 1);
    let kept = Conditions::new()
        .create_coin(alice.puzzle_hash, 500, Memos::None)
        .create_coin(OTHER, 500, Memos::None);
    let genesis_tail = ctx.curry(GenesisByCoinIdTailArgs::new(coin.coin_id()))?;
    let issuer = SecretKey::from_seed(&[5; 32]).public_key();
    let issuer_tail = ctx.curry(EverythingWithSignatureTailArgs::new(issuer))?;

    for (tail, kept, is_shown) in [
        (tail, Conditions::new(), false),
        (genesis_tail, kept.clone(), true),
        (issuer_tail, kept, true),
    ] {
        let issued = ctx.delegated_spend(kept.run_cat_tail(None, tail, NodePtr::NIL))?;
        let info = CatInfo::new(
            ctx.tree_hash(tail).into(),
            None,
            ctx.tree_hash(issued.puzzle).into(),
        );
        let eve = Coin::new(coin.coin_id(), info.puzzle_hash().into(), 1000);
        let issued = CatSpend::new(Cat::new(eve, None, info), issued);
        Cat::spend_all(&mut ctx, &[issued])?;
        let mut coin_spends = ctx.take();
        let sent = Conditions::new()
            .create_coin(eve.puzzle_hash, 1000, Memos::None)
            .assert_concurrent_spend(eve.coin_id());
        coin_spends.push(spend(&alice, coin, sent)?);

        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(transaction.inputs.len() == 2, is_shown);
    }

    Ok(())
}

/// What a token's rules do can depend on where the coin says that it came from, which isn't signed.
#[test(tokio::test)]
async fn test_token_rules() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let custody = StandardLayer::new(public_key(&alice));
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();

    // These return their solution, but only if there's a lineage proof.
    let rules = ctx.alloc(&clvm_list!(3, 5, 95, ()))?;
    let known_rules = ctx.curry(GenesisByCoinIdTailArgs::new(OTHER))?;
    let payment = Conditions::new().create_coin(alice.puzzle_hash, 5000, Memos::None);
    let payment = ctx.alloc(&payment)?;

    let info = CatInfo::new(ctx.tree_hash(rules).into(), None, alice.puzzle_hash);
    let parent = Coin::new(OTHER, info.puzzle_hash().into(), 1);
    let proof = LineageProof {
        parent_parent_coin_info: OTHER,
        parent_inner_puzzle_hash: alice.puzzle_hash,
        parent_amount: 1,
    };
    let token = Coin::new(parent.coin_id(), info.puzzle_hash().into(), 1);
    let kept = Conditions::new().create_coin(alice.puzzle_hash, 1, Memos::None);
    let run_rules = kept.clone().run_cat_tail(None, rules, payment);

    for proof in [Some(proof), None] {
        let run_rules = custody.spend_with_conditions(&mut ctx, run_rules.clone())?;
        let cat = CatSpend::new(Cat::new(token, proof, info), run_rules);
        Cat::spend_all(&mut ctx, &[cat])?;
        let mut coin_spends = ctx.take();
        let sent = Conditions::new().create_coin(OTHER, 1000, Memos::None);
        coin_spends.push(spend(&alice, coin, sent)?);
        assert_eq!(
            Transaction::from_coin_spends(coin_spends.clone())?.inputs[0]
                .outputs
                .len(),
            1 + usize::from(proof.is_some())
        );

        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(
            shown(&transaction),
            [
                (token.coin_id(), vec![]),
                (coin.coin_id(), vec![(OTHER, 1000)])
            ]
        );
    }

    // The token's puzzle goes by the opcode and the amount, whatever else there is.
    let with_more = ctx.alloc(&clvm_list!(51, (), -113, rules, payment, 1))?;
    let with_puzzle_hash = ctx.alloc(&clvm_list!(51, OTHER, -113, rules, payment))?;
    let with_invalid_hash = ctx.alloc(&clvm_list!(51, 1, -113, rules, payment))?;

    // The SDK recognizes a 32-byte puzzle hash as well as nil. Neither
    // fixes the effects of custom rules. A malformed hash still fails parsing.
    for (run_rules, is_refused) in [
        (kept.clone().with(Condition::Other(with_more)), false),
        (kept.clone().with(Condition::Other(with_puzzle_hash)), false),
        (kept.clone().with(Condition::Other(with_invalid_hash)), true),
        (
            kept.run_cat_tail(None, known_rules, NodePtr::NIL)
                .run_cat_tail(None, rules, payment),
            false,
        ),
    ] {
        let run_rules = custody.spend_with_conditions(&mut ctx, run_rules)?;
        let inner = CatSpend::new(Cat::new(token, Some(proof), info), run_rules);
        let solution = CatSolution {
            inner_puzzle_solution: inner.spend.solution,
            lineage_proof: Some(proof),
            prev_coin_id: token.coin_id(),
            this_coin_info: token,
            next_coin_proof: CoinProof {
                parent_coin_info: token.parent_coin_info,
                inner_puzzle_hash: alice.puzzle_hash,
                amount: 1,
            },
            prev_subtotal: 0,
            extra_delta: 0,
        };
        let puzzle = info.construct_puzzle(&mut ctx, inner.spend.puzzle)?;
        let solution = ctx.alloc(&solution)?;
        ctx.spend(token, Spend::new(puzzle, solution))?;

        let signed = alice
            .wallet
            .find_signed_coins(&ctx.take(), &alice.agg_sig, None)
            .await;
        if is_refused {
            assert!(matches!(signed, Err(WalletError::UnfixedSpend(id)) if id == token.coin_id()));
        } else {
            assert!(signed?.open.contains(&token.coin_id()));
        }
    }

    // Payments can't run any rules, since their amounts have to be positive.
    let settlement = ctx.alloc_mod::<SettlementPayment>()?;
    for (amount, is_valid) in [(113, true), (-113, false)] {
        let paid = clvm_list!(clvm_list!(OTHER, clvm_list!((), amount, rules, payment)));
        let paid = ctx.alloc(&paid)?;
        assert_eq!(run_puzzle(&mut ctx, settlement, paid).is_ok(), is_valid);
    }

    Ok(())
}

/// Everything that Sage does by itself is certain.
#[test(tokio::test)]
async fn test_own_transactions() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;

    let coin_spends = alice.wallet.create_did(10).await?.0;
    assert_all_shown(&alice, coin_spends, 10, None).await?;

    let (coin_spends, did) = alice.wallet.create_did(0).await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;
    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: None,
        royalty_basis_points: 0,
    };
    let (coin_spends, _) = alice
        .wallet
        .bulk_mint_nfts(10, did.info.launcher_id, vec![mint.clone(), mint])
        .await?;
    assert_all_shown(&alice, coin_spends, 10, None).await?;

    let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 10, None).await?;
    assert_all_shown(&alice, coin_spends.clone(), 10, None).await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;

    // Sending more than one of the coins has needs both of them.
    for (puzzle_hash, amount) in [(alice.puzzle_hash, 500), (OTHER, 750)] {
        let sent = vec![(puzzle_hash, amount)];
        let coin_spends = alice
            .wallet
            .send_cat(asset_id, sent, 10, true, Vec::new(), None)
            .await?;
        assert_all_shown(&alice, coin_spends.clone(), 10, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
    }

    Ok(())
}

/// What an exercised option gives is only received with the payments that the transaction insists
/// on.
#[test(tokio::test)]
async fn test_own_options() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(10000).await?;
    let mut bob = alice.next(10000).await?;
    let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;

    let sent = vec![(bob.puzzle_hash, 500)];
    let coin_spends = alice
        .wallet
        .send_cat(asset_id, sent, 0, true, Vec::new(), None)
        .await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;
    bob.wait_for_puzzles().await;

    let token = |amount| OptionType::Cat { asset_id, amount };
    let xch = |amount| OptionType::Xch { amount };

    for (underlying_type, strike_type) in [
        (token(400), xch(5000)),
        (xch(3000), xch(200)),
        (xch(3000), token(70)),
        (token(50), token(20)),
    ] {
        let mint = WalletOptionMint {
            expiration_seconds: 1 << 40,
            underlying_type,
            strike_type,
        };
        let (coin_spends, option) = alice.wallet.mint_option(mint, 0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let option_ids = vec![option.info.launcher_id];
        // The creator's coin isn't the wallet's to give away, so only what comes from it is shown.
        let underlying_coin_id = Some(option.info.underlying_coin_id);
        // The creator is owed the strike payment for the underlying asset, so it can't count for
        // anything else that happens when the option is exercised.
        let cancel = alice.wallet.cancel_options(option_ids.clone(), 10).await?;
        let exercise = alice
            .wallet
            .exercise_options(option_ids.clone(), 10)
            .await?;
        for (coin_spends, is_cancelled) in [(cancel, true), (exercise, false)] {
            let requested = requested(&alice, coin_spends).await?;
            assert!(requested.unidentified.is_empty());
            let transaction = requested.certain;
            let is_paid = |amounts: RangeInclusive<u64>| {
                let mut outputs = transaction.inputs.iter().flat_map(|input| &input.outputs);
                outputs.any(|output| {
                    amounts.contains(&output.coin.amount)
                        && pays(output, alice.puzzle_hash, output.coin.amount)
                })
            };
            let strike = strike_type.amount();

            // It's only certain if the wallet uses it again, and then nothing is lost.
            assert_eq!(is_paid(strike..=strike), is_cancelled);
            if is_cancelled {
                assert!(requested.unaccounted.is_empty());
                assert_eq!(transaction.actual_fee, Some(10));
            }

            // The fee can come from the underlying asset, and so can what the option itself holds.
            let underlying = underlying_type.amount();
            assert!(is_paid(underlying - 10..=underlying + 1));
        }

        let coin_spends = alice
            .wallet
            .transfer_options(option_ids.clone(), bob.puzzle_hash, 0, None)
            .await?;

        // Until it's exercised, more than one transaction could count on the same payment for it.
        let coin = wallet_coin(&alice, 1);
        let (paid, assertion) = settle(
            coin.coin_id(),
            1000,
            option.info.launcher_id,
            &[(OTHER, 1000)],
        )?;
        let given = Conditions::new()
            .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
            .with(assertion);
        let mut with_payment = coin_spends.clone();
        with_payment.extend([spend(&alice, coin, given)?, paid]);
        let transaction = certain(&alice, with_payment).await?;
        assert_eq!(shared_amounts(&transaction), [1000]);

        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;

        for fee in [0, 10] {
            let coin_spends = bob.wallet.exercise_options(option_ids.clone(), fee).await?;
            let transaction = certain(&bob, coin_spends.clone()).await?;
            assert!(shared_amounts(&transaction).is_empty());
            assert_all_shown(&bob, coin_spends, fee, underlying_coin_id).await?;
        }

        let coin_spends = bob.wallet.exercise_options(option_ids, 0).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
    }

    Ok(())
}

/// Checks a transaction, except for one of the spends.
async fn assert_all_shown(
    alice: &TestWallet,
    coin_spends: Vec<CoinSpend>,
    fee: u64,
    except: Option<Bytes32>,
) -> anyhow::Result<()> {
    let mut expected = Transaction::from_coin_spends(coin_spends.clone())?;
    expected
        .inputs
        .retain(|input| Some(input.coin_spend.coin.coin_id()) != except);
    let requested = requested(alice, coin_spends).await?;
    let transaction = &requested.certain;
    assert_eq!(shown(transaction), shown(&expected));
    assert_eq!(transaction.actual_fee, Some(fee));
    assert!(requested.unaccounted.is_empty());
    assert!(requested.unidentified.is_empty());
    if except.is_none() {
        assert!(requested.unguaranteed.is_empty());
    }
    Ok(())
}

/// Whoever exercises an option has to pay the wallet that made it. The same payment can't be what the
/// wallet gets for something else.
#[test(tokio::test)]
async fn test_strike_payment_for_something_else() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(10000).await?;
    let mut bob = alice.next(10000).await?;
    let mint = WalletOptionMint {
        expiration_seconds: 1 << 40,
        underlying_type: OptionType::Xch { amount: 3000 },
        strike_type: OptionType::Xch { amount: 200 },
    };
    let (coin_spends, option) = alice.wallet.mint_option(mint, 0).await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;
    let option_ids = vec![option.info.launcher_id];
    let coin_spends = alice
        .wallet
        .transfer_options(option_ids.clone(), bob.puzzle_hash, 0, None)
        .await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;
    bob.wait_for_puzzles().await;

    let exercise = bob.wallet.exercise_options(option_ids, 0).await?;
    let is_strike =
        |output: &TransactionOutput| pays(output, alice.puzzle_hash, 200) && !output.is_shared;
    let paid = Transaction::from_coin_spends(exercise.clone())?
        .inputs
        .into_iter()
        .find(|input| input.outputs.iter().any(is_strike))
        .expect("nothing pays the strike price")
        .coin_spend;
    let announcement = run_conditions(&paid.puzzle_reveal, &paid.solution)?
        .into_iter()
        .find_map(|condition| match condition {
            Condition::CreatePuzzleAnnouncement(condition) => Some(condition.message),
            _ => None,
        })
        .expect("the payment isn't announced");

    // Bob asks for a coin in return for exactly that payment.
    let coin = alice.wallet.db.selectable_xch_coins().await?.remove(0);
    let sold = Conditions::new()
        .create_coin(bob.puzzle_hash, coin.amount, Memos::None)
        .assert_puzzle_announcement(announcement_id(paid.coin.puzzle_hash, announcement));
    let sold = spend(&alice, coin, sold)?;

    for other_spends in [vec![paid.clone()], exercise.clone()] {
        let mut request = vec![sold.clone()];
        request.extend(other_spends);

        // The spends say that Alice is paid, but that isn't for this.
        let all = Transaction::from_coin_spends(request.clone())?;
        let mut outputs = all.inputs.iter().flat_map(|input| &input.outputs);
        assert!(outputs.any(is_strike));

        let requested = requested(&alice, request).await?;
        assert_eq!(
            shown(&requested.certain),
            [(coin.coin_id(), vec![(bob.puzzle_hash, coin.amount)])]
        );
        let unguaranteed = [(paid.coin.coin_id(), vec![(alice.puzzle_hash, 200)])];
        assert_eq!(payments(&requested.unguaranteed), unguaranteed);
    }

    // Both can happen at once, and there's only one payment.
    let sign = async |wallet: &TestWallet, coin_spends| {
        let spend_bundle = SpendBundle::new(coin_spends, Signature::default());
        let (agg_sig, master_sk) = (&wallet.agg_sig, wallet.master_sk.clone());
        let wallet = &wallet.wallet;
        wallet
            .sign_transaction(spend_bundle, agg_sig, master_sk, true)
            .await
    };
    let both =
        SpendBundle::aggregate(&[sign(&alice, vec![sold]).await?, sign(&bob, exercise).await?]);
    alice.sim.lock().await.new_transaction(both)?;

    Ok(())
}

/// A payment that the wallet passes on could be the one that it got for something else, even if it
/// hasn't happened yet.
#[test(tokio::test)]
async fn test_payment_that_is_passed_on() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let sold = wallet_coin(&alice, 1);
    let nonce = Offer::nonce(vec![sold.coin_id()]);
    let (settled, paid) = settle(OTHER, 6000, nonce, &[(alice.puzzle_hash, 6000)])?;
    let received = Coin::new(settled.coin.coin_id(), alice.puzzle_hash, 6000);

    for (coin, is_shown) in [(sold, true), (received, false)] {
        let sent = Conditions::new()
            .create_coin(OTHER, coin.amount, Memos::None)
            .with(paid);
        let coin_spends = vec![spend(&alice, coin, sent)?, settled.clone()];
        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(
            shown(&transaction)
                .contains(&(settled.coin.coin_id(), vec![(alice.puzzle_hash, 6000)])),
            is_shown
        );
    }

    Ok(())
}

/// Others can add anything to a transaction, but the wallet can still tell what it does itself.
#[test(tokio::test)]
async fn test_unreadable_spend() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let sent = Conditions::new().create_coin(OTHER, 1000, Memos::None);
    let sent = spend(&alice, coin, sent)?;
    let unreadable = Conditions::new().reserve_fee(u64::MAX).reserve_fee(1);
    let unreadable = quoted_spend(OTHER, 1, unreadable)?;

    // An offer can ask for a token without having any of it, which can't be run.
    let mut ctx = SpendContext::new();
    let info = CatInfo::new(OTHER, None, settlement_puzzle_hash());
    let payment = NotarizedPayment::new(OTHER, vec![Payment::new(OTHER, 5, Memos::None)]);
    let requested = SettlementLayer
        .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
    let puzzle = info.construct_puzzle(&mut ctx, requested.puzzle)?;
    let placeholder = Coin::new(Bytes32::default(), info.puzzle_hash().into(), 0);
    ctx.spend(placeholder, Spend::new(puzzle, requested.solution))?;
    let requested = ctx.take().remove(0);

    for other in [unreadable, requested] {
        assert!(Transaction::from_coin_spends(vec![other.clone()]).is_err());
        let transaction = certain(&alice, vec![sent.clone(), other]).await?;
        assert_eq!(shown(&transaction), [(coin.coin_id(), vec![(OTHER, 1000)])]);
    }

    Ok(())
}

/// A coin that the wallet creates can be spent by anyone if its puzzle doesn't need a signature. It
/// has to be certain that the spend happens, and not just what it would do.
#[test(tokio::test)]
async fn test_child_spend() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let message = Bytes::from(vec![5]);
    let paid = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
    let signed = paid
        .clone()
        .agg_sig_me(SecretKey::from_seed(&[5; 32]).public_key(), message.clone());

    let is_shown = async |child: Conditions, insist: fn(Coin, Bytes) -> Conditions| {
        let child = quoted_spend(coin.coin_id(), 1000, child)?;
        let sent = insist(child.coin, message.clone()).create_coin(
            child.coin.puzzle_hash,
            1000,
            Memos::None,
        );
        let coin_spends = vec![spend(&alice, coin, sent)?, child];
        let transaction = certain(&alice, coin_spends).await?;
        anyhow::Ok(transaction.inputs.len() == 2)
    };
    let nothing = |_, _| Conditions::new();
    let coin_announcement = |coin: Coin, message| {
        Conditions::new().assert_coin_announcement(announcement_id(coin.coin_id(), message))
    };
    let puzzle_announcement = |coin: Coin, message| {
        Conditions::new().assert_puzzle_announcement(announcement_id(coin.puzzle_hash, message))
    };

    // It can always happen later if it's left out.
    assert!(is_shown(paid.clone(), nothing).await?);

    // It needs something else, which could be missing.
    let more = Conditions::new().create_coin(alice.puzzle_hash, 1500, Memos::None);
    assert!(!is_shown(more, nothing).await?);
    let twice = Conditions::new()
        .create_coin(alice.puzzle_hash, 500, Memos::None)
        .create_coin(alice.puzzle_hash, 500, Memos::None);
    assert!(!is_shown(twice, nothing).await?);
    assert!(!is_shown(signed.clone(), nothing).await?);
    let concurrent = paid.clone().assert_concurrent_spend(OTHER);
    assert!(!is_shown(concurrent, nothing).await?);
    let announced = paid.assert_coin_announcement(announcement_id(OTHER, message.clone()));
    assert!(!is_shown(announced, nothing).await?);

    // The wallet can insist on it, but others can make the same puzzle announcement.
    let announces = signed
        .create_coin_announcement(message.clone())
        .create_puzzle_announcement(message.clone());
    assert!(is_shown(announces.clone(), coin_announcement).await?);
    assert!(
        is_shown(announces.clone(), |coin, _| {
            Conditions::new().assert_concurrent_spend(coin.coin_id())
        })
        .await?
    );
    assert!(!is_shown(announces, puzzle_announcement).await?);

    Ok(())
}

/// Some spends seem fine but can never be valid, so what the coin holds would be lost.
#[test(tokio::test)]
async fn test_impossible_child() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();

    for (message_length, is_possible) in [(1024, true), (1025, false)] {
        let message = Bytes::from(vec![1; message_length]);
        let conditions = clvm_list!(
            clvm_list!(51, alice.puzzle_hash, 1000),
            clvm_list!(60, message)
        );
        let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let child = Coin::new(coin.coin_id(), puzzle_hash, 1000);
        ctx.spend(child, Spend::new(puzzle, NodePtr::NIL))?;
        let mut coin_spends = ctx.take();
        let sent = Conditions::new().create_coin(puzzle_hash, 1000, Memos::None);
        coin_spends.push(spend(&alice, coin, sent)?);

        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(transaction.inputs.len() == 2, is_possible);
    }

    Ok(())
}

/// Without its arguments, the solution of this puzzle decides what it does.
#[test(tokio::test)]
async fn test_intermediate_launcher() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();

    let args = NftIntermediateLauncherArgs::new(1, 1);
    let puzzle = ctx.curry(args)?;
    let program = ctx.alloc(&Program::from(NFT_INTERMEDIATE_LAUNCHER.to_vec()))?;
    let without_args = ctx.alloc(&CurriedProgram { program, args: 1 })?;

    for (puzzle, solution, is_shown) in [
        (puzzle, NodePtr::NIL, true),
        (
            without_args,
            ctx.alloc(&clvm_list!(
                args.launcher_puzzle_hash,
                args.mint_number,
                args.mint_total
            ))?,
            false,
        ),
    ] {
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let child = Coin::new(coin.coin_id(), puzzle_hash, 1);
        ctx.spend(child, Spend::new(puzzle, solution))?;
        let mut coin_spends = ctx.take();
        let sent = Conditions::new().create_coin(puzzle_hash, 1, Memos::None);
        coin_spends.push(spend(&alice, coin, sent)?);

        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(transaction.inputs.len() == 2, is_shown);
    }

    Ok(())
}

/// A launcher can launch anything unless its announcement is insisted on.
#[test(tokio::test)]
async fn test_launcher() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);

    for is_insisted_on in [true, false] {
        let mut ctx = SpendContext::new();
        let launcher = Launcher::new(coin.coin_id(), 1);
        let launcher_id = launcher.coin().coin_id();
        let (mut conditions, _) = launcher.spend(&mut ctx, alice.puzzle_hash, ())?;
        if !is_insisted_on {
            conditions = Conditions::new()
                .create_coin(SINGLETON_LAUNCHER_HASH.into(), 1, Memos::None)
                .assert_concurrent_spend(launcher_id);
        }
        let mut coin_spends = ctx.take();
        coin_spends.push(spend(&alice, coin, conditions)?);

        let transaction = certain(&alice, coin_spends).await?;
        let is_shown = shown(&transaction)
            .iter()
            .any(|(coin_id, _)| *coin_id == launcher_id);
        assert_eq!(is_shown, is_insisted_on);
    }

    Ok(())
}

/// What the token coins of others create isn't certain.
#[test(tokio::test)]
async fn test_token_from_other_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut ctx = SpendContext::new();
    let cat = wallet_cat(&alice, 1000, None);

    let hint = ctx.hint(alice.puzzle_hash)?;
    let child =
        ctx.delegated_spend(Conditions::new().create_coin(alice.puzzle_hash, 1000, hint))?;
    let child_puzzle_hash = ctx.tree_hash(child.puzzle).into();
    let sent = StandardLayer::new(public_key(&alice)).spend_with_conditions(
        &mut ctx,
        Conditions::new().create_coin(child_puzzle_hash, 1, Memos::None),
    )?;
    Cat::spend_all(
        &mut ctx,
        &[
            CatSpend::new(cat, sent),
            CatSpend::new(cat.child(child_puzzle_hash, 1), child),
        ],
    )?;

    let transaction = certain(&alice, ctx.take()).await?;
    assert_eq!(transaction.inputs.len(), 1);
    assert_eq!(transaction.inputs[0].outputs[0].coin.amount, 1);
    assert_eq!(transaction.actual_fee, Some(0));

    Ok(())
}

/// Coins that are left over can't be made up for by creating too much of a token.
#[test(tokio::test)]
async fn test_fee_without_tokens() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut ctx = SpendContext::new();
    let cat = wallet_cat(&alice, 1, None);
    let sent = StandardLayer::new(public_key(&alice)).spend_with_conditions(
        &mut ctx,
        Conditions::new().create_coin(alice.puzzle_hash, 1001, Memos::None),
    )?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, sent)])?;
    let mut coin_spends = ctx.take();
    coin_spends.push(spend(&alice, wallet_coin(&alice, 1), Conditions::new())?);

    let transaction = certain(&alice, coin_spends).await?;
    assert_eq!(transaction.actual_fee, Some(1000));

    Ok(())
}

/// Offers have placeholders for what's asked for, which aren't checked by anything else.
#[test(tokio::test)]
async fn test_offer_placeholder() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let payments = [(alice.puzzle_hash, 6000)];
    let (requested, assertion) = settle(Bytes32::default(), 0, coin.coin_id(), &payments)?;
    let offered = spend(
        &alice,
        coin,
        Conditions::new()
            .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
            .with(assertion),
    )?;

    let transaction = certain(&alice, vec![requested.clone(), offered.clone()]).await?;
    assert_eq!(shown(&transaction)[0].1, payments);
    assert_eq!(transaction.inputs.len(), 2);

    // It has to be of the token that the announcement is for.
    let mut token = requested;
    token.coin.puzzle_hash = CatInfo::new(OTHER, None, settlement_puzzle_hash())
        .puzzle_hash()
        .into();
    let payment = NotarizedPayment::new(
        coin.coin_id(),
        vec![Payment::new(alice.puzzle_hash, 6000, Memos::None)],
    );
    let assertion = payment_assertion(
        token.coin.puzzle_hash,
        tree_hash_notarized_payment(&Allocator::new(), &payment),
    );
    let offered = spend(&alice, coin, Conditions::new().with(assertion))?;
    let transaction = certain(&alice, vec![token, offered]).await?;
    assert_eq!(transaction.inputs.len(), 1);

    Ok(())
}

/// The coins for the fee might only be chosen after the payments are.
#[test(tokio::test)]
async fn test_payment_for_tokens_with_fee() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut ctx = SpendContext::new();
    let cats = [wallet_cat(&alice, 300, None), wallet_cat(&alice, 500, None)];
    let nonce = Offer::nonce(cats.iter().map(|cat| cat.coin.coin_id()).collect());

    for (nonce, is_shown) in [(nonce, true), (OTHER, false)] {
        let (paid, assertion) = settle(OTHER, 7000, nonce, &[(alice.puzzle_hash, 7000)])?;
        let given = Conditions::new()
            .create_coin(settlement_puzzle_hash(), 800, Memos::None)
            .with(assertion);
        let custody = StandardLayer::new(public_key(&alice));
        let spends = [
            CatSpend::new(cats[0], custody.spend_with_conditions(&mut ctx, given)?),
            CatSpend::new(
                cats[1],
                custody.spend_with_conditions(&mut ctx, Conditions::new())?,
            ),
        ];
        Cat::spend_all(&mut ctx, &spends)?;
        let fee = Conditions::new().reserve_fee(1000);
        let mut coin_spends = ctx.take();
        coin_spends.extend([spend(&alice, wallet_coin(&alice, 1), fee)?, paid]);

        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(transaction.inputs.len(), if is_shown { 4 } else { 3 });
    }

    Ok(())
}

/// Anyone can take the rest of a settlement coin.
#[test(tokio::test)]
async fn test_settlement_coin_with_some_left() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let (paid, assertion) = settle(coin.coin_id(), 1000, coin.coin_id(), &[(OTHER, 900)])?;
    let given = spend(
        &alice,
        coin,
        Conditions::new()
            .create_coin(settlement_puzzle_hash(), 1000, Memos::None)
            .with(assertion),
    )?;

    let transaction = certain(&alice, vec![given, paid]).await?;
    assert_eq!(
        shown(&transaction),
        [(coin.coin_id(), vec![(settlement_puzzle_hash(), 1000)])]
    );

    for hidden_puzzle_hash in [None, Some(OTHER)] {
        let mut ctx = SpendContext::new();
        let cat = wallet_cat(&alice, 1000, hidden_puzzle_hash);
        let settlement = cat.child(settlement_puzzle_hash(), 1000);
        let payment = Payment::new(OTHER, 900, Memos::None);
        let payment = NotarizedPayment::new(coin.coin_id(), vec![payment]);
        let assertion = payment_assertion(
            settlement.coin.puzzle_hash,
            tree_hash_notarized_payment(&ctx, &payment),
        );
        let paid = SettlementLayer
            .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![payment]))?;
        let given = Conditions::new().create_coin(settlement_puzzle_hash(), 1000, Memos::None);
        let given =
            StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, given)?;
        Cat::spend_all(
            &mut ctx,
            &[CatSpend::new(cat, given), CatSpend::new(settlement, paid)],
        )?;
        let mut coin_spends = ctx.take();
        coin_spends.push(spend(&alice, coin, Conditions::new().with(assertion))?);

        let transaction = certain(&alice, coin_spends).await?;
        assert_eq!(
            shown(&transaction),
            [
                (
                    cat.coin.coin_id(),
                    vec![(settlement.coin.puzzle_hash, 1000)]
                ),
                (coin.coin_id(), vec![])
            ]
        );
    }

    Ok(())
}

/// What the wallet pays to somebody else isn't part of the fee, whatever its nonce is. If the same
/// payment could count for another transaction, it isn't certain who gets it.
#[test(tokio::test)]
async fn test_payment_to_others() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);

    for (nonce, is_shared) in [(coin.coin_id(), false), (OTHER, true)] {
        // The settlement coin doesn't have any value by itself.
        let payments = [(OTHER, 700)];
        let (paid, assertion) = settle(coin.coin_id(), 0, nonce, &payments)?;
        let given = spend(
            &alice,
            coin,
            Conditions::new()
                .create_coin(settlement_puzzle_hash(), 0, Memos::None)
                .create_coin(alice.puzzle_hash, 290, Memos::None)
                .with(assertion),
        )?;

        let transaction = certain(&alice, vec![given, paid]).await?;
        assert_eq!(shown(&transaction)[1].1, payments);
        assert_eq!(transaction.inputs[1].outputs[0].is_shared, is_shared);
        assert_eq!(transaction.actual_fee, Some(10));
    }

    Ok(())
}

/// One coin can have all of the outputs, whether or not the coins need each other.
#[test(tokio::test)]
async fn test_many_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let first = wallet_coin(&alice, 1);
    let second = wallet_coin(&alice, 2);
    let outputs = vec![(OTHER, 1500), (alice.puzzle_hash, 490)];
    let conditions = Conditions::new()
        .create_coin(OTHER, 1500, Memos::None)
        .create_coin(alice.puzzle_hash, 490, Memos::None);

    let coin_spends = vec![
        spend(&alice, first, conditions)?,
        spend(&alice, second, Conditions::new())?,
    ];
    let transaction = certain(&alice, coin_spends).await?;
    assert_eq!(
        shown(&transaction),
        [(first.coin_id(), outputs), (second.coin_id(), vec![])]
    );
    assert_eq!(transaction.actual_fee, Some(10));

    Ok(())
}

/// What a custom puzzle insists on might not be signed.
#[test(tokio::test)]
async fn test_payment_for_custom_puzzle() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let (paid, assertion) = settle(OTHER, 7000, coin.coin_id(), &[(alice.puzzle_hash, 6000)])?;
    let custom = quoted_spend(
        OTHER,
        1000,
        Conditions::new()
            .with(AggSigMe::new(public_key(&alice), vec![7; 32].into()))
            .with(assertion),
    )?;
    let given = spend(&alice, coin, Conditions::new())?;

    let transaction = certain(&alice, vec![given, custom, paid]).await?;
    assert_eq!(transaction.inputs.len(), 2);

    Ok(())
}

/// The issuer of a revocable token can spend it in another way.
#[test(tokio::test)]
async fn test_revocable_child() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let message = Bytes::from(vec![5]);

    for hidden_puzzle_hash in [None, Some(OTHER)] {
        let mut ctx = SpendContext::new();
        let cat = wallet_cat(&alice, 1000, hidden_puzzle_hash);
        let returned = Conditions::new()
            .create_coin(alice.puzzle_hash, 1000, Memos::None)
            .create_coin_announcement(message.clone());
        let returned = ctx.delegated_spend(returned)?;
        let child = cat.child(ctx.tree_hash(returned.puzzle).into(), 1000);
        let sent = Conditions::new()
            .create_coin(child.info.p2_puzzle_hash, 1000, Memos::None)
            .assert_coin_announcement(announcement_id(child.coin.coin_id(), message.clone()));
        let sent = StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, sent)?;
        Cat::spend_all(
            &mut ctx,
            &[CatSpend::new(cat, sent), CatSpend::new(child, returned)],
        )?;

        let transaction = certain(&alice, ctx.take()).await?;
        let is_shown = transaction.inputs.len() == 2;
        assert_eq!(is_shown, hidden_puzzle_hash.is_none());
    }

    Ok(())
}

/// The same goes for what comes from it, even if that isn't revocable itself.
#[test(tokio::test)]
async fn test_coins_from_a_revoked_child() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();
    let hidden_puzzle = ctx.alloc(&1)?;
    let cat = wallet_cat(&alice, 1000, Some(ctx.tree_hash(hidden_puzzle).into()));

    let paid = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
    let paid = ctx.delegated_spend(paid)?;
    let paid_hash = ctx.tree_hash(paid.puzzle).into();

    // Revoking the token's child makes an ordinary coin of the same token.
    let child = cat.child(OTHER, 1000);
    let info = CatInfo::new(cat.info.asset_id, None, paid_hash);
    let last_coin = Coin::new(child.coin.coin_id(), info.puzzle_hash().into(), 1000);
    let proof = LineageProof {
        parent_parent_coin_info: cat.coin.coin_id(),
        parent_inner_puzzle_hash: child.info.inner_puzzle_hash().into(),
        parent_amount: 1000,
    };
    let last = Cat::new(last_coin, Some(proof), info);

    let sent = Conditions::new().create_coin(OTHER, 1000, Memos::None);
    let sent = StandardLayer::new(public_key(&alice)).spend_with_conditions(&mut ctx, sent)?;
    let revoked = Conditions::new().create_coin(paid_hash, 1000, Memos::None);
    let revoked = Spend::new(hidden_puzzle, ctx.alloc(&revoked)?);
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, sent)])?;
    Cat::spend_all(&mut ctx, &[CatSpend::revoke(child, revoked)])?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(last, paid)])?;

    let given = Conditions::new()
        .create_coin(OTHER, 1000, Memos::None)
        .assert_concurrent_spend(last_coin.coin_id());
    let mut coin_spends = ctx.take();
    coin_spends.push(spend(&alice, coin, given)?);

    // The spends do pay the wallet.
    let all = Transaction::from_coin_spends(coin_spends.clone())?;
    let mut outputs = all.inputs.iter().flat_map(|input| &input.outputs);
    assert!(outputs.any(|output| pays(output, alice.puzzle_hash, 1000)));

    let transaction = certain(&alice, coin_spends).await?;
    let spent: HashSet<_> = shown(&transaction)
        .into_iter()
        .map(|(coin_id, _)| coin_id)
        .collect();
    assert_eq!(spent, HashSet::from([cat.coin.coin_id(), coin.coin_id()]));

    Ok(())
}

/// Tokens, NFTs, and options can't be a part of the fee, so it has to be said if it isn't certain where
/// all of them go. That only concerns what the wallet signs away, since the rest isn't its own.
#[test(tokio::test)]
async fn test_unaccounted_assets() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let layer = StandardLayer::new(public_key(&alice));
    let mut ctx = SpendContext::new();
    let send =
        |puzzle_hash, amount| Conditions::new().create_coin(puzzle_hash, amount, Memos::None);

    // It spends two coins of the token.
    let cats = [
        wallet_cat(&alice, 1000, None),
        wallet_cat(&alice, 500, None),
    ];
    for (sent, left) in [(1500, 0), (1200, 300), (0, 1500)] {
        let first = layer.spend_with_conditions(&mut ctx, Conditions::new())?;
        let conditions = if sent > 0 {
            send(OTHER, sent)
        } else {
            Conditions::new()
        };
        let second = layer.spend_with_conditions(&mut ctx, conditions)?;
        Cat::spend_all(
            &mut ctx,
            &[
                CatSpend::new(cats[0], first),
                CatSpend::new(cats[1], second),
            ],
        )?;

        let requested = requested(&alice, ctx.take()).await?;
        let expected = (left > 0).then_some(Unaccounted::Asset {
            coin_id: cats[0].coin.coin_id(),
            amount: left,
        });
        assert_eq!(requested.unaccounted, Vec::from_iter(expected));
    }

    // Somebody else gives the wallet a token, and keeps some of it.
    let quoted = ctx.delegated_spend(send(alice.puzzle_hash, 300))?;
    let gift = cats[0].child(ctx.tree_hash(quoted.puzzle).into(), 1000);
    Cat::spend_all(&mut ctx, &[CatSpend::new(gift, quoted)])?;
    let gift = ctx.take();
    let coin = wallet_coin(&alice, 1);
    for signed in [None, Some(spend(&alice, coin, send(OTHER, 1000))?)] {
        let coin_spends = gift.iter().cloned().chain(signed).collect();
        let requested = requested(&alice, coin_spends).await?;
        assert_eq!(requested.unguaranteed.len(), 1);
        assert!(requested.unaccounted.is_empty());
    }

    // It makes no difference how much XCH an NFT or option has.
    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let nft = NftInfo::new(OTHER, metadata, OTHER, None, OTHER, 0, alice.puzzle_hash);
    let option = OptionInfo::new(OTHER, OTHER, OTHER, alice.puzzle_hash);
    let proof = Proof::Lineage(LineageProof {
        parent_parent_coin_info: OTHER,
        parent_inner_puzzle_hash: OTHER,
        parent_amount: 1,
    });
    let coins = [nft.puzzle_hash(), option.puzzle_hash()]
        .map(|puzzle_hash| Coin::new(OTHER, puzzle_hash.into(), 3));
    for sent in [
        send(OTHER, 1),
        send(OTHER, 1).create_coin(OTHER, 2, Memos::None),
    ] {
        let inner = layer.spend_with_conditions(&mut ctx, sent.clone())?;
        let _ = Nft::new(coins[0], proof, nft).spend(&mut ctx, inner)?;
        let inner = layer.spend_with_conditions(&mut ctx, sent)?;
        let _ = OptionContract::new(coins[1], proof, option).spend(&mut ctx, inner)?;
        let requested = requested(&alice, ctx.take()).await?;
        assert_eq!(requested.certain.inputs.len(), 2);
        assert!(requested.unaccounted.is_empty());
    }

    // An option is used up by exercising it, but it isn't certain here who gets what it holds.
    OptionContract::new(coins[1], proof, option).exercise(&mut ctx, &layer, Conditions::new())?;
    let requested = requested(&alice, ctx.take()).await?;
    assert_eq!(
        requested.unaccounted,
        [Unaccounted::Asset {
            coin_id: coins[1].coin_id(),
            amount: 1,
        }]
    );

    Ok(())
}

/// Most kinds of signatures don't say which coin they're for, so it doesn't matter what's known about
/// the one that's shown.
#[test(tokio::test)]
async fn test_signatures_without_a_coin_id() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let key = public_key(&alice);
    let message = Bytes::from(vec![7; 32]);
    let kinds = [
        Conditions::new().agg_sig_parent(key, message.clone()),
        Conditions::new().agg_sig_puzzle(key, message.clone()),
        Conditions::new().agg_sig_amount(key, message.clone()),
        Conditions::new().agg_sig_puzzle_amount(key, message.clone()),
        Conditions::new().agg_sig_parent_amount(key, message.clone()),
        Conditions::new().agg_sig_parent_puzzle(key, message.clone()),
    ];
    let mut ctx = SpendContext::new();

    for conditions in kinds {
        let custom = ctx.delegated_spend(conditions.clone())?;
        let cat = wallet_cat(&alice, 0, None).child(ctx.tree_hash(custom.puzzle).into(), 0);
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, custom)])?;
        let requested_cat = requested(&alice, ctx.take()).await?;
        assert_eq!(requested_cat.unidentified, [cat.coin]);

        let coin = wallet_coin(&alice, 1);
        let own = spend(&alice, coin, conditions.clone())?;
        assert_eq!(requested(&alice, vec![own]).await?.unidentified, [coin]);

        // That includes a coin that comes from one of the wallet's own.
        let made = quoted_spend(coin.coin_id(), 1, conditions)?;
        let created = Conditions::new().create_coin(made.coin.puzzle_hash, 1, Memos::None);
        let own = spend(&alice, coin, created)?;
        let made_coin = made.coin;
        assert_eq!(
            requested(&alice, vec![own, made]).await?.unidentified,
            [made_coin]
        );
    }

    // This kind says which one it's for.
    let only = Conditions::new().agg_sig_me(key, message);
    let coin = wallet_coin(&alice, 1);
    let made = quoted_spend(coin.coin_id(), 1, only)?;
    let created = Conditions::new().create_coin(made.coin.puzzle_hash, 1, Memos::None);
    let own = spend(&alice, coin, created)?;
    let requested = requested(&alice, vec![own, made]).await?;
    assert!(requested.unidentified.is_empty());

    Ok(())
}

/// Only the XCH in a coin is known if its puzzle isn't, so the wallet says which of the coins that it
/// signs for are like that. It doesn't lose what others spend.
#[test(tokio::test)]
async fn test_unidentified_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let layer = StandardLayer::new(public_key(&alice));
    let mut ctx = SpendContext::new();
    let sent = |amount| Conditions::new().create_coin(OTHER, amount, Memos::None);
    let signed = AggSigMe::new(public_key(&alice), vec![7; 32].into());

    // Everything that the wallet can identify.
    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let nft = NftInfo::new(OTHER, metadata, OTHER, None, OTHER, 0, alice.puzzle_hash);
    let did = DidInfo::new(OTHER, None, 1, HashedPtr::NIL, alice.puzzle_hash);
    let option = OptionInfo::new(OTHER, OTHER, OTHER, alice.puzzle_hash);
    let proof = Proof::Lineage(LineageProof {
        parent_parent_coin_info: OTHER,
        parent_inner_puzzle_hash: OTHER,
        parent_amount: 1,
    });
    let singleton = |puzzle_hash: TreeHash| Coin::new(OTHER, puzzle_hash.into(), 1);
    let inner = layer.spend_with_conditions(&mut ctx, sent(1))?;
    let _ = Nft::new(singleton(nft.puzzle_hash()), proof, nft).spend(&mut ctx, inner)?;
    let _ = Did::new(singleton(did.puzzle_hash()), proof, did).spend(&mut ctx, inner)?;
    let _ = OptionContract::new(singleton(option.puzzle_hash()), proof, option)
        .spend(&mut ctx, inner)?;
    for hidden_puzzle_hash in [None, Some(OTHER)] {
        let inner = layer.spend_with_conditions(&mut ctx, sent(1000))?;
        let cat = wallet_cat(&alice, 1000, hidden_puzzle_hash);
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, inner)])?;
    }
    let mut identified = ctx.take();
    identified.push(spend(&alice, wallet_coin(&alice, 1), sent(1000))?);
    let requested_identified = requested(&alice, identified.clone()).await?;
    assert_eq!(requested_identified.certain.inputs.len(), 6);
    assert!(requested_identified.unidentified.is_empty());

    // A token is known by its asset ID, no matter who can spend it.
    let custom = ctx.delegated_spend(sent(1000).with(signed.clone()))?;
    let cat = wallet_cat(&alice, 1000, None).child(ctx.tree_hash(custom.puzzle).into(), 1000);
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, custom)])?;
    let requested_cat = requested(&alice, ctx.take()).await?;
    assert_eq!(requested_cat.unaccounted.len(), 1);
    assert!(requested_cat.unidentified.is_empty());

    // The wallet's key can be in a singleton that isn't any of those, or in any other puzzle. That's
    // said no matter how little XCH is in it, and also if there's something else.
    let inner = ctx.curry(StandardArgs::new(public_key(&alice)))?;
    let unknown = SingletonLayer::new(OTHER, inner);
    let puzzle = unknown.construct_puzzle(&mut ctx)?;
    let inner_solution = layer.spend_with_conditions(&mut ctx, sent(1))?.solution;
    let solution = unknown.construct_solution(
        &mut ctx,
        SingletonSolution {
            lineage_proof: proof,
            amount: 1,
            inner_solution,
        },
    )?;
    let coin = Coin::new(OTHER, ctx.tree_hash(puzzle).into(), 1);
    ctx.spend(coin, Spend::new(puzzle, solution))?;
    let mut unknown = ctx.take();
    for amount in [0, 1, 1000] {
        unknown.push(quoted_spend(
            OTHER,
            amount,
            Conditions::new().with(signed.clone()),
        )?);
    }
    for coin_spend in &unknown {
        let requested = requested(&alice, vec![coin_spend.clone()]).await?;
        assert_eq!(requested.unidentified, [coin_spend.coin]);
        let xch = coin_spend.coin.amount;
        let unaccounted = (xch > 0).then_some(Unaccounted::Xch(xch));
        assert_eq!(requested.unaccounted, Vec::from_iter(unaccounted));
    }
    let coins: Vec<Coin> = unknown.iter().map(|spend| spend.coin).collect();
    let mixed = requested(&alice, [identified.clone(), unknown].concat()).await?;
    assert_eq!(mixed.unidentified, coins);

    // A clawback that isn't saved yet is only known if whoever creates it says so.
    let clawback = ClawbackV2::new(alice.puzzle_hash, OTHER, 1 << 40, 1000, false);
    let clawback_hash = clawback.tree_hash().into();
    for is_known in [false, true] {
        let memos = if is_known {
            ctx.memos(&(OTHER, (clawback.memo(), ())))?
        } else {
            Memos::None
        };
        let created = Conditions::new().create_coin(clawback_hash, 1000, memos);
        let created = ctx.delegated_spend(created)?;
        let parent = Coin::new(OTHER, ctx.tree_hash(created.puzzle).into(), 1000);
        ctx.spend(parent, created)?;
        let coin = Coin::new(parent.coin_id(), clawback_hash, 1000);
        let returned = layer.spend_with_conditions(&mut ctx, sent(1000))?;
        let returned = clawback.sender_spend(&mut ctx, returned)?;
        ctx.spend(coin, returned)?;
        let requested = requested(&alice, ctx.take()).await?;
        assert_eq!(requested.unidentified.is_empty(), is_known);
    }

    // The wallet doesn't sign for this one.
    let theirs = quoted_spend(OTHER, 1000, sent(1000))?;
    for coin_spends in [vec![], identified] {
        let coin_spends = [coin_spends, vec![theirs.clone()]].concat();
        assert!(
            requested(&alice, coin_spends)
                .await?
                .unidentified
                .is_empty()
        );
    }

    // The wallet gives up an option for something, but it can't tell what that is.
    let held = quoted_spend(OTHER, 1, sent(1))?;
    let info = OptionInfo::new(OTHER, held.coin.coin_id(), OTHER, alice.puzzle_hash);
    let option = OptionContract::new(singleton(info.puzzle_hash()), proof, info);
    option.exercise(&mut ctx, &layer, Conditions::new())?;
    let coin_spends = [ctx.take(), vec![held.clone()]].concat();
    assert_eq!(
        requested(&alice, coin_spends).await?.unidentified,
        [held.coin]
    );

    Ok(())
}

/// The wallet gives up an option for what's in it, so it has to be said if it isn't certain that it gets
/// all of that.
#[test(tokio::test)]
async fn test_unaccounted_options() -> anyhow::Result<()> {
    let in_each = 400;

    let alice = TestWallet::new(0).await?;
    let layer = StandardLayer::new(public_key(&alice));
    let settlement = settlement_puzzle_hash();
    let proof = Proof::Lineage(LineageProof {
        parent_parent_coin_info: OTHER,
        parent_inner_puzzle_hash: OTHER,
        parent_amount: 1,
    });
    let mut ctx = SpendContext::new();

    // The number of options, what the wallet insists on getting, and what somebody else gets. The
    // rest is the fee.
    for (count, received, taken) in [
        (1, in_each, 0),
        (1, in_each - 10, 0),
        (1, 1, in_each - 1),
        (1, 1, in_each - 11),
        // One payment can have what both of them hold.
        (2, 2 * in_each, 0),
        (2, 2 * in_each - 10, 0),
        (2, in_each, in_each),
        (2, 1, in_each),
    ] {
        for is_token in [false, true] {
            let mut options = Vec::new();
            let mut underlying_cats = Vec::new();
            let mut settled_cats = Vec::new();
            let mut settled_coins = Vec::new();

            for index in 0..count {
                let launcher_id = Bytes32::new([20 + index; 32]);
                let strike_type = OptionType::Xch { amount: 5 };
                let underlying =
                    OptionUnderlying::new(launcher_id, OTHER, 1 << 40, in_each, strike_type);
                let cat = cat_at(launcher_id, underlying.tree_hash().into(), in_each, None);
                let coin = if is_token {
                    cat.coin
                } else {
                    Coin::new(launcher_id, underlying.tree_hash().into(), in_each)
                };

                let info = OptionInfo::new(
                    launcher_id,
                    coin.coin_id(),
                    underlying.delegated_puzzle().tree_hash().into(),
                    alice.puzzle_hash,
                );
                let option_coin = Coin::new(launcher_id, info.puzzle_hash().into(), 1);
                options.push(OptionContract::new(option_coin, proof, info));

                let inner_puzzle_hash = info.inner_puzzle_hash().into();
                if is_token {
                    let spend = underlying.exercise_spend(&mut ctx, inner_puzzle_hash, 1)?;
                    underlying_cats.push(CatSpend::new(cat, spend));
                } else {
                    underlying.exercise_coin_spend(&mut ctx, coin, inner_puzzle_hash, 1)?;
                }

                let settled = cat.child(settlement, in_each);
                settled_coins.push(if is_token {
                    settled.coin
                } else {
                    Coin::new(coin.coin_id(), settlement, in_each)
                });
                settled_cats.push(settled);
            }

            let nonce = options[0].coin.coin_id();
            let [mine, theirs] =
                [(alice.puzzle_hash, received), (OTHER, taken)].map(|(puzzle_hash, amount)| {
                    let payment = Payment::new(puzzle_hash, amount, Memos::None);
                    NotarizedPayment::new(nonce, vec![payment])
                });
            let assertion = payment_assertion(
                settled_coins[0].puzzle_hash,
                tree_hash_notarized_payment(&ctx, &mine),
            );
            let mut payments = vec![mine];
            if taken > 0 {
                payments.push(theirs);
            }

            let mut settled_spends = Vec::new();
            for (index, option) in options.into_iter().enumerate() {
                let mut conditions = Conditions::new();
                if index == 0 {
                    conditions = conditions.with(assertion);
                }
                option.exercise(&mut ctx, &layer, conditions)?;

                let solution = SettlementPaymentsSolution::new(mem::take(&mut payments));
                let spend = SettlementLayer.construct_spend(&mut ctx, solution)?;
                if is_token {
                    settled_spends.push(CatSpend::new(settled_cats[index], spend));
                } else {
                    ctx.spend(settled_coins[index], spend)?;
                }
            }
            if is_token {
                Cat::spend_all(&mut ctx, &underlying_cats)?;
                Cat::spend_all(&mut ctx, &settled_spends)?;
            }

            let requested = requested(&alice, ctx.take()).await?;
            let held = u64::from(count) * in_each;
            let unaccounted: Vec<_> = requested
                .unaccounted
                .iter()
                .map(|unaccounted| match unaccounted {
                    Unaccounted::Xch(amount) => (false, *amount),
                    Unaccounted::Asset { amount, .. } => (true, *amount),
                })
                .collect();
            // Tokens can't be a part of the fee.
            let left = if is_token { held - received } else { taken };
            let expected = (left > 0).then_some((is_token, left));
            assert_eq!(unaccounted, Vec::from_iter(expected));

            assert!(requested.unidentified.is_empty());
            let exercised = &requested.exercised;
            assert_eq!(exercised.len(), usize::from(count));
            if !is_token {
                // The options have a mojo each, which nobody gets.
                let fee = held - received - taken + u64::from(count);
                assert_eq!(requested.certain.actual_fee, Some(fee));
            }
        }
    }

    Ok(())
}

/// Whoever holds an NFT or profile can pay XCH with it and keep it, which isn't the same as giving it
/// away. An option can't, since its puzzle is around everything that it creates.
#[test(tokio::test)]
async fn test_xch_from_singletons() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let coin = wallet_coin(&alice, 1);
    let mut ctx = SpendContext::new();
    let settlement = settlement_puzzle_hash();
    let metadata = ctx.alloc_hashed(&NftMetadata::default())?;
    let nft = NftInfo::new(OTHER, metadata, OTHER, None, OTHER, 0, settlement);
    let did = DidInfo::new(OTHER, None, 1, HashedPtr::NIL, settlement);
    let option = OptionInfo::new(OTHER, OTHER, OTHER, settlement);
    let proof = Proof::Lineage(LineageProof {
        parent_parent_coin_info: OTHER,
        parent_inner_puzzle_hash: OTHER,
        parent_amount: 1,
    });

    for puzzle_hash in [nft.puzzle_hash(), did.puzzle_hash(), option.puzzle_hash()] {
        let singleton = Coin::new(OTHER, puzzle_hash.into(), 1);
        let paid = NotarizedPayment::new(
            coin.coin_id(),
            vec![Payment::new(
                alice.puzzle_hash,
                2,
                ctx.hint(alice.puzzle_hash)?,
            )],
        );
        let kept = NotarizedPayment::new(OTHER, vec![Payment::new(OTHER, 1, ctx.hint(OTHER)?)]);
        let assertion = payment_assertion(
            singleton.puzzle_hash,
            tree_hash_notarized_payment(&ctx, &paid),
        );
        let settled = SettlementLayer
            .construct_spend(&mut ctx, SettlementPaymentsSolution::new(vec![paid, kept]))?;

        if puzzle_hash == nft.puzzle_hash() {
            let _ = Nft::new(singleton, proof, nft).spend(&mut ctx, settled)?;
        } else if puzzle_hash == did.puzzle_hash() {
            let _ = Did::new(singleton, proof, did).spend(&mut ctx, settled)?;
        } else {
            let _ = OptionContract::new(singleton, proof, option).spend(&mut ctx, settled)?;
        }

        let mut coin_spends = ctx.take();
        coin_spends.push(spend(&alice, coin, Conditions::new().with(assertion))?);

        let transaction = certain(&alice, coin_spends).await?;
        let paid = transaction
            .inputs
            .iter()
            .find(|input| input.coin_spend.coin == singleton);

        if puzzle_hash == option.puzzle_hash() {
            assert!(paid.is_none());
            continue;
        }

        let outputs = &paid.expect("the payment isn't shown").outputs;
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].coin.puzzle_hash, alice.puzzle_hash);
        assert_eq!(outputs[0].coin.amount, 2);
        assert!(matches!(outputs[0].kind, ChildKind::Unknown));
    }

    Ok(())
}
