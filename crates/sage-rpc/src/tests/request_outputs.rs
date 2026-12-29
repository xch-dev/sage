//! What the summary of a request says about where its coins go, and who can still take them.

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::{
        EveProof, LineageProof, Memos, Proof,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::{clvm_list, clvm_quote},
    driver::{
        CatSpend, ClawbackV2, HashedPtr, Launcher, OptionType, OptionUnderlying, SettlementLayer,
        SingletonInfo, encode_offer,
    },
    prelude::*,
    puzzles::{
        NFT_METADATA_UPDATER_DEFAULT_HASH, SETTLEMENT_PAYMENT_HASH, SINGLETON_LAUNCHER_HASH,
    },
    types::{payment_assertion, tree_hash_notarized_payment},
    utils::Address,
};
use sage::json_spend;
use sage_api::{
    Amount, AssetKind, GetCats, ImportOffer, IssueCat, Login, MakeOffer, OfferAmount,
    OutputPurpose, SignCoinSpends, TakeOffer, TransactionOutput, TransactionSummary,
    ViewCoinSpends, ViewOffer,
};
use sage_wallet::WalletError;

use super::{TestApp, token_spend};

const OTHER: Bytes32 = Bytes32::new([9; 32]);
const MERCHANT: Bytes32 = Bytes32::new([8; 32]);

struct Requester {
    app: TestApp,
    layer: StandardLayer,
    puzzle_hash: Bytes32,
    coin: Coin,
}

impl Requester {
    async fn new() -> Result<Self> {
        let mut app = TestApp::new().await?;
        let alice = app.setup_bls(1000).await?;
        app.login(Login { fingerprint: alice }).await?;
        app.wait_for_coins().await;

        let db = app.sage.read().await.wallet()?.db.clone();
        let coin = db.selectable_xch_coins().await?.remove(0);
        let key = db.public_key(coin.puzzle_hash).await?.expect("no key");

        Ok(Self {
            app,
            layer: StandardLayer::new(key),
            puzzle_hash: coin.puzzle_hash,
            coin,
        })
    }

    async fn view(&self, coin_spends: &[CoinSpend]) -> Result<TransactionSummary> {
        let coin_spends = coin_spends.iter().map(json_spend).collect();
        let response = self
            .app
            .view_coin_spends(ViewCoinSpends {
                coin_spends,
                for_signing: false,
            })
            .await?;
        Ok(response.summary)
    }

    /// Gives all of the wallet's XCH to whoever completes a trade, and pays it to somebody.
    fn pay_through_trade(&self, ctx: &mut SpendContext, receiver: Bytes32) -> Result<Coin> {
        let settlement = SETTLEMENT_PAYMENT_HASH.into();
        let given = Conditions::new().create_coin(settlement, 1000, Memos::None);
        self.layer.spend(ctx, self.coin, given)?;

        let payments = SettlementPaymentsSolution::new(vec![payment(receiver, 1000)]);
        let coin = Coin::new(self.coin.coin_id(), settlement, 1000);
        let spend = SettlementLayer.construct_coin_spend(ctx, coin, payments)?;
        ctx.insert(spend);
        Ok(coin)
    }
}

/// Spends an NFT of somebody else, which was just minted.
fn spend_other_nft(ctx: &mut SpendContext, conditions: Conditions) -> Result<()> {
    let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let launcher = Coin::new(OTHER, SINGLETON_LAUNCHER_HASH.into(), 1);
    let info = NftInfo::new(
        launcher.coin_id(),
        HashedPtr::NIL,
        NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
        None,
        OTHER,
        0,
        ctx.tree_hash(puzzle).into(),
    );
    let proof = Proof::Eve(EveProof {
        parent_parent_coin_info: OTHER,
        parent_amount: 1,
    });
    let coin = Coin::new(launcher.coin_id(), info.puzzle_hash().into(), 1);
    let _ = Nft::new(coin, proof, info).spend(ctx, Spend::new(puzzle, NodePtr::NIL))?;
    Ok(())
}

fn payment(receiver: Bytes32, amount: u64) -> NotarizedPayment {
    let payment = Payment::new(receiver, amount, Memos::None);
    NotarizedPayment::new(Bytes32::default(), vec![payment])
}

/// What a coin has to do for the payment to be made.
fn insist_on(ctx: &SpendContext, receiver: Bytes32, amount: u64) -> AssertPuzzleAnnouncement {
    let hash = tree_hash_notarized_payment(ctx, &payment(receiver, amount));
    payment_assertion(SETTLEMENT_PAYMENT_HASH.into(), hash)
}

fn address(puzzle_hash: Bytes32) -> Result<String> {
    Ok(Address::new(puzzle_hash, "txch".to_string()).encode()?)
}

/// Spends a coin that isn't the wallet's, and always does the same thing.
fn spend_other(
    ctx: &mut SpendContext,
    parent: Bytes32,
    amount: u64,
    conditions: Conditions,
) -> Result<Coin> {
    let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let coin = Coin::new(parent, ctx.tree_hash(puzzle).into(), amount);
    ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;
    Ok(coin)
}

fn outputs(summary: &TransactionSummary) -> Vec<&TransactionOutput> {
    summary
        .inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .collect()
}

/// What the payments that aren't guaranteed are of, how much, and whether the wallet receives them.
fn unguaranteed(summary: &TransactionSummary) -> Vec<(Option<AssetKind>, Option<u64>, bool)> {
    summary
        .unguaranteed_payments
        .iter()
        .flat_map(|input| {
            let kind = input.asset.as_ref().map(|asset| asset.kind);
            input
                .outputs
                .iter()
                .map(move |output| (kind, output.amount.to_u64(), output.receiving))
        })
        .collect()
}

/// The payment isn't shown, only that whoever completes the trade gets the wallet's XCH.
fn assert_only_traded(summary: &TransactionSummary) {
    let given: Vec<_> = outputs(summary)
        .into_iter()
        .filter(|output| output.amount.to_u64() == Some(1000))
        .collect();
    assert_eq!(given.len(), 1);
    assert_eq!(given[0].purpose, Some(OutputPurpose::Trade));
    assert!(!given[0].receiving);
}

/// Anyone can claim the coin, so it isn't sent to an address.
#[tokio::test]
async fn coins_for_a_trade_have_no_fixed_receiver() -> Result<()> {
    let requester = Requester::new().await?;
    let settlement = SETTLEMENT_PAYMENT_HASH.into();
    let mut ctx = SpendContext::new();

    let given = Conditions::new()
        .create_coin(settlement, 600, Memos::None)
        .create_coin(MERCHANT, 400, Memos::None);
    requester.layer.spend(&mut ctx, requester.coin, given)?;
    let token = token_spend(OTHER, None, settlement)?;

    let summary = requester.view(&ctx.take()).await?;
    let purposes: Vec<_> = outputs(&summary)
        .iter()
        .map(|output| (output.amount.to_u64(), output.purpose))
        .collect();
    assert_eq!(
        purposes,
        [(Some(600), Some(OutputPurpose::Trade)), (Some(400), None)]
    );

    // The same goes for a token.
    let summary = requester.view(&[token]).await?;
    assert_eq!(outputs(&summary)[0].purpose, Some(OutputPurpose::Trade));

    Ok(())
}

/// Only what the wallet's own coins insist on decides who's paid.
#[tokio::test]
async fn payments_that_can_change_are_not_shown() -> Result<()> {
    let requester = Requester::new().await?;
    let own = requester.puzzle_hash;
    let mut ctx = SpendContext::new();

    // Getting something doesn't mean that the rest is right.
    let worthless = token_spend(OTHER, None, own)?;
    requester.pay_through_trade(&mut ctx, MERCHANT)?;
    let mut request = ctx.take();
    request.push(worthless);
    assert_only_traded(&requester.view(&request).await?);

    let assertion = insist_on(&ctx, own, 1000);

    // A coin that doesn't exist, and doesn't need a signature.
    requester.pay_through_trade(&mut ctx, own)?;
    let puzzle = ctx.alloc(&clvm_quote!(Conditions::new().with(assertion)))?;
    let coin = Coin::new(Bytes32::default(), own, 0);
    ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;
    assert_only_traded(&requester.view(&ctx.take()).await?);

    // A coin of somebody else.
    requester.pay_through_trade(&mut ctx, own)?;
    let conditions = Conditions::new().with(assertion);
    spend_other(&mut ctx, OTHER, 1, conditions)?;
    assert_only_traded(&requester.view(&ctx.take()).await?);

    // A token's own rules, which can depend on more than what the wallet signs.
    let tail = ctx.alloc(&(3, (5, (clvm_quote!([assertion]), ((1, ()), ())))))?;
    let run = RunCatTail::new(None, tail, NodePtr::NIL);
    let info = CatInfo::new(ctx.tree_hash(tail).into(), None, own);
    let parent = Coin::new(OTHER, info.puzzle_hash().into(), 5);
    let cat = Cat::new(
        Coin::new(parent.coin_id(), info.puzzle_hash().into(), 5),
        Some(LineageProof {
            parent_parent_coin_info: OTHER,
            parent_inner_puzzle_hash: own,
            parent_amount: 5,
        }),
        info,
    );
    requester.pay_through_trade(&mut ctx, own)?;
    let kept = Conditions::new().create_coin(own, 5, Memos::None).with(run);
    let spend = requester.layer.spend_with_conditions(&mut ctx, kept)?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;
    assert_only_traded(&requester.view(&ctx.take()).await?);

    Ok(())
}

/// Only the wallet's own coins decide whether something comes back to it.
#[tokio::test]
async fn what_is_left_over_is_not_shown_as_returned() -> Result<()> {
    let requester = Requester::new().await?;
    let own = requester.puzzle_hash;
    let mut ctx = SpendContext::new();
    let returned = Conditions::new()
        .create_coin(OTHER, 1, Memos::None)
        .create_coin(own, 1000, Memos::None);
    let puzzle = ctx.alloc(&clvm_quote!(returned.clone()))?;
    let puzzle_hash = ctx.tree_hash(puzzle).into();

    let empty = Conditions::new();
    requester.layer.spend(&mut ctx, requester.coin, empty)?;
    spend_other_nft(&mut ctx, returned)?;
    let summary = requester.view(&ctx.take()).await?;
    // It's listed as a payment that isn't guaranteed, which doesn't make up for the fee.
    assert_eq!(summary.fee.to_u64(), Some(1000));
    assert_eq!(summary.declared_fee.to_u64(), Some(0));
    assert!(outputs(&summary).iter().all(|output| !output.receiving));
    assert_eq!(
        unguaranteed(&summary),
        [(Some(AssetKind::Nft), Some(1000), true)]
    );

    // The same goes for tokens.
    let cat = |p2_puzzle_hash, amount| {
        let info = CatInfo::new(OTHER, None, p2_puzzle_hash);
        let parent = Coin::new(OTHER, info.puzzle_hash().into(), amount);
        let lineage_proof = LineageProof {
            parent_parent_coin_info: OTHER,
            parent_inner_puzzle_hash: p2_puzzle_hash,
            parent_amount: amount,
        };
        let coin = Coin::new(parent.coin_id(), info.puzzle_hash().into(), amount);
        Cat::new(coin, Some(lineage_proof), info)
    };
    let spend = requester
        .layer
        .spend_with_conditions(&mut ctx, Conditions::new())?;
    let own_cat = CatSpend::new(cat(own, 1000), spend);
    let other_cat = CatSpend::new(cat(puzzle_hash, 1), Spend::new(puzzle, NodePtr::NIL));
    Cat::spend_all(&mut ctx, &[own_cat, other_cat])?;
    let summary = requester.view(&ctx.take()).await?;
    assert!(!summary.inputs.is_empty());
    assert!(outputs(&summary).iter().all(|output| !output.receiving));
    assert_eq!(
        unguaranteed(&summary),
        [(Some(AssetKind::Token), Some(1000), true)]
    );

    Ok(())
}

/// Payments to the wallet that its signature doesn't insist on are listed separately, no matter what
/// they're of. They don't change the rest of the summary, and the request can still be signed.
#[tokio::test]
async fn payments_that_are_not_guaranteed_are_listed() -> Result<()> {
    let requester = Requester::new().await?;
    let own = requester.puzzle_hash;
    let mut ctx = SpendContext::new();

    let given = Conditions::new()
        .create_coin(MERCHANT, 700, Memos::None)
        .reserve_fee(100);
    requester.layer.spend(&mut ctx, requester.coin, given)?;
    let own_spends = ctx.take();

    let hint = ctx.hint(own)?;
    let paid = Conditions::new().create_coin(own, 5000, Memos::None);
    spend_other(&mut ctx, OTHER, 5000, paid)?;
    spend_other_nft(&mut ctx, Conditions::new().create_coin(own, 1, hint))?;
    let mut other_spends = ctx.take();
    other_spends.push(token_spend(OTHER, None, own)?);

    let expected = requester.view(&own_spends).await?;
    assert!(expected.unguaranteed_payments.is_empty());
    assert_eq!(expected.fee.to_u64(), Some(300));
    assert_eq!(expected.declared_fee.to_u64(), Some(100));

    let request = [own_spends, other_spends.clone()].concat();
    let summary = requester.view(&request).await?;
    assert_eq!(summary.fee.to_u64(), Some(300));
    assert_eq!(summary.declared_fee.to_u64(), Some(100));
    assert_eq!(
        serde_json::to_value(&summary.inputs)?,
        serde_json::to_value(&expected.inputs)?
    );
    let payments = [
        (Some(AssetKind::Token), Some(5000), true),
        (Some(AssetKind::Nft), Some(1), true),
        (Some(AssetKind::Token), Some(1000), true),
    ];
    assert_eq!(unguaranteed(&summary), payments);
    let assets = &summary.unguaranteed_payments;
    let asset_id = |index: usize| assets[index].asset.as_ref()?.asset_id.clone();
    assert_eq!(asset_id(0), None);
    assert_eq!(asset_id(2), Some(hex::encode(OTHER)));

    let coin_spends = request.iter().map(json_spend).collect();
    requester
        .app
        .sign_coin_spends(SignCoinSpends {
            coin_spends,
            auto_submit: false,
            partial: true,
            aggregated_signature: None,
        })
        .await?;

    // It's the same if the wallet doesn't sign any of it.
    let summary = requester.view(&other_spends).await?;
    assert_eq!(unguaranteed(&summary), payments);
    assert!(outputs(&summary).iter().all(|output| !output.receiving));

    Ok(())
}

/// Whatever else others can still do with a payment is shown as well.
#[tokio::test]
async fn payments_that_are_not_guaranteed_keep_their_warnings() -> Result<()> {
    let requester = Requester::new().await?;
    let own = requester.puzzle_hash;
    let mut ctx = SpendContext::new();
    requester.layer.spend(
        &mut ctx,
        requester.coin,
        Conditions::new().reserve_fee(1000),
    )?;
    let own_spends = ctx.take();

    let view = async |mut others: Vec<CoinSpend>| {
        others.extend(own_spends.clone());
        let summary = requester.view(&others).await?;
        assert_eq!(summary.inputs.len(), 1);
        assert_eq!(summary.fee.to_u64(), Some(1000));
        let mut payments = summary.unguaranteed_payments;
        assert_eq!(payments.len(), 1);
        assert_eq!(payments[0].outputs.len(), 1);
        let input = payments.remove(0);
        anyhow::Ok((input.asset.expect("no asset"), input.outputs[0].clone()))
    };

    let (asset, output) = view(vec![token_spend(OTHER, Some(OTHER), own)?]).await?;
    assert!(asset.revocation_address.is_some());
    assert!(output.receiving);

    let clawback = ClawbackV2::new(OTHER, own, 1 << 40, 1, true);
    let memos = ctx.memos(&(own, (clawback.memo(), ())))?;
    let given = Conditions::new().create_coin(clawback.tree_hash().into(), 1, memos);
    spend_other_nft(&mut ctx, given)?;
    let (asset, output) = view(ctx.take()).await?;
    assert_eq!(asset.kind, AssetKind::Nft);
    let clawback = output.clawback.expect("no clawback");
    assert_eq!(clawback.receiver_address, address(own)?);
    assert_eq!(clawback.sender_address, address(OTHER)?);

    for list in [Some(OTHER), None] {
        let puzzle = ctx.alloc(&1)?;
        let anyone = ctx.tree_hash(puzzle).into();
        let launcher = Launcher::new(MERCHANT, 1);
        let (_, did) = launcher.create_eve_did(&mut ctx, anyone, list, 1, HashedPtr::NIL)?;
        ctx.take();
        let mut received = did.info;
        received.p2_puzzle_hash = own;
        let hint = ctx.hint(own)?;
        let given = Conditions::new().create_coin(
            received.inner_puzzle_hash().into(),
            did.coin.amount,
            hint,
        );
        let solution = ctx.alloc(&given)?;
        did.spend(&mut ctx, Spend::new(puzzle, solution))?;
        let (asset, output) = view(ctx.take()).await?;
        assert_eq!(asset.kind, AssetKind::Did);
        assert_eq!(output.address, address(own)?);
        assert_eq!(output.is_recoverable, list.is_some());
    }

    Ok(())
}

/// What a genuine swap pays is guaranteed, even if there's something else that isn't.
#[tokio::test]
async fn payments_of_a_swap_are_guaranteed() -> Result<()> {
    let mut app = TestApp::new().await?;
    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    app.issue_cat(IssueCat {
        name: "Test".to_string(),
        ticker: "TST".to_string(),
        amount: Amount::u64(300),
        fee: Amount::u64(0),
        revocable: false,
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;
    let asset_id = app.get_cats(GetCats {}).await?.cats[0].asset_id.clone();

    let amount = |asset_id: Option<String>, amount: u64| OfferAmount {
        asset_id,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };
    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![amount(None, 100)],
            offered_assets: vec![amount(asset_id, 300)],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            never_expires: None,
            reserve_coins: None,
        })
        .await?
        .offer;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;
    let own = {
        let wallet = app.sage.read().await.wallet()?;
        wallet.db.selectable_xch_coins().await?[0].puzzle_hash
    };
    let mut coin_spends = app
        .take_offer(TakeOffer {
            offer,
            amount: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: false,
        })
        .await?
        .spend_bundle
        .coin_spends;

    let received = |summary: &TransactionSummary| {
        outputs(summary)
            .into_iter()
            .filter(|output| output.receiving)
            .map(|output| output.amount.to_u64())
            .collect::<Vec<_>>()
    };
    let view = async |coin_spends| {
        let response = app
            .view_coin_spends(ViewCoinSpends {
                coin_spends,
                for_signing: false,
            })
            .await?;
        anyhow::Ok(response.summary)
    };

    let swap = view(coin_spends.clone()).await?;
    assert!(received(&swap).contains(&Some(300)));
    assert!(swap.unguaranteed_payments.is_empty());

    coin_spends.push(json_spend(&token_spend(OTHER, None, own)?));
    let mixed = view(coin_spends).await?;
    assert_eq!(received(&mixed), received(&swap));
    assert_eq!(mixed.fee.to_u64(), swap.fee.to_u64());
    assert_eq!(
        unguaranteed(&mixed),
        [(Some(AssetKind::Token), Some(1000), true)]
    );

    Ok(())
}

/// Until it's claimed, whoever sent the coin can still take it back.
#[tokio::test]
async fn coins_that_others_can_take_back_say_so() -> Result<()> {
    let requester = Requester::new().await?;
    let mut ctx = SpendContext::new();

    for receiver in [requester.puzzle_hash, MERCHANT] {
        for sender in [OTHER, requester.puzzle_hash] {
            let clawback = ClawbackV2::new(sender, receiver, 1 << 40, 1000, false);
            let puzzle_hash = clawback.tree_hash().into();
            let memos = ctx.memos(&(receiver, (clawback.memo(), ())))?;
            let given = Conditions::new().create_coin(puzzle_hash, 1000, memos);
            requester.layer.spend(&mut ctx, requester.coin, given)?;
            let summary = requester.view(&ctx.take()).await?;
            let output = outputs(&summary)[0];

            if sender == OTHER {
                let clawback = output.clawback.as_ref().expect("no clawback");
                assert_eq!(clawback.sender_address, address(sender)?);
                assert_eq!(clawback.receiver_address, address(receiver)?);
                assert_eq!(output.address, address(puzzle_hash)?);
                assert!(!output.receiving);
            } else {
                // The wallet can only take it back for itself.
                assert!(output.clawback.is_none());
                assert_eq!(output.address, address(receiver)?);
                assert_eq!(output.receiving, receiver == requester.puzzle_hash);
            }
        }
    }

    Ok(())
}

/// Whoever is able to recover a profile gets everything that it holds as well.
#[tokio::test]
async fn profiles_that_others_can_recover_say_so() -> Result<()> {
    let requester = Requester::new().await?;
    let own = requester.puzzle_hash;
    let empty_list = Some(().tree_hash().into());

    for (list, verifications, is_recoverable) in [
        (Some(OTHER), 1, true),
        (Some(OTHER), 0, false),
        (empty_list, 1, false),
        (None, 1, false),
    ] {
        let mut ctx = SpendContext::new();
        let (_, did) = Launcher::new(OTHER, 1).create_eve_did(
            &mut ctx,
            own,
            list,
            verifications,
            HashedPtr::NIL,
        )?;
        ctx.take();

        let hint = ctx.hint(own)?;
        let inner_puzzle_hash = did.info.inner_puzzle_hash().into();
        let held = Conditions::new().create_coin(inner_puzzle_hash, 1001, hint);
        did.spend_with(&mut ctx, &requester.layer, held)?;
        let empty = Conditions::new();
        requester.layer.spend(&mut ctx, requester.coin, empty)?;

        let summary = requester.view(&ctx.take()).await?;
        let outputs = outputs(&summary);
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].address, address(own)?);
        assert_eq!(outputs[0].is_recoverable, is_recoverable);
        assert_eq!(outputs[0].receiving, !is_recoverable);
    }

    Ok(())
}

/// The conditions of a request have to be known, and written the usual way.
#[tokio::test]
async fn test_unusual_conditions_in_requests() -> Result<()> {
    let requester = Requester::new().await?;
    let coin_id = requester.coin.coin_id();
    let mut ctx = SpendContext::new();
    let one = ctx.one();
    let opcode = ctx.new_atom(&[0, 51])?;
    let padded = ctx.alloc(&clvm_list!(opcode, requester.puzzle_hash, 1000))?;
    let unterminated = ctx.alloc(&(51, (OTHER, (1000, one))))?;
    let message = Bytes::new(b"message".to_vec());
    let message = ctx.alloc(&(67, (23, (message, (coin_id, one)))))?;
    let kept = ctx.alloc(&clvm_list!(51, requester.puzzle_hash, 1000))?;

    for conditions in [
        vec![padded],
        vec![padded, unterminated],
        vec![kept, message],
    ] {
        let conditions = Conditions::new().extend(conditions.into_iter().map(Condition::Other));

        // The wallet's own coin, and somebody else's next to it.
        requester
            .layer
            .spend(&mut ctx, requester.coin, conditions.clone())?;
        let own = ctx.take();
        let coin = spend_other(&mut ctx, OTHER, 1000, conditions)?;
        let keep = Conditions::new().create_coin(requester.puzzle_hash, 1000, Memos::None);
        requester.layer.spend(&mut ctx, requester.coin, keep)?;
        let others = ctx.take();

        for (coin_spends, coin_id) in [(others, coin.coin_id()), (own, coin_id)] {
            let coin_spends: Vec<_> = coin_spends.iter().map(json_spend).collect();
            let expected = WalletError::UnusualCondition(coin_id).to_string();

            let viewed = requester
                .app
                .view_coin_spends(ViewCoinSpends {
                    coin_spends: coin_spends.clone(),
                    for_signing: false,
                })
                .await
                .map(|_| ());
            let signed = requester
                .app
                .sign_coin_spends(SignCoinSpends {
                    coin_spends,
                    auto_submit: false,
                    partial: true,
                    aggregated_signature: None,
                })
                .await
                .map(|_| ());

            for result in [viewed, signed] {
                let error = result.expect_err("it should be refused").to_string();
                assert!(error.contains(&expected), "{error}");
            }
        }
    }

    Ok(())
}

/// The same goes for the coins of an offer, when it's viewed, saved or taken.
#[tokio::test]
async fn test_unusual_conditions_in_offers() -> Result<()> {
    let requester = Requester::new().await?;
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let mut ctx = SpendContext::new();
    let opcode = ctx.new_atom(&[0, 51])?;
    let padded = ctx.alloc(&clvm_list!(opcode, settlement, 100))?;
    let usual = ctx.alloc(&clvm_list!(51, settlement, 100))?;

    for (condition, is_usual) in [(usual, true), (padded, false)] {
        let conditions = Conditions::new()
            .with(insist_on(&ctx, OTHER, 10))
            .with(Condition::Other(condition));
        let coin = spend_other(&mut ctx, OTHER, 100, conditions)?;
        let asked = SettlementPaymentsSolution::new(vec![payment(OTHER, 10)]);
        let placeholder = Coin::new(Bytes32::default(), settlement, 0);
        let spend = SettlementLayer.construct_coin_spend(&mut ctx, placeholder, asked)?;
        ctx.insert(spend);
        let offer = encode_offer(&SpendBundle::new(ctx.take(), Signature::default()))?;

        let app = &requester.app;
        let viewed = app
            .view_offer(ViewOffer {
                offer: offer.clone(),
            })
            .await;
        let taken = app
            .take_offer(TakeOffer {
                offer: offer.clone(),
                fee: Amount::u64(0),
                amount: None,
                fee_per_cost: None,
                auto_submit: false,
            })
            .await;

        if is_usual {
            viewed?;
            taken?;
            continue;
        }

        // Only the wallet's own offers can be saved, but this is checked first.
        let imported = app.import_offer(ImportOffer { offer }).await;
        let expected = WalletError::UnusualCondition(coin.coin_id()).to_string();

        for result in [viewed.map(|_| ()), taken.map(|_| ()), imported.map(|_| ())] {
            let error = result.expect_err("it should be refused").to_string();
            assert!(error.contains(&expected), "{error}");
        }
    }

    Ok(())
}

/// It isn't certain who a payment is for if more than one request could count on it.
#[tokio::test]
async fn test_payment_that_two_requests_count_on() -> Result<()> {
    let requester = Requester::new().await?;
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let coin_id = requester.coin.coin_id();
    let mut ctx = SpendContext::new();

    for nonce in [coin_id, Bytes32::default()] {
        let mut paid = payment(MERCHANT, 1000);
        paid.nonce = nonce;
        let hash = tree_hash_notarized_payment(&ctx, &paid);
        let given = Conditions::new()
            .create_coin(settlement, 1000, Memos::None)
            .with(payment_assertion(settlement, hash));
        requester.layer.spend(&mut ctx, requester.coin, given)?;
        let coin = Coin::new(coin_id, settlement, 1000);
        let payments = SettlementPaymentsSolution::new(vec![paid]);
        let spend = SettlementLayer.construct_coin_spend(&mut ctx, coin, payments)?;
        ctx.insert(spend);

        let summary = requester.view(&ctx.take()).await?;
        assert_eq!(summary.fee.to_u64(), Some(0));
        let outputs = outputs(&summary);
        assert_eq!(outputs[0].coin_id, hex::encode(coin.coin_id()));
        assert_eq!(outputs[0].purpose, None);
        assert_eq!(outputs[1].amount.to_u64(), Some(1000));

        if nonce == coin_id {
            assert_eq!(outputs[1].address, address(MERCHANT)?);
            assert_eq!(outputs[1].purpose, None);
        } else {
            assert_eq!(outputs[1].address, address(settlement)?);
            assert_eq!(outputs[1].purpose, Some(OutputPurpose::Trade));
        }
    }

    Ok(())
}

/// Whatever isn't certain to go anywhere is listed along with what it is.
#[tokio::test]
async fn assets_that_are_not_accounted_for_are_listed() -> Result<()> {
    let requester = Requester::new().await?;
    let mut ctx = SpendContext::new();

    let cat_at = |p2_puzzle_hash| {
        let sender = CatInfo::new(OTHER, None, OTHER);
        let parent = Coin::new(OTHER, sender.puzzle_hash().into(), 1000);
        let info = CatInfo::new(OTHER, None, p2_puzzle_hash);
        Cat::new(
            Coin::new(parent.coin_id(), info.puzzle_hash().into(), 1000),
            Some(LineageProof {
                parent_parent_coin_info: OTHER,
                parent_inner_puzzle_hash: OTHER,
                parent_amount: 1000,
            }),
            info,
        )
    };
    let cat = cat_at(requester.puzzle_hash);

    for (sent, left) in [(1000, None), (400, Some(600))] {
        let hint = ctx.hint(MERCHANT)?;
        let given = Conditions::new().create_coin(MERCHANT, sent, hint);
        let spend = requester.layer.spend_with_conditions(&mut ctx, given)?;
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;

        // The wallet's key is only a part of what this coin is for.
        let mut unidentified = Vec::new();
        if left.is_some() {
            let message = vec![7; 32].into();
            let given =
                Conditions::new().with(AggSigMe::new(requester.layer.synthetic_key, message));
            let coin = spend_other(&mut ctx, OTHER, 5000, given)?;
            unidentified.push((hex::encode(coin.coin_id()), Some(5000)));
        }

        let summary = requester.view(&ctx.take()).await?;
        let shown: Vec<_> = summary
            .unidentified
            .iter()
            .map(|coin| (coin.coin_id.clone(), coin.amount.to_u64()))
            .collect();
        assert_eq!(shown, unidentified);
        let unaccounted: Vec<_> = summary
            .unaccounted
            .iter()
            .map(|unaccounted| {
                let asset = unaccounted.asset.as_ref().expect("no asset");
                (asset.asset_id.clone(), unaccounted.amount.to_u64())
            })
            .collect();
        assert_eq!(
            unaccounted,
            left.map_or_else(Vec::new, |left| vec![
                (None, Some(5000)),
                (Some(hex::encode(OTHER)), Some(left)),
            ])
        );
    }

    // What an exercised option holds isn't in any of the coins that are shown.
    let strike = OptionType::Xch { amount: 5 };
    let underlying = OptionUnderlying::new(MERCHANT, MERCHANT, 1 << 40, 1000, strike);
    let held = cat_at(underlying.tree_hash().into());
    let info = OptionInfo::new(
        MERCHANT,
        held.coin.coin_id(),
        underlying.delegated_puzzle().tree_hash().into(),
        requester.puzzle_hash,
    );
    let proof = Proof::Lineage(LineageProof {
        parent_parent_coin_info: OTHER,
        parent_inner_puzzle_hash: OTHER,
        parent_amount: 1,
    });
    let option = OptionContract::new(
        Coin::new(MERCHANT, info.puzzle_hash().into(), 1),
        proof,
        info,
    );
    option.exercise(&mut ctx, &requester.layer, Conditions::new())?;
    let spend = underlying.exercise_spend(&mut ctx, info.inner_puzzle_hash().into(), 1)?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(held, spend)])?;

    let summary = requester.view(&ctx.take()).await?;
    let [unaccounted] = summary.unaccounted.as_slice() else {
        panic!("expected one asset: {:?}", summary.unaccounted);
    };
    let asset = unaccounted.asset.as_ref().expect("no asset");
    assert_eq!(asset.asset_id, Some(hex::encode(OTHER)));
    assert_eq!(unaccounted.amount.to_u64(), Some(1000));

    Ok(())
}
