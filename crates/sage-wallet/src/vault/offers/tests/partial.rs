//! Partial offers, whose funds have to be found again with nothing but the chain.

use chia_wallet_sdk::{
    driver::{PartialOffer, PartialOfferAsset, PartialOfferBundle},
    prelude::*,
};
use sage_database::{Database, OfferStatus};
use test_log::test;

use crate::{
    PartialOfferRequest, TakenOffer, TestWallet, key, open_vault, transact_for_vault, wait_for_sync,
};

use super::{issue, now};

async fn fill(
    taker: &mut TestWallet,
    partial_offer: &PartialOffer,
    amount: u64,
) -> anyhow::Result<()> {
    let TakenOffer {
        offer,
        spend_bundle,
    } = taker
        .wallet
        .take_partial_offer(&PartialOfferBundle::from_coin(*partial_offer), amount, 0)
        .await?;
    let spend_bundle = taker
        .wallet
        .sign_transaction(spend_bundle, &taker.agg_sig, taker.master_sk.clone(), false)
        .await?;
    taker.push_bundle(offer.take(spend_bundle)).await?;
    wait_for_sync(taker).await
}

async fn selectable(db: &Database, asset_id: Option<Bytes32>) -> anyhow::Result<u128> {
    Ok(match asset_id {
        Some(asset_id) => db.selectable_cat_balance(asset_id).await?,
        None => db.selectable_xch_balance().await?,
    })
}

async fn check_partial_offer(offers_token: bool) -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];

    let (offered_asset_id, requested_asset) = if offers_token {
        let (coin_spends, offered) = wallet.wallet.issue_cat(800, 0, None).await?;
        transact_for_vault(&wallet, coin_spends, &keys).await?;
        wait_for_sync(&mut wallet).await?;
        (Some(offered), PartialOfferAsset::Xch)
    } else {
        let requested = PartialOfferAsset::Cat {
            asset_id,
            hidden_puzzle_hash: None,
        };
        (None, requested)
    };

    let made = wallet
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id,
            offered_amount: 400,
            requested_asset,
            requested_amount: 200,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: Some(3),
            fee: 5,
            selected_coin_ids: Vec::new(),
        })
        .await?;
    let partial_offer = made.partial_offer;
    let offer_id = partial_offer.coin.coin_id();
    wallet.wallet.save_partial_offer(partial_offer).await?;
    transact_for_vault(&wallet, made.coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    // Another device finds out just as much about it.
    let mut other = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_sync(&mut other).await?;
    let found = other.wallet.db.partial_offer(offer_id).await?;
    let saved = wallet.wallet.db.partial_offer(offer_id).await?;
    let (found, saved) = (found.expect("an offer"), saved.expect("an offer"));
    assert_eq!(found.info, Some(partial_offer.info));
    assert_eq!(found.encoded_offer, saved.encoded_offer);
    assert_eq!(found.status, OfferStatus::Active);

    // That's also the case once some of it has been filled.
    fill(&mut alice, &partial_offer, 50).await?;
    let child = partial_offer.child(50).expect("something left");
    let mut other = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_sync(&mut other).await?;
    let found = other.wallet.db.partial_offer(offer_id).await?;
    let found = found.expect("an offer");
    assert_eq!(found.info, Some(partial_offer.info));
    assert_eq!(found.coin_id, Some(child.coin.coin_id()));

    let before = selectable(&other.wallet.db, offered_asset_id).await?;
    let coin_spends = other
        .wallet
        .cancel_offers(Vec::new(), vec![child.coin.coin_id()], 0, Vec::new())
        .await?;
    transact_for_vault(&other, coin_spends, &keys).await?;
    wait_for_sync(&mut other).await?;
    assert_eq!(
        selectable(&other.wallet.db, offered_asset_id).await?,
        before + 300
    );
    let found = other.wallet.db.partial_offer(offer_id).await?;
    assert_eq!(found.expect("an offer").status, OfferStatus::Cancelled);

    Ok(())
}

#[test(tokio::test)]
async fn test_partial_offer_of_xch() -> anyhow::Result<()> {
    Box::pin(check_partial_offer(false)).await
}

#[test(tokio::test)]
async fn test_partial_offer_of_a_token() -> anyhow::Result<()> {
    Box::pin(check_partial_offer(true)).await
}
