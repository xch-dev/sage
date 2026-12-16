//! The coin of an expired partial offer can be spent like any other, once the grace period
//! after the expiration has passed, and spending it reclaims the offer's funds. Automatic coin
//! selection only picks it for a transaction whose inputs are shown to the user first, and
//! never for an offer.

use sage_database::PARTIAL_OFFER_RECLAIM_GRACE_SECONDS;
use test_log::test;

use crate::{Offered, Requested, RequestedCat, wait_until};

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

/// Builds a send of the asset to the puzzle hash, selecting coins the usual way for a
/// transaction whose inputs are shown to the user before it's submitted, so that it may reclaim
/// expired partial offers.
async fn send(
    wallet: &TestWallet,
    asset: PartialOfferAsset,
    puzzle_hash: Bytes32,
    amount: u64,
    fee: u64,
) -> Result<Vec<CoinSpend>, WalletError> {
    let _spends = wallet.wallet.lock_spends_for_request(false).await;
    build_send(wallet, asset, puzzle_hash, amount, fee).await
}

/// Builds a send like [`send`], for a transaction that's submitted without its inputs being
/// shown, such as one a dApp asks for with `auto_submit`.
async fn send_without_reclaiming(
    wallet: &TestWallet,
    asset: PartialOfferAsset,
    puzzle_hash: Bytes32,
    amount: u64,
    fee: u64,
) -> Result<Vec<CoinSpend>, WalletError> {
    let _spends = wallet.wallet.lock_spends().await;
    build_send(wallet, asset, puzzle_hash, amount, fee).await
}

async fn build_send(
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
            ..request(PartialOfferAsset::Xch, 300, unfilled_cat(), 300)
        },
    )
    .await?;
    let offer_id = partial_offer.coin.coin_id();

    // The 700 outside of the offer cover this send, so the offer is left alone, although its
    // coin of 300 is the closer fit, which selecting from every coin would pick.
    let coin_spends = send(&alice, PartialOfferAsset::Xch, RECIPIENT, 250, 0).await?;
    assert!(!spends_coin(&coin_spends, partial_offer.coin));
    alice.transact(coin_spends).await?;

    wait_until(|| async { Ok(selectable(&alice, PartialOfferAsset::Xch).await? == 750) }).await;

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

    wait_until(|| async { Ok(balance(&alice, PartialOfferAsset::Xch).await? == 100) }).await;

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

/// An expired offer the wallet doesn't know the terms of isn't reclaimed. Without the terms,
/// sync can't tell that the coin is a partial offer, so the wallet doesn't own it at all: it's
/// neither in the balance nor selectable. The views' own check that the terms are known, for an
/// offer that's linked to its coin but has no terms, is covered by the sage-database test
/// `coin_views_unlock_expired_partial_offers`.
#[test(tokio::test)]
async fn test_expired_partial_offer_with_unknown_terms_is_not_owned() -> anyhow::Result<()> {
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

    assert!(
        alice
            .wallet
            .db
            .reclaimable_coin_ids(Bytes32::default())
            .await?
            .is_empty()
    );

    Ok(())
}

/// Splitting chooses its coins by id, so it may reclaim an expired partial offer whatever the
/// spend lock allows.
#[test(tokio::test)]
async fn test_expired_partial_offer_is_reclaimed_by_splitting() -> anyhow::Result<()> {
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

    let coin_spends = {
        let _spends = alice.wallet.lock_spends().await;
        alice.wallet.split(vec![offer_id], 2, 0).await?
    };
    assert!(spends_coin(&coin_spends, partial_offer.coin));
    alice.transact(coin_spends).await?;

    assert_eq!(
        next_status(&mut alice, offer_id).await,
        OfferStatus::Cancelled
    );

    wait_until(|| async {
        let mut amounts = alice
            .wallet
            .db
            .selectable_xch_coins()
            .await?
            .iter()
            .map(|coin| coin.amount)
            .collect::<Vec<_>>();
        amounts.sort_unstable();
        Ok(amounts == vec![300, 300, 400])
    })
    .await;

    assert!(
        alice
            .wallet
            .db
            .reclaimable_coin_ids(Bytes32::default())
            .await?
            .is_empty()
    );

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

/// The assets an offer of `xch` asks for: a CAT that nobody has, since it's never taken.
fn offer_terms(xch: u64) -> (Offered, Requested) {
    (
        Offered {
            xch,
            ..Default::default()
        },
        Requested {
            cats: [(
                Bytes32::new([3; 32]),
                RequestedCat {
                    amount: 100,
                    hidden_puzzle_hash: None,
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        },
    )
}

/// An offer's inputs aren't shown to the user, and a normal offer would only reclaim the
/// coin when someone takes it, so offers never select the coin of an expired partial offer,
/// even while the spend lock allows it.
#[test(tokio::test)]
async fn test_offers_do_not_select_expired_partial_offer_coins() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;

    let partial_offer = make_expired(
        &mut alice,
        PartialOfferRequest {
            expires_at: Some(reclaimable_expiration()?),
            ..request(PartialOfferAsset::Xch, 600, unfilled_cat(), 300)
        },
    )
    .await?;

    let _spends = alice.wallet.lock_spends_for_request(false).await;

    // Only the 400 outside of the partial offer can be offered.
    let (offered, requested) = offer_terms(500);
    assert!(matches!(
        alice.wallet.make_offer(offered, requested, None).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    let (offered, requested) = offer_terms(500);
    assert!(matches!(
        alice
            .wallet
            .make_pre_split_offer(offered, requested, None, 0)
            .await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    assert!(matches!(
        alice
            .wallet
            .make_partial_offer(request(PartialOfferAsset::Xch, 500, unfilled_cat(), 300))
            .await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    // A fee is selected the same way.
    let (offered, requested) = offer_terms(300);
    assert!(matches!(
        alice
            .wallet
            .make_pre_split_offer(offered, requested, None, 200)
            .await,
        Err(WalletError::InsufficientCoins { .. })
    ));
    assert!(matches!(
        alice
            .wallet
            .make_partial_offer(PartialOfferRequest {
                fee: 200,
                ..request(PartialOfferAsset::Xch, 300, unfilled_cat(), 300)
            })
            .await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    // When the other coins cover an offer, its coin is left alone.
    let (offered, requested) = offer_terms(300);
    let offer = alice.wallet.make_offer(offered, requested, None).await?;
    assert!(!spends_coin(&offer.coin_spends, partial_offer.coin));

    let made = alice
        .wallet
        .make_partial_offer(request(PartialOfferAsset::Xch, 300, unfilled_cat(), 300))
        .await?;
    assert!(!spends_coin(&made.coin_spends, partial_offer.coin));

    Ok(())
}

/// A transaction that's submitted without its inputs being shown, such as one a dApp asks for
/// with `auto_submit`, doesn't reclaim an expired partial offer. One whose inputs are shown
/// first does.
#[test(tokio::test)]
async fn test_only_transactions_allowed_to_reclaim_select_expired_partial_offer_coins()
-> anyhow::Result<()> {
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

    assert!(matches!(
        send_without_reclaiming(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await,
        Err(WalletError::InsufficientCoins { .. })
    ));
    assert!(matches!(
        send_without_reclaiming(&alice, PartialOfferAsset::Xch, RECIPIENT, 300, 200).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    // Without the spend lock, nothing allows it either.
    assert!(matches!(
        build_send(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    // The coin can still be chosen explicitly.
    let coin_spends = {
        let _spends = alice.wallet.lock_spends().await;
        alice
            .wallet
            .send_xch_with_coins(vec![(RECIPIENT, 500)], 0, Vec::new(), None, vec![offer_id])
            .await?
    };
    assert!(spends_coin(&coin_spends, partial_offer.coin));

    // A send allowed to reclaim it selects it, and once that send's guard is dropped, coin
    // selection no longer does.
    let coin_spends = send(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await?;
    assert!(spends_coin(&coin_spends, partial_offer.coin));
    assert!(matches!(
        build_send(&alice, PartialOfferAsset::Xch, RECIPIENT, 500, 0).await,
        Err(WalletError::InsufficientCoins { .. })
    ));

    Ok(())
}

/// Offers don't select the coin of an expired partial offer automatically, but they spend it
/// when it's chosen explicitly by id.
#[test(tokio::test)]
async fn test_offers_spend_an_expired_partial_offer_coin_chosen_by_id() -> anyhow::Result<()> {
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

    let _spends = alice.wallet.lock_spends().await;

    let (offered, requested) = offer_terms(500);
    let offer = alice
        .wallet
        .make_offer(
            Offered {
                selected_coin_ids: vec![offer_id],
                ..offered
            },
            requested,
            None,
        )
        .await?;
    assert!(spends_coin(&offer.coin_spends, partial_offer.coin));

    let made = alice
        .wallet
        .make_partial_offer(PartialOfferRequest {
            selected_coin_ids: vec![offer_id],
            ..request(PartialOfferAsset::Xch, 500, unfilled_cat(), 300)
        })
        .await?;
    assert!(spends_coin(&made.coin_spends, partial_offer.coin));

    Ok(())
}
