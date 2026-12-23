//! One payment that several offers or transactions could count on, if they were in the same block.

use chia_wallet_sdk::{
    chia::puzzle_types::{
        nft::NftMetadata,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::{FromClvm, ToClvm, clvm_list, clvm_quote},
    clvmr::{Allocator, NodePtr, serde::node_to_bytes},
    driver::PartialOfferAsset,
    prelude::*,
    puzzles::{NFT_METADATA_UPDATER_DEFAULT_HASH, SETTLEMENT_PAYMENT_HASH},
    types::{payment_assertion, tree_hash_notarized_payment},
};
use indexmap::indexmap;
use sage_database::{NftOfferInfo, OfferStatus};
use test_log::test;

use crate::{
    Offered, PartialOfferRequest, PreSplitOffer, Requested, TestVault, TestWallet,
    VaultSafetyError, WalletError, WalletNftMint, is_placeholder_spend, key, open_vault,
    pay_through_settlement, sign_for_vault, spend_vault_coin, transact_for_vault, wait_for_sync,
};

use super::{issue, make_normal, now, requested_cat, save, take, wait_for_status};

const CREATOR: Bytes32 = Bytes32::new([44; 32]);
const MERCHANT: Bytes32 = Bytes32::new([8; 32]);

/// The assertion of what an offer asks for, and the placeholder that says what it is.
fn requested_payment(offer: &SpendBundle) -> anyhow::Result<(AssertPuzzleAnnouncement, CoinSpend)> {
    let spend = offer
        .coin_spends
        .iter()
        .find(|spend| is_placeholder_spend(spend))
        .expect("a requested payment")
        .clone();
    let mut allocator = Allocator::new();
    let solution = spend.solution.to_clvm(&mut allocator)?;
    let solution = SettlementPaymentsSolution::<NodePtr>::from_clvm(&allocator, solution)?;
    let hash = tree_hash_notarized_payment(&allocator, &solution.notarized_payments[0]);
    let assertion = payment_assertion(spend.coin.puzzle_hash, hash);
    Ok((assertion, spend))
}

/// A trade of the vault's biggest coin for a payment.
async fn trade(
    vault: &TestVault,
    wallet: &TestWallet,
    assertion: AssertPuzzleAnnouncement,
) -> anyhow::Result<Vec<CoinSpend>> {
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let coin = coins
        .into_iter()
        .max_by_key(|coin| coin.amount)
        .expect("a coin");
    let mut ctx = SpendContext::new();
    let conditions = Conditions::new()
        .create_coin(SETTLEMENT_PAYMENT_HASH.into(), coin.amount, Memos::None)
        .with(assertion);
    spend_vault_coin(&mut ctx, vault, coin, conditions, now() + 600)?;
    Ok(ctx.take())
}

async fn is_repeated(wallet: &TestWallet, coin_spends: &[CoinSpend]) -> anyhow::Result<bool> {
    match wallet.wallet.ensure_insists_on_new(coin_spends).await {
        Ok(()) => Ok(false),
        Err(WalletError::VaultSafety(VaultSafetyError::RepeatedPayment)) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

#[test(tokio::test)]
async fn test_payment_of_a_normal_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, wallet) = open_vault(&alice, &[300, 1000]).await?;
    let (offer, _) = make_normal(&wallet, 300, asset_id).await?;

    let (assertion, payment) = requested_payment(&offer)?;
    let mut coin_spends = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &coin_spends).await?);
    coin_spends.push(payment);
    assert!(is_repeated(&wallet, &coin_spends).await?);

    // Making the same offer again is fine, since it needs the same coin.
    assert!(!is_repeated(&wallet, &offer.coin_spends).await?);

    // So is another offer for the same thing.
    make_normal(&wallet, 700, asset_id).await?;
    Ok(())
}

#[test(tokio::test)]
async fn test_payment_of_a_reserved_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[300, 1000]).await?;
    let PreSplitOffer {
        offer,
        split_coin_spends,
    } = wallet
        .wallet
        .make_reserved_offer(
            Offered {
                xch: 300,
                ..Default::default()
            },
            requested_cat(asset_id, 100),
            None,
            0,
            &wallet.agg_sig,
        )
        .await?;
    let split = split_coin_spends.expect("reserved coins");
    let split = sign_for_vault(&wallet, split, &[key(1).sk]).await?;
    let (assertion, _) = requested_payment(&offer)?;

    // The coins count as soon as they're signed for, which leaves another coin for this.
    wallet.wallet.hold_signed_transaction(&split).await?;
    let repeated = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &repeated).await?);

    wallet.push_bundle(split).await?;
    wait_for_sync(&mut wallet).await?;
    super::wait_until(async || Ok(wallet.wallet.db.vault_reserved_coins().await?.len() == 1))
        .await?;

    // Neither the offer nor what made its coins has to be there.
    let db = &wallet.wallet.db;
    let mut tx = db.tx().await?;
    for transaction in db.vault_transactions().await? {
        tx.delete_vault_transaction(transaction.hash).await?;
    }
    tx.commit().await?;
    let repeated = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &repeated).await?);

    let offer_id = save(&wallet, &offer, OfferStatus::Active).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Active).await?;
    assert!(is_repeated(&wallet, &repeated).await?);
    Ok(())
}

/// Whoever fills it decides how much, so it can be for any amount.
#[test(tokio::test)]
async fn test_payment_of_a_partial_offer() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let (coin_spends, asset_id) = wallet.wallet.issue_cat(400, 0, None).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    let vault = vault.child(vault.layout.clone());

    let made = wallet
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id: Some(asset_id),
            offered_amount: 400,
            requested_asset: PartialOfferAsset::Xch,
            requested_amount: 200,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: None,
            fee: 0,
            selected_coin_ids: Vec::new(),
        })
        .await?;
    let partial_offer = made.partial_offer;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let pay = |nonce| {
        let maker = partial_offer.info.maker_puzzle_hash;
        let payment = NotarizedPayment::new(nonce, vec![Payment::new(maker, 77, Memos::None)]);
        pay_through_settlement(&vault, coins[0], &payment, now() + 600)
    };
    let repeated = pay(partial_offer.coin.parent_coin_info)?;
    // Filling it partially makes another coin, which can be filled in the same block.
    let repeated_later = pay(partial_offer.coin.coin_id())?;
    let own = pay(Offer::nonce(vec![coins[0].coin_id()]))?;
    assert!(!is_repeated(&wallet, &repeated).await?);

    // It could also be made after something else was signed.
    let signed = sign_for_vault(&wallet, repeated.clone(), &[key(1).sk]).await?;
    wallet.wallet.hold_signed_transaction(&signed).await?;
    assert!(is_repeated(&wallet, &made.coin_spends).await?);
    let mut tx = wallet.wallet.db.tx().await?;
    tx.delete_vault_transaction(signed.name()).await?;
    tx.commit().await?;

    wallet.wallet.save_partial_offer(partial_offer).await?;
    transact_for_vault(&wallet, made.coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    assert!(is_repeated(&wallet, &repeated).await?);
    assert!(is_repeated(&wallet, &repeated_later).await?);
    assert!(!is_repeated(&wallet, &own).await?);
    Ok(())
}

/// It's the same if a coin that the vault creates insists on the payment instead.
#[test(tokio::test)]
async fn test_payment_that_another_coin_insists_on() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(wallet.puzzle_hash, 1500, Memos::None)],
    );
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();

    let indirect = |coin: Coin| -> anyhow::Result<Vec<CoinSpend>> {
        let mut ctx = SpendContext::new();
        let hash = tree_hash_notarized_payment(&ctx, &payment);
        let assertion = payment_assertion(settlement, hash);
        let helper = ctx.alloc(&clvm_quote!(Conditions::new().with(assertion)))?;
        let helper_coin = Coin::new(coin.coin_id(), ctx.tree_hash(helper).into(), 0);
        let conditions = Conditions::new()
            .create_coin(settlement, coin.amount, Memos::None)
            .create_coin(helper_coin.puzzle_hash, 0, Memos::None)
            .assert_concurrent_spend(helper_coin.coin_id());
        spend_vault_coin(&mut ctx, &vault, coin, conditions, now() + 600)?;
        ctx.spend(helper_coin, Spend::new(helper, NodePtr::NIL))?;
        Ok(ctx.take())
    };

    let direct = pay_through_settlement(&vault, coins[0], &payment, now() + 600)?;

    for first in [direct, indirect(coins[0])?] {
        let first = sign_for_vault(&wallet, first, &[key(1).sk]).await?;
        wallet.wallet.hold_signed_transaction(&first).await?;
        assert!(is_repeated(&wallet, &indirect(coins[1])?).await?);
        let mut tx = wallet.wallet.db.tx().await?;
        tx.delete_vault_transaction(first.name()).await?;
        tx.commit().await?;
    }

    Ok(())
}

/// The royalties of an NFT depend on nothing but its price. It can only be bought once per block.
#[test(tokio::test)]
async fn test_same_nft_twice() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, wallet) = open_vault(&alice, &[2000, 2000]).await?;
    let mut allocator = Allocator::new();
    let metadata = NftMetadata::default().to_clvm(&mut allocator)?;
    let nft = NftOfferInfo {
        metadata: node_to_bytes(&allocator, metadata)?.into(),
        metadata_updater_puzzle_hash: NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
        royalty_puzzle_hash: CREATOR,
        royalty_basis_points: 1000,
    };
    let requested = Requested {
        nfts: indexmap! { Bytes32::new([3; 32]) => nft },
        ..Default::default()
    };

    for expires_at in [now() + 600, now() + 1200] {
        let offered = Offered {
            xch: 1000,
            ..Default::default()
        };
        let offer = wallet
            .wallet
            .make_offer(offered, requested.clone(), Some(expires_at))
            .await?;
        assert!(!is_repeated(&wallet, &offer.coin_spends).await?);
        let offer = sign_for_vault(&wallet, offer.coin_spends, &[key(1).sk]).await?;
        save(&wallet, &offer, OfferStatus::Active).await?;
    }

    Ok(())
}

/// Somebody who takes an offer that isn't saved here can't hold on to its coins. Royalties don't make
/// it a payment.
#[test(tokio::test)]
async fn test_failed_sale_with_royalties() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];
    let (coin_spends, did) = wallet.wallet.create_did(0).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;
    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: Some(CREATOR),
        royalty_basis_points: 1000,
    };
    let (coin_spends, nfts) = wallet
        .wallet
        .bulk_mint_nfts(0, did.info.launcher_id, vec![mint])
        .await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    let offered = Offered {
        nfts: vec![nfts[0].info.launcher_id],
        ..Default::default()
    };
    let offer = wallet
        .wallet
        .make_offer(offered, requested_cat(asset_id, 100), Some(now() + 1000))
        .await?;
    let offer = sign_for_vault(&wallet, offer.coin_spends, &keys).await?;
    let taken = take(&alice, &offer).await?;
    let kept = wallet.wallet.discovered_vault_transaction(&taken).await?;
    assert!(kept.is_none());
    Ok(())
}

/// Whoever is paid could add a spend that doesn't make sense, but the coins are gone either way.
#[test(tokio::test)]
async fn test_payment_with_an_odd_spend_is_kept() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[1000]).await?;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(MERCHANT, 1000, Memos::None)],
    );
    let coin_spends = pay_through_settlement(&vault, coins[0], &payment, now() + 600)?;
    let mut signed = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;

    // The nonce is only one byte.
    let mut ctx = SpendContext::new();
    let puzzle = SettlementLayer.construct_puzzle(&mut ctx)?;
    let solution = ctx.alloc(&clvm_list!((1, clvm_list!(clvm_list!(MERCHANT, 1)))))?;
    let coin = Coin::new(Bytes32::new([2; 32]), SETTLEMENT_PAYMENT_HASH.into(), 1);
    ctx.spend(coin, Spend::new(puzzle, solution))?;
    signed.coin_spends.extend(ctx.take());

    let kept = wallet.wallet.discovered_vault_transaction(&signed).await?;
    assert!(kept.is_some());
    Ok(())
}
