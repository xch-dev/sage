//! What the summary of a request says about where its coins go, and who can still take them.

use anyhow::Result;
use chia_wallet_sdk::{
    chia::puzzle_types::{
        Memos,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    driver::{ClawbackV2, HashedPtr, Launcher, SettlementLayer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::{payment_assertion, tree_hash_notarized_payment},
    utils::Address,
};
use sage::json_spend;
use sage_api::{Login, OutputPurpose, TransactionOutput, TransactionSummary, ViewCoinSpends};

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
            .view_coin_spends(ViewCoinSpends { coin_spends })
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

fn outputs(summary: &TransactionSummary) -> Vec<&TransactionOutput> {
    summary
        .inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .collect()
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

    // The wallet insists on this payment, so the coin that makes it is shown instead.
    let assertion = insist_on(&ctx, MERCHANT, 1000);
    let settled = requester.pay_through_trade(&mut ctx, MERCHANT)?;
    let paid = ctx.take().remove(1);
    let given = Conditions::new()
        .create_coin(settlement, 1000, Memos::None)
        .with(assertion);
    requester.layer.spend(&mut ctx, requester.coin, given)?;
    let summary = requester.view(&[ctx.take().remove(0), paid]).await?;
    let outputs = outputs(&summary);
    assert_eq!(outputs[0].coin_id, hex::encode(settled.coin_id()));
    assert_eq!(outputs[0].purpose, None);
    assert_eq!(outputs[1].address, address(MERCHANT)?);
    assert_eq!(outputs[1].purpose, None);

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
