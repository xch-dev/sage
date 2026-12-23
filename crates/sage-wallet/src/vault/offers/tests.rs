mod forged;
mod partial;
mod repeated;
mod reserved;
mod take_backs;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chia_wallet_sdk::{driver::encode_offer, prelude::*, test::Simulator};
use indexmap::indexmap;
use sage_database::{OfferRow, OfferStatus, VaultConfig, VaultMember, VaultSigners};
use test_log::test;
use tokio::time::{sleep, timeout};

use crate::{
    Expected, Offered, PendingVaultSpend, PreSplitOffer, Requested, RequestedCat, TakenOffer,
    TestVault, TestWallet, VaultOfferMode, WalletError, change, config, create, fast_forward, fund,
    key, open_vault, record, sign_for_vault, snapshot, start, touch, transact_for_vault,
    wait_for_balance, wait_for_sync, wait_for_vault,
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a time after 1970")
        .as_secs()
}

/// Issues 1000 of a new CAT to a wallet that isn't a vault.
pub async fn issue(wallet: &mut TestWallet) -> anyhow::Result<Bytes32> {
    let (coin_spends, asset_id) = wallet.wallet.issue_cat(1000, 0, None).await?;
    wallet.transact(coin_spends).await?;
    wait_for_sync(wallet).await?;
    Ok(asset_id)
}

pub fn requested_cat(asset_id: Bytes32, amount: u64) -> Requested {
    Requested {
        cats: indexmap! { asset_id => RequestedCat { amount, hidden_puzzle_hash: None } },
        ..Default::default()
    }
}

/// Uses the vault once, so that it can make normal offers.
async fn use_once(wallet: &mut TestWallet, to: Bytes32) -> anyhow::Result<()> {
    send(wallet, to, 1).await
}

async fn send(wallet: &mut TestWallet, to: Bytes32, amount: u64) -> anyhow::Result<()> {
    let coin_spends = wallet
        .wallet
        .send_xch(vec![(to, amount)], 0, Vec::new(), None)
        .await?;
    transact_for_vault(wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(wallet).await
}

/// Saves an offer the way that making one does, which locks its coins.
pub async fn save(
    wallet: &TestWallet,
    offer: &SpendBundle,
    status: OfferStatus,
) -> anyhow::Result<Bytes32> {
    let mut ctx = SpendContext::new();
    let parsed = Offer::from_spend_bundle(&mut ctx, offer)?;
    let mut coin_ids = Vec::new();

    for spend in parsed.cancellable_coin_spends()? {
        if !wallet.wallet.is_vault_coin(spend.coin).await? {
            coin_ids.push(spend.coin.coin_id());
        }
    }

    let offer_id = offer.name();
    let mut tx = wallet.wallet.db.tx().await?;

    tx.insert_offer(OfferRow {
        offer_id,
        encoded_offer: encode_offer(offer)?,
        expiration_height: None,
        expiration_timestamp: None,
        fee: 0,
        status,
        inserted_timestamp: 0,
    })
    .await?;

    for coin_id in coin_ids {
        assert!(tx.is_known_coin(coin_id).await?);
        tx.insert_offered_coin(offer_id, coin_id).await?;
    }

    tx.commit().await?;
    Ok(offer_id)
}

/// Makes an offer of XCH for a CAT that spends the vault itself, and saves it.
async fn make_normal(
    wallet: &TestWallet,
    xch: u64,
    asset_id: Bytes32,
) -> anyhow::Result<(SpendBundle, Bytes32)> {
    let offer = wallet
        .wallet
        .make_offer(
            Offered {
                xch,
                ..Default::default()
            },
            requested_cat(asset_id, 100),
            Some(now() + 1000),
        )
        .await?;
    let offer = sign_for_vault(wallet, offer.coin_spends, &[key(1).sk]).await?;
    let offer_id = save(wallet, &offer, OfferStatus::Active).await?;
    Ok((offer, offer_id))
}

/// Takes an offer with a wallet that isn't a vault, and returns the whole transaction.
pub async fn take(taker: &TestWallet, offer: &SpendBundle) -> anyhow::Result<SpendBundle> {
    let TakenOffer {
        offer,
        spend_bundle,
    } = taker.wallet.take_offer(offer.clone(), 0).await?;
    let spend_bundle = taker
        .wallet
        .sign_transaction(spend_bundle, &taker.agg_sig, taker.master_sk.clone(), false)
        .await?;
    Ok(offer.take(spend_bundle))
}

/// Submits a transaction without any wallet knowing about it, and returns whether it worked.
pub async fn is_accepted(test: &TestWallet, spend_bundle: SpendBundle) -> anyhow::Result<bool> {
    check_accepted(test, Bytes32::default(), &spend_bundle, Some(&spend_bundle)).await
}

/// Submits a transaction that spends the vault, which a node would first move to its newest coin.
async fn is_accepted_after_moving(
    test: &TestWallet,
    vault: &TestWallet,
    spend_bundle: SpendBundle,
) -> anyhow::Result<bool> {
    let moved = fast_forward(vault, spend_bundle.clone()).await.ok();
    let launcher_id = vault.wallet.launcher_id()?;
    check_accepted(test, launcher_id, &spend_bundle, moved.as_ref()).await
}

async fn check_accepted(
    test: &TestWallet,
    launcher_id: Bytes32,
    original: &SpendBundle,
    moved: Option<&SpendBundle>,
) -> anyhow::Result<bool> {
    let chain = snapshot(test).await?;
    let is_accepted = match moved {
        Some(moved) => Simulator::deserialize(&chain)?
            .new_transaction(moved.clone())
            .is_ok(),
        None => false,
    };
    let expected = if is_accepted {
        Expected::Accept
    } else {
        Expected::Reject
    };
    record(test, launcher_id, "taken", original, expected).await?;
    Ok(is_accepted)
}

/// Submits a taken offer of a vault, the way that a node would confirm it.
async fn submit(taker: &TestWallet, vault: &TestWallet, taken: SpendBundle) -> anyhow::Result<()> {
    assert!(is_accepted_after_moving(taker, vault, taken.clone()).await?);
    taker.push_bundle(fast_forward(vault, taken).await?).await
}

pub async fn status(wallet: &TestWallet, offer_id: Bytes32) -> anyhow::Result<OfferStatus> {
    Ok(wallet
        .wallet
        .db
        .offer(offer_id)
        .await?
        .expect("a saved offer")
        .status)
}

/// Waits until the offer has a status. Polling it doesn't depend on which events were seen before.
pub async fn wait_for_status(
    wallet: &TestWallet,
    offer_id: Bytes32,
    expected: OfferStatus,
) -> anyhow::Result<()> {
    let db = &wallet.wallet.db;
    wait_until(async || {
        let offer = db.offer(offer_id).await?;
        Ok(offer.is_some_and(|offer| offer.status == expected))
    })
    .await
}

/// Waits until something in the wallet's database is as expected. An offer can be known to be taken
/// before what was paid for it has synced.
pub async fn wait_until(expected: impl AsyncFn() -> anyhow::Result<bool>) -> anyhow::Result<()> {
    timeout(Duration::from_secs(30), async {
        while !expected().await? {
            sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
    .await?
}

pub async fn wait_for_cat(
    wallet: &TestWallet,
    asset_id: Bytes32,
    balance: u128,
) -> anyhow::Result<()> {
    let db = &wallet.wallet.db;
    wait_until(async || Ok(db.selectable_cat_balance(asset_id).await? == balance)).await
}

/// Opens a vault whose biggest coin was sent to it with a take-back that's over. It's the one that's picked automatically, and has two ways to be spent.
pub async fn open_with_take_back(
    alice: &mut TestWallet,
) -> anyhow::Result<(TestVault, TestWallet)> {
    let (vault, mut wallet) = open_vault(alice, &[100]).await?;
    let until = wallet.new_block_with_current_time().await? + 3;
    let coin_spends = alice
        .wallet
        .send_xch(vec![(wallet.puzzle_hash, 500)], 0, Vec::new(), Some(until))
        .await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(alice).await?;

    while wallet.new_block_with_current_time().await? <= until {
        sleep(Duration::from_millis(200)).await;
    }

    wait_for_balance(&mut wallet, 600).await?;
    Ok((vault, wallet))
}

async fn mode(wallet: &TestWallet) -> anyhow::Result<Option<VaultOfferMode>> {
    Ok(wallet.wallet.vault_status().await?.offer_mode())
}

#[test(tokio::test)]
async fn test_normal_offer_outlives_other_uses() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[500, 300]).await?;

    // Until it's been used, nodes wouldn't move the offer to a newer coin of the vault.
    assert_eq!(mode(&wallet).await?, Some(VaultOfferMode::NotUsedYet));
    assert!(wallet.wallet.reserves_offer_coins(Some(false)).await?);

    use_once(&mut wallet, alice.puzzle_hash).await?;
    assert_eq!(mode(&wallet).await?, Some(VaultOfferMode::Normal));
    assert!(!wallet.wallet.reserves_offer_coins(None).await?);
    assert!(wallet.wallet.reserves_offer_coins(Some(true)).await?);

    let (offer, offer_id) = make_normal(&wallet, 500, asset_id).await?;

    // What isn't offered can still be used, and that doesn't cancel the offer.
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 299);
    send(&mut wallet, alice.puzzle_hash, 100).await?;
    send(&mut wallet, alice.puzzle_hash, 100).await?;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(status(&wallet, offer_id).await?, OfferStatus::Active);

    let taken = take(&alice, &offer).await?;
    submit(&alice, &wallet, taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;
    wait_for_sync(&mut alice).await?;
    wait_for_cat(&wallet, asset_id, 100).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 99);
    assert_eq!(alice.wallet.db.selectable_cat_balance(asset_id).await?, 900);

    Ok(())
}

/// Splitting the coins uses the vault after the offer was made for its coin, so the offer has to
/// move along with it.
#[test(tokio::test)]
async fn test_normal_offer_with_split_coins() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[500]).await?;
    use_once(&mut wallet, alice.puzzle_hash).await?;

    let PreSplitOffer {
        offer,
        split_coin_spends,
    } = wallet
        .wallet
        .make_pre_split_offer(
            Offered {
                xch: 200,
                ..Default::default()
            },
            requested_cat(asset_id, 100),
            Some(now() + 1000),
            9,
        )
        .await?;
    let split_coin_spends = split_coin_spends.expect("coins to split");
    let offer = sign_for_vault(&wallet, offer.coin_spends, &[key(1).sk]).await?;

    // Nobody can take it before its coins exist.
    let taken = take(&alice, &offer).await?;
    assert!(!is_accepted_after_moving(&alice, &wallet, taken.clone()).await?);

    transact_for_vault(&wallet, split_coin_spends, &[key(1).sk]).await?;
    wait_for_balance(&mut wallet, 490).await?;
    let offer_id = save(&wallet, &offer, OfferStatus::Active).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 290);

    submit(&alice, &wallet, taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;
    wait_for_cat(&wallet, asset_id, 100).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 290);

    Ok(())
}

#[test(tokio::test)]
async fn test_cancel_normal_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[500, 300]).await?;
    use_once(&mut wallet, alice.puzzle_hash).await?;

    let (offer, offer_id) = make_normal(&wallet, 700, asset_id).await?;
    let taken = take(&alice, &offer).await?;

    // Any one of its coins is enough.
    let coin_spends = wallet.wallet.cancel_offer(offer, 0).await?;
    assert_eq!(coin_spends.len(), 2);
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Cancelled).await?;
    wait_for_balance(&mut wallet, 799).await?;
    assert!(!is_accepted_after_moving(&alice, &wallet, taken).await?);

    Ok(())
}

#[test(tokio::test)]
async fn test_changing_keys_ends_normal_offers() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[500]).await?;
    let vault = touch(&alice, &vault, 1).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    let (offer, offer_id) = make_normal(&wallet, 500, asset_id).await?;
    let taken = take(&alice, &offer).await?;

    change(&alice, &vault, 1, config(3, 2), true).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Cancelled).await?;
    assert!(!is_accepted_after_moving(&alice, &wallet, taken).await?);

    Ok(())
}

#[test(tokio::test)]
async fn test_recovery_only_pauses_normal_offers() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[500]).await?;
    let vault = touch(&alice, &vault, 1).await?;
    wait_for_vault(&mut wallet, &vault).await?;

    let (offer, offer_id) = make_normal(&wallet, 500, asset_id).await?;
    let taken = take(&alice, &offer).await?;

    let recovering = start(&alice, &vault, 2, config(3, 4)).await?;
    wait_for_vault(&mut wallet, &recovering).await?;
    assert_eq!(mode(&wallet).await?, None);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(status(&wallet, offer_id).await?, OfferStatus::Active);
    assert!(!is_accepted_after_moving(&alice, &wallet, taken.clone()).await?);

    // Stopping it and using the vault once brings the offer back.
    let stopped = change(&alice, &recovering, 1, config(1, 2), true).await?;
    let stopped = touch(&alice, &stopped, 1).await?;
    wait_for_vault(&mut wallet, &stopped).await?;
    assert_eq!(status(&wallet, offer_id).await?, OfferStatus::Active);
    submit(&alice, &wallet, taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;

    Ok(())
}

/// Using a vault with a coin-signed key for anything else cancels its normal offers.
#[test(tokio::test)]
async fn test_coin_signed_vault() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let coin_signed = VaultConfig {
        everyday: VaultSigners::single(VaultMember::Bls {
            public_key: key(1).pk,
            puzzle_signed: false,
        }),
        ..config(1, 2)
    };
    let vault = create(&alice, coin_signed, true).await?;
    let mut wallet = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_vault(&mut wallet, &vault).await?;
    fund(&mut wallet, &[500, 300]).await?;

    assert_eq!(mode(&wallet).await?, Some(VaultOfferMode::CoinSigned));
    assert!(wallet.wallet.reserves_offer_coins(None).await?);
    assert!(!wallet.wallet.reserves_offer_coins(Some(false)).await?);

    // Splitting the coins first would already do that.
    let error = wallet
        .wallet
        .make_pre_split_offer(
            Offered {
                xch: 100,
                ..Default::default()
            },
            requested_cat(asset_id, 100),
            Some(now() + 1000),
            0,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, WalletError::CannotSplitVaultOffer));

    let (offer, offer_id) = make_normal(&wallet, 500, asset_id).await?;
    let launcher_id = vault.launcher_id();
    let spend = PendingVaultSpend::find(launcher_id, &offer.coin_spends).expect("a vault spend");
    assert!(!spend.is_movable);

    let taken = take(&alice, &offer).await?;
    use_once(&mut wallet, alice.puzzle_hash).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Cancelled).await?;
    assert!(!is_accepted_after_moving(&alice, &wallet, taken).await?);

    // Another one can be taken as long as nothing else happens.
    let (offer, offer_id) = make_normal(&wallet, 500, asset_id).await?;
    let taken = take(&alice, &offer).await?;
    submit(&alice, &wallet, taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;

    Ok(())
}

#[test(tokio::test)]
async fn test_take_an_offer_with_a_vault() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[500, 100]).await?;

    let offer = alice
        .wallet
        .make_offer(
            Offered {
                cats: indexmap! { asset_id => 200 },
                ..Default::default()
            },
            Requested {
                xch: 550,
                ..Default::default()
            },
            None,
        )
        .await?;
    let offer = alice
        .wallet
        .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), false)
        .await?;

    let TakenOffer {
        offer,
        spend_bundle,
    } = wallet.wallet.take_offer(offer, 10).await?;
    let spend_bundle = sign_for_vault(&wallet, spend_bundle.coin_spends, &[key(1).sk]).await?;
    wallet.push_bundle(offer.take(spend_bundle)).await?;

    wait_for_sync(&mut wallet).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        200
    );
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 40);
    wait_for_balance(&mut alice, 550).await?;

    // It can't take its own, since that would spend the vault twice at once.
    let (offer, _) = make_normal(&wallet, 40, asset_id).await?;
    assert!(matches!(
        wallet.wallet.take_offer(offer, 0).await,
        Err(WalletError::OwnVaultOffer)
    ));

    Ok(())
}
