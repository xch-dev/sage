//! The coin of an expired partial offer can be spent like any other, once the grace period
//! after the expiration has passed, and spending it reclaims the offer's funds.

use std::future::Future;

use chia_wallet_sdk::driver::encode_offer;
use sage_database::{OfferRow, PARTIAL_OFFER_RECLAIM_GRACE_SECONDS};
use test_log::test;

use crate::{Offered, Requested, RequestedCat};

use super::*;

/// Where sends go when the recipient doesn't matter.
const RECIPIENT: Bytes32 = Bytes32::new([9; 32]);

fn now() -> anyhow::Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

/// An expiration far enough in the past that an offer's coin can be reclaimed already.
fn reclaimable_expiration() -> anyhow::Result<u64> {
    Ok(now()? - PARTIAL_OFFER_RECLAIM_GRACE_SECONDS - 60)
}

/// Makes a partial offer that has already expired, and waits for it to be reported expired.
/// Its coin is only seen once it's confirmed, so it may never be reported active.
async fn make_expired(
    wallet: &mut TestWallet,
    request: PartialOfferRequest,
) -> anyhow::Result<PartialOffer> {
    let made = wallet.wallet.make_partial_offer(request).await?;
    let partial_offer = made.partial_offer;

    wallet.wallet.save_partial_offer(partial_offer).await?;
    wallet.transact(made.coin_spends).await?;

    loop {
        match next_status(wallet, partial_offer.coin.coin_id()).await {
            OfferStatus::Expired => break,
            OfferStatus::Pending | OfferStatus::Active => {}
            status => panic!("unexpected status {status:?}"),
        }
    }

    Ok(partial_offer)
}

/// Waits until the check passes, such as for a transaction to be confirmed. The offer queue can
/// report coin updates of its own once an expired offer's coin can be reclaimed, so waiting for
/// those doesn't show that the wallet has synced a transaction.
async fn wait_until<F, Fut>(check: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = anyhow::Result<bool>>,
{
    for _ in 0..200 {
        if check().await.expect("the check should run") {
            return;
        }

        sleep(Duration::from_millis(50)).await;
    }

    panic!("timed out waiting for the check to pass");
}

/// Builds a send of the asset to the puzzle hash, selecting coins the usual way.
async fn send(
    wallet: &TestWallet,
    asset: PartialOfferAsset,
    puzzle_hash: Bytes32,
    amount: u64,
    fee: u64,
) -> Result<Vec<CoinSpend>, WalletError> {
    match asset_id(asset) {
        None => {
            wallet
                .wallet
                .send_xch(vec![(puzzle_hash, amount)], fee, Vec::new(), None)
                .await
        }
        Some(asset_id) => {
            wallet
                .wallet
                .send_cat(
                    asset_id,
                    vec![(puzzle_hash, amount)],
                    fee,
                    true,
                    Vec::new(),
                    None,
                )
                .await
        }
    }
}

fn spends_coin(coin_spends: &[CoinSpend], coin: Coin) -> bool {
    coin_spends.iter().any(|coin_spend| coin_spend.coin == coin)
}

/// A CAT that nobody has, to request in offers that are never filled.
fn unfilled_cat() -> PartialOfferAsset {
    PartialOfferAsset::Cat {
        asset_id: Bytes32::new([3; 32]),
        hidden_puzzle_hash: None,
    }
}

#[test(tokio::test)]
async fn test_expired_partial_offer_is_reclaimed_by_a_send() -> anyhow::Result<()> {
    for offered in [TestAsset::Xch, TestAsset::Cat, TestAsset::RevocableCat] {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let offered = issue(&mut alice, offered).await?;
        let requested = if offered == PartialOfferAsset::Xch {
            unfilled_cat()
        } else {
            PartialOfferAsset::Xch
        };

        let bob_offered = balance(&bob, offered).await?;

        let partial_offer = make_expired(
            &mut alice,
            PartialOfferRequest {
                expires_at: Some(reclaimable_expiration()?),
                ..request(offered, 600, requested, 300)
            },
        )
        .await?;
        let offer_id = partial_offer.coin.coin_id();

        // What's left in the offer is spendable, without cancelling it first.
        assert_eq!(balance(&alice, offered).await?, 1000);
        assert_eq!(selectable(&alice, offered).await?, 1000);
        assert!(alice.wallet.db.are_coins_spendable(&[offer_id]).await?);
        assert!(!alice.wallet.db.are_coins_unlocked(&[offer_id]).await?);

        let coin = alice.wallet.db.coins_by_ids(&[offer_id]).await?[0];
        assert_eq!(coin.offer_hash, Some(offer_id));
        assert!(coin.offer_expired);

        let coin_spends = send(&alice, offered, bob.puzzle_hash, 700, 0).await?;
        assert!(spends_coin(&coin_spends, partial_offer.coin));
        alice.transact(coin_spends).await?;

        // The send clawed the offer's coin back, which ends the offer.
        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.coin_id, None);
        assert_eq!(saved.status, OfferStatus::Cancelled);

        wait_until(|| async {
            Ok(balance(&alice, offered).await? == 300 && selectable(&alice, offered).await? == 300)
        })
        .await;

        bob.wait_for_coins().await;
        wait_until(|| async { Ok(balance(&bob, offered).await? == bob_offered + 700) }).await;
    }

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_can_still_be_cancelled() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    let coin_spends = alice
        .wallet
        .cancel_offers(Vec::new(), vec![offer_id], 0, Vec::new())
        .await?;
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    wait_until(|| async { Ok(selectable(&alice, PartialOfferAsset::Xch).await? == 1000) }).await;

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_is_only_reclaimed_when_needed() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    // The coins outside of the offer cover this send, so the offer is left alone.
    let coin_spends = send(&alice, PartialOfferAsset::Xch, RECIPIENT, 300, 0).await?;
    assert!(!spends_coin(&coin_spends, partial_offer.coin));
    alice.transact(coin_spends).await?;

    wait_until(|| async { Ok(selectable(&alice, PartialOfferAsset::Xch).await? == 700) }).await;

    let saved = row(&alice, offer_id).await?;
    assert_eq!(saved.status, OfferStatus::Expired);
    assert_eq!(saved.coin_id, Some(offer_id));

    // Now they don't, so the offer's coin is reclaimed as well.
    let coin_spends = send(&alice, PartialOfferAsset::Xch, RECIPIENT, 650, 0).await?;
    assert!(spends_coin(&coin_spends, partial_offer.coin));
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    wait_until(|| async { Ok(balance(&alice, PartialOfferAsset::Xch).await? == 50) }).await;

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_stays_locked_during_the_grace_period() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let partial_offer = make(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(now()? + 3),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Expired
    );

    // A fill can still be valid on chain for a while, so the coin stays locked for now.
    assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 400);
    assert!(!alice.wallet.db.are_coins_spendable(&[offer_id]).await?);
    assert!(!alice.wallet.db.coins_by_ids(&[offer_id]).await?[0].offer_expired);

    assert!(matches!(
        send(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    // The maker can still end the offer whenever they like.
    let coin_spends = alice
        .wallet
        .cancel_offers(Vec::new(), vec![offer_id], 0, Vec::new())
        .await?;
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_partial_offers_that_can_be_filled_stay_locked() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    // One offer never expires, and the other expires in an hour.
    let forever = make(
        &mut alice,
        request(PartialOfferAsset::Xch, 300, unfilled_cat(), 300),
    )
    .await?;
    let later = make(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(now()? + 3600),
            ..request(PartialOfferAsset::Xch, 300, unfilled_cat(), 300)
        },
    )
    .await?;

    assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 400);
    assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 1000);

    for partial_offer in [forever, later] {
        let coin_id = partial_offer.coin.coin_id();
        assert!(!alice.wallet.db.are_coins_spendable(&[coin_id]).await?);
        assert!(!alice.wallet.db.coins_by_ids(&[coin_id]).await?[0].offer_expired);
    }

    assert!(matches!(
        send(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_with_unknown_terms_stays_locked() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    // The offer is created without the wallet being told its terms, so nothing proves that the
    // coin is a partial offer, or how to spend it, however long ago it expired.
    let partial_offer = create(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);
    assert_eq!(row(&alice, offer_id).await?.info, None);

    assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 400);
    assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 400);
    assert!(!alice.wallet.db.are_coins_spendable(&[offer_id]).await?);

    assert!(matches!(
        send(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    Ok(())
}

#[test(tokio::test)]
async fn test_coin_recreated_by_a_fill_stays_locked_during_the_grace_period() -> anyhow::Result<()>
{
    let mut alice = TestWallet::new(1000).await?;
    let mut bob = alice.next(1000).await?;

    let requested = issue(&mut bob, TestAsset::Cat).await?;

    let partial_offer = make(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(now()? + 10),
            ..request(PartialOfferAsset::Xch, 600, requested, 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    let partial_offer = fill(&mut bob, &partial_offer, 100)
        .await?
        .expect("the offer should have funds left");
    let coin_id = partial_offer.coin.coin_id();

    // The fill is seen while the offer is active, and the offer expires after it.
    loop {
        if next_status(&mut alice, offer_id).await == OfferStatus::Expired {
            break;
        }
    }

    let saved = row(&alice, offer_id).await?;
    assert_eq!(saved.coin_id, Some(coin_id));
    assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 400);
    assert!(!alice.wallet.db.are_coins_spendable(&[coin_id]).await?);

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_is_reclaimed_for_a_fee() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let (coin_spends, asset_id) = alice.wallet.issue_cat(400, 0, None).await?;
    alice.transact(coin_spends).await?;
    alice.wait_for_coins().await;

    assert_eq!(alice.wallet.db.xch_balance().await?, 600);

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 500, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    // Only 100 XCH is outside of the offer, which doesn't cover the fee.
    let cat = PartialOfferAsset::Cat {
        asset_id,
        hidden_puzzle_hash: None,
    };
    let coin_spends = send(&alice, cat, RECIPIENT, 100, 300).await?;
    assert!(spends_coin(&coin_spends, partial_offer.coin));
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    wait_until(|| async {
        Ok(alice.wallet.db.xch_balance().await? == 300 && balance(&alice, cat).await? == 300)
    })
    .await;

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_is_reclaimed_by_combining() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    let coin_ids = alice
        .wallet
        .db
        .selectable_xch_coins()
        .await?
        .iter()
        .map(Coin::coin_id)
        .collect::<Vec<_>>();
    assert_eq!(coin_ids.len(), 2);
    assert!(coin_ids.contains(&offer_id));

    let coin_spends = alice.wallet.combine(coin_ids, 0).await?;
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    wait_until(|| async {
        let coins = alice.wallet.db.selectable_xch_coins().await?;
        Ok(coins.len() == 1 && coins[0].amount == 1000)
    })
    .await;

    assert!(alice.wallet.db.reclaimable_xch_coins().await?.is_empty());

    Ok(())
}

#[test(tokio::test)]
async fn test_reorg_that_undoes_a_reclaiming_send_restores_the_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    let coin_spends = send(&alice, PartialOfferAsset::Xch, RECIPIENT, 700, 0).await?;
    assert!(spends_coin(&coin_spends, partial_offer.coin));
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    // The peer reports the offer's coin as unspent again, so the offer holds its funds again,
    // and has expired as before.
    let state = coin_state(&alice, partial_offer.coin).await?;
    sync_coin_states(
        &alice,
        vec![CoinState::new(
            partial_offer.coin,
            None,
            state.created_height,
        )],
    )
    .await?;

    let saved = row(&alice, offer_id).await?;
    assert_eq!(saved.status, OfferStatus::Expired);
    assert_eq!(saved.coin_id, Some(offer_id));
    assert_eq!(saved.info, Some(partial_offer.info));

    Ok(())
}

#[test(tokio::test)]
async fn test_expired_partial_offer_is_reclaimed_when_a_new_offer_is_taken() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let mut bob = alice.next(1000).await?;

    let PartialOfferAsset::Cat { asset_id, .. } = issue(&mut bob, TestAsset::Cat).await? else {
        unreachable!("a CAT was issued");
    };

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;
    let partial_offer_id = partial_offer.coin.coin_id();

    // The new offer needs more than the coins outside of the partial offer.
    let offer = alice
        .wallet
        .make_offer(
            Offered {
                xch: 900,
                ..Default::default()
            },
            Requested {
                cats: [(
                    asset_id,
                    RequestedCat {
                        amount: 100,
                        hidden_puzzle_hash: None,
                    },
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            },
            None,
        )
        .await?;
    let offer = alice
        .wallet
        .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
        .await?;
    assert!(spends_coin(&offer.coin_spends, partial_offer.coin));

    // Saving the offer locks its coins, the partial offer's included, until it's taken.
    let offer_id = offer.name();
    let mut tx = alice.wallet.db.tx().await?;
    tx.insert_offer(OfferRow {
        offer_id,
        encoded_offer: encode_offer(&offer)?,
        expiration_height: None,
        expiration_timestamp: None,
        fee: 0,
        status: OfferStatus::Active,
        inserted_timestamp: 0,
    })
    .await?;
    for coin_spend in &offer.coin_spends {
        tx.insert_offered_coin(offer_id, coin_spend.coin.coin_id())
            .await?;
    }
    tx.commit().await?;

    assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 0);
    let coin = alice.wallet.db.coins_by_ids(&[partial_offer_id]).await?[0];
    assert_eq!(coin.offer_hash, Some(offer_id));
    assert!(!coin.offer_expired);

    let TakenOffer {
        offer: taken,
        spend_bundle,
    } = bob.wallet.take_offer(offer, 0).await?;
    let spend_bundle = bob
        .wallet
        .sign_transaction(spend_bundle, &bob.agg_sig, bob.master_sk.clone(), false)
        .await?;
    bob.push_bundle(taken.take(spend_bundle)).await?;

    // Taking the offer spent the partial offer's coin through the maker's leaf.
    assert_eq!(
        next_status(&mut alice, partial_offer_id).await,
        OfferStatus::Cancelled
    );
    assert_eq!(row(&alice, partial_offer_id).await?.coin_id, None);

    Ok(())
}
