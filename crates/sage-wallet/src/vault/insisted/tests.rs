use std::time::{SystemTime, UNIX_EPOCH};

use chia_wallet_sdk::{
    chia::puzzle_types::{
        LineageProof, Proof,
        offer::{NotarizedPayment, Payment},
    },
    clvm_traits::clvm_quote,
    driver::{CatInfo, CatSpend, HashedPtr, P2Singleton, encode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
};
use sage_database::{OfferRow, OfferStatus};
use test_log::test;

use crate::{
    TestWallet, VAULT_FINAL_BLOCKS, VaultSafetyError, WalletError, key, open_vault,
    pay_through_settlement, sign_for_vault,
};

use super::{EXPIRY_MARGIN, expires_at, is_exclusive, parse_payments};

const MERCHANT: Bytes32 = Bytes32::new([8; 32]);

fn payment(nonce: u8) -> NotarizedPayment {
    NotarizedPayment::new(
        Bytes32::new([nonce; 32]),
        vec![Payment::new(MERCHANT, 1000, Memos::None)],
    )
}

fn assert_repeated(result: &Result<(), WalletError>) {
    assert!(
        matches!(
            result,
            Err(WalletError::VaultSafety(VaultSafetyError::RepeatedPayment))
        ),
        "{result:?}"
    );
}

/// One payment could be enough for two transactions, if both are in the same block.
#[test(tokio::test)]
async fn test_a_payment_only_counts_once() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, test) = open_vault(&alice, &[1000, 1000]).await?;
    let db = &test.wallet.db;
    let coins = db.selectable_xch_coins().await?;
    let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 3600;
    let pay = |coin, nonce| pay_through_settlement(&vault, coin, &payment(nonce), expires_at);

    let signed = sign_for_vault(&test, pay(coins[0], 1)?, &[key(1).sk]).await?;
    test.wallet
        .ensure_insists_on_new(&signed.coin_spends, &[])
        .await?;
    test.wallet.hold_signed_transaction(&signed).await?;

    assert_repeated(
        &test
            .wallet
            .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
            .await,
    );
    test.wallet
        .ensure_insists_on_new(&pay(coins[1], 2)?, &[])
        .await?;

    // Only one of these can happen.
    test.wallet
        .ensure_insists_on_new(&pay(coins[0], 1)?, &[])
        .await?;

    // It's the same if it's an offer.
    let mut tx = db.tx().await?;
    tx.delete_vault_transaction(signed.name()).await?;
    tx.insert_offer(OfferRow {
        offer_id: signed.name(),
        encoded_offer: encode_offer(&signed)?,
        expiration_height: None,
        expiration_timestamp: None,
        fee: 0,
        status: OfferStatus::Active,
        inserted_timestamp: 0,
    })
    .await?;
    tx.commit().await?;
    assert_repeated(
        &test
            .wallet
            .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
            .await,
    );

    // Once it has been paid, that payment can't count for anything else. But a reorg could undo it
    // until it's final.
    let set_peak = async |height| {
        let hash = Bytes32::new([height as u8; 32]);
        db.insert_block(height, hash, None, true).await
    };
    let spent_height = 1_000_000;
    let mut tx = db.tx().await?;
    tx.insert_height(spent_height).await?;
    tx.mark_coin_spent(coins[0].coin_id(), spent_height).await?;
    tx.commit().await?;

    let set_status = async |status| {
        let mut tx = db.tx().await?;
        tx.update_offer_status(signed.name(), status).await?;
        tx.commit().await
    };

    set_status(OfferStatus::Completed).await?;
    set_peak(spent_height + VAULT_FINAL_BLOCKS - 1).await?;
    assert_repeated(
        &test
            .wallet
            .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
            .await,
    );

    // If something else spent the coin instead, it wasn't paid.
    set_status(OfferStatus::Cancelled).await?;
    test.wallet
        .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
        .await?;

    set_status(OfferStatus::Completed).await?;
    set_peak(spent_height + VAULT_FINAL_BLOCKS).await?;
    test.wallet
        .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
        .await?;

    // It's the same without an offer.
    test.wallet.hold_signed_transaction(&signed).await?;
    test.wallet
        .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
        .await?;
    db.remove_peaks_from(spent_height + VAULT_FINAL_BLOCKS)
        .await?;
    set_status(OfferStatus::Cancelled).await?;
    assert_repeated(
        &test
            .wallet
            .ensure_insists_on_new(&pay(coins[1], 1)?, &[])
            .await,
    );

    Ok(())
}

/// Coins that were reserved for an offer stay until they're taken back, but the offer is over.
#[test(tokio::test)]
async fn test_offers_that_expired() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, test) = open_vault(&alice, &[]).await?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let set_time = async |timestamp: u64| {
        test.wallet
            .db
            .insert_block(
                1_000_000,
                Bytes32::default(),
                Some(timestamp.try_into()?),
                false,
            )
            .await?;
        anyhow::Ok(())
    };
    let expired = now - EXPIRY_MARGIN;

    // Neither this device's clock nor what a peer says is enough.
    set_time(expired).await?;
    assert!(!test.wallet.is_over(expired).await?);
    set_time(now + 10_000).await?;
    assert!(test.wallet.is_over(expired).await?);
    assert!(!test.wallet.is_over(now).await?);

    let conditions = Conditions::new()
        .assert_before_seconds_absolute(now + 5000)
        .assert_before_seconds_absolute(expired);
    let mut ctx = SpendContext::new();
    assert_eq!(expires_at(&ctx.serialize(&conditions)?)?, Some(expired));
    let endless = ctx.serialize(&Conditions::new())?;
    assert_eq!(expires_at(&endless)?, None);
    Ok(())
}

/// Only a coin that nobody else can spend keeps two transactions from happening at once.
#[test]
fn test_exclusive_coins() -> anyhow::Result<()> {
    let vault = Bytes32::new([1; 32]);
    let p2 = P2Singleton::new(vault, 3);
    let address: Bytes32 = p2.tree_hash().into();
    let mut ctx = SpendContext::new();
    let tail = ctx.alloc(&clvm_quote!(()))?;
    let asset_id = ctx.tree_hash(tail).into();
    let send = Conditions::new().create_coin(MERCHANT, 5, Memos::None);
    let issue = send.clone().run_cat_tail(None, tail, NodePtr::NIL);

    let mut own_spend = |conditions: Conditions| -> anyhow::Result<(Program, Program)> {
        let delegated = ctx.delegated_spend(conditions)?;
        let spend = p2.spend(&mut ctx, Bytes32::default(), 1, delegated)?;
        Ok((
            ctx.serialize(&spend.puzzle)?,
            ctx.serialize(&spend.solution)?,
        ))
    };

    let (puzzle, solution) = own_spend(send.clone())?;
    let coin = Coin::new(Bytes32::default(), address, 5);
    let spend = CoinSpend::new(coin, puzzle, solution);
    assert!(is_exclusive(vault, &spend)?);
    assert!(!is_exclusive(MERCHANT, &spend)?);

    // The puzzle isn't the coin's.
    let mut other = spend;
    other.coin.puzzle_hash = MERCHANT;
    assert!(!is_exclusive(vault, &other)?);

    for (conditions, hidden_puzzle_hash, expected) in [
        (&send, None, true),
        // Whoever issued it can take it back.
        (&send, Some(MERCHANT), false),
        // What the token's own rules do isn't certain.
        (&issue, None, false),
    ] {
        let (puzzle, solution) = own_spend(conditions.clone())?;
        let mut ctx = SpendContext::new();
        let spend = Spend::new(ctx.alloc(&puzzle)?, ctx.alloc(&solution)?);
        let info = CatInfo::new(asset_id, hidden_puzzle_hash, address);
        let cat = Cat::new(
            Coin::new(Bytes32::default(), info.puzzle_hash().into(), 5),
            Some(LineageProof {
                parent_parent_coin_info: Bytes32::default(),
                parent_inner_puzzle_hash: Bytes32::default(),
                parent_amount: 5,
            }),
            info,
        );
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;
        assert_eq!(is_exclusive(vault, &ctx.take()[0])?, expected);
    }

    Ok(())
}

/// An NFT's coin can also pay out XCH, which is always an even amount.
#[test]
fn test_even_payments_arent_the_nft() -> anyhow::Result<()> {
    let mut ctx = SpendContext::new();
    let info = NftInfo::new(
        Bytes32::new([1; 32]),
        HashedPtr::NIL,
        Bytes32::new([2; 32]),
        None,
        MERCHANT,
        300,
        SETTLEMENT_PAYMENT_HASH.into(),
    );
    let proof = LineageProof {
        parent_parent_coin_info: Bytes32::new([3; 32]),
        parent_inner_puzzle_hash: Bytes32::new([4; 32]),
        parent_amount: 1,
    };
    let coin = Coin::new(Bytes32::new([5; 32]), info.puzzle_hash().into(), 1);
    let pay = |amount| {
        NotarizedPayment::new(
            Bytes32::default(),
            vec![Payment::new(MERCHANT, amount, Memos::None)],
        )
    };
    let _ = Nft::new(coin, Proof::Lineage(proof), info)
        .unlock_settlement(&mut ctx, vec![pay(2), pay(1)])?;

    let payments = parse_payments(&ctx.take()[0])?;
    assert_eq!(payments.len(), 2);
    assert!(payments[0].nft.is_none());
    assert_eq!(
        payments[1].nft.map(|nft| nft.launcher_id),
        Some(info.launcher_id)
    );
    Ok(())
}
