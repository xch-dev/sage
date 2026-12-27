//! Coins that can be spent in more than one way, and which way the vault used.

use std::time::Duration;

use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    driver::{OptionType, PartialOfferAsset, PartialOfferBundle},
    prelude::*,
};
use indexmap::indexmap;
use test_log::test;
use tokio::time::sleep;

use crate::{
    ChildKind, Offered, PartialOfferRequest, PreSplitOffer, Requested, WalletNftMint,
    WalletOptionMint, key, open_vault, sign_for_vault, transact_for_vault, wait_for_balance,
    wait_for_sync,
};

use super::{
    TestWallet, issue, make_normal, now, open_with_take_back, requested_cat, submit, take,
    wait_for_cat, wait_until,
};

fn xch(amount: u64) -> Offered {
    Offered {
        xch: amount,
        ..Default::default()
    }
}

/// Sets coins aside for an offer.
async fn reserve(
    wallet: &mut TestWallet,
    offered: Offered,
    asset_id: Bytes32,
) -> anyhow::Result<(SpendBundle, Vec<CoinSpend>)> {
    let PreSplitOffer {
        offer,
        split_coin_spends,
    } = wallet
        .wallet
        .make_reserved_offer(
            offered,
            requested_cat(asset_id, 100),
            None,
            0,
            &wallet.agg_sig,
        )
        .await?;
    let split = split_coin_spends.expect("reserved coins");
    transact_for_vault(wallet, split.clone(), &[key(1).sk]).await?;
    wait_for_sync(wallet).await?;
    Ok((offer, split))
}

/// The coins are still the vault's own if they were made by one that somebody could've taken back.
#[test(tokio::test)]
async fn test_reserve_after_a_take_back_is_over() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_with_take_back(&mut alice).await?;

    let (offer, _) = reserve(&mut wallet, xch(450), asset_id).await?;
    let mut other = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_sync(&mut other).await?;

    for test in [&wallet, &other] {
        let db = &test.wallet.db;
        wait_until(async || Ok(db.vault_reserved_coins().await?.len() == 1)).await?;
        assert!(!test.wallet.cancel_offer(offer.clone(), 0).await?.is_empty());
    }

    let coin_spends = wallet.wallet.cancel_offer(offer, 0).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_balance(&mut wallet, 600).await?;

    Ok(())
}

/// The offer is for the coin that's on chain, rather than the one that it goes through.
#[test(tokio::test)]
async fn test_normal_offer_after_a_take_back_is_over() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_with_take_back(&mut alice).await?;

    let (offer, _) = make_normal(&wallet, 450, asset_id).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 100);
    wallet
        .wallet
        .ensure_insists_on_new(&offer.coin_spends, &[])
        .await?;
    let cancel = wallet.wallet.cancel_offer(offer.clone(), 0).await?;
    assert!(!cancel.is_empty());

    let taken = take(&alice, &offer).await?;
    submit(&alice, &wallet, taken).await?;
    wait_for_balance(&mut wallet, 150).await?;
    wait_for_cat(&wallet, asset_id, 100).await?;

    Ok(())
}

#[test(tokio::test)]
async fn test_partial_offer_after_a_take_back_is_over() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_with_take_back(&mut alice).await?;

    let made = wallet
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id: None,
            offered_amount: 450,
            requested_asset: PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash: None,
            },
            requested_amount: 200,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: None,
            fee: 0,
            selected_coin_ids: Vec::new(),
        })
        .await?;
    let coin_id = made.partial_offer.coin.coin_id();
    transact_for_vault(&wallet, made.coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;

    // Neither of them saved it, so they only know what's on chain.
    let mut other = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_sync(&mut other).await?;

    for test in [&wallet, &other] {
        let db = &test.wallet.db;
        wait_until(async || {
            let offer = db.partial_offer(coin_id).await?;
            Ok(offer.is_some_and(|offer| offer.info.is_some()))
        })
        .await?;
        test.wallet
            .cancel_offers(Vec::new(), vec![coin_id], 0, Vec::new())
            .await?;
    }

    Ok(())
}

/// The same goes for what comes back from an option that wasn't exercised in time.
#[test(tokio::test)]
async fn test_reserve_after_an_option_expired() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_, mut wallet) = open_vault(&alice, &[600]).await?;
    let expires_at = wallet.new_block_with_current_time().await? + 5;

    let (coin_spends, _) = wallet
        .wallet
        .mint_option(
            WalletOptionMint {
                expiration_seconds: expires_at,
                underlying_type: OptionType::Xch { amount: 500 },
                strike_type: OptionType::Cat {
                    asset_id,
                    amount: 100,
                },
            },
            0,
        )
        .await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;

    while wallet.new_block_with_current_time().await? <= expires_at {
        sleep(Duration::from_millis(200)).await;
    }

    let db = &wallet.wallet.db;
    wait_until(async || Ok(db.selectable_xch_balance().await? >= 500)).await?;
    reserve(&mut wallet, xch(450), asset_id).await?;

    let db = &wallet.wallet.db;
    wait_until(async || Ok(db.vault_reserved_coins().await?.len() == 1)).await?;

    Ok(())
}

/// A handle pays whoever has its NFT, but what's sent to a reserved coin can't be found again.
#[test(tokio::test)]
async fn test_reserved_nft_isnt_paid() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];

    let (coin_spends, did) = wallet.wallet.create_did(0).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;
    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: None,
        royalty_basis_points: 0,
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
    let (_, split) = reserve(&mut wallet, offered, asset_id).await?;
    let coin_id = wallet.wallet.db.vault_reserved_coins().await?[0].coin_id;

    // This is how a handle's NFT is looked up.
    let mut kinds = Vec::new();
    for spend in split {
        kinds.extend(ChildKind::parse_children(
            spend.coin,
            &spend.puzzle_reveal,
            &spend.solution,
        )?);
    }
    let kind = kinds
        .into_iter()
        .find_map(|(coin, kind)| (coin.coin_id() == coin_id).then_some(kind));
    assert!(matches!(kind, Some(ChildKind::VaultReserved { .. })));

    Ok(())
}

/// Coins that are already on their way back are left out when the rest is taken back. If that was
/// only signed, and may never be submitted, it can't get in the way of cancelling the offer.
#[test(tokio::test)]
async fn test_cancel_while_taking_back() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];

    let (coin_spends, own) = wallet.wallet.issue_cat(500, 0, None).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    let offered = Offered {
        xch: 200,
        cats: indexmap! { own => 100 },
        ..Default::default()
    };
    let (offer, _) = reserve(&mut wallet, offered, asset_id).await?;

    let reserved = wallet.wallet.db.vault_reserved_coins().await?;
    let [first, second] = reserved.as_slice() else {
        panic!("expected two coins");
    };
    let coin_spends = wallet
        .wallet
        .take_back_reserved_coins(vec![first.coin_id], 0)
        .await?;
    let bundle = sign_for_vault(&wallet, coin_spends, &keys).await?;
    let db = &wallet.wallet.db;

    for is_submitted in [false, true] {
        wallet.wallet.hold_signed_transaction(&bundle).await?;

        if is_submitted {
            let transactions = db.vault_transactions().await?;
            let mut transaction = transactions.last().expect("it's held").clone();
            transaction.is_submitted = true;
            let mut tx = db.tx().await?;
            tx.insert_vault_transaction(&transaction).await?;
            tx.commit().await?;
        }

        let coin_ids: Vec<_> = wallet
            .wallet
            .cancel_offer(offer.clone(), 0)
            .await?
            .iter()
            .map(|spend| spend.coin.coin_id())
            .collect();
        assert_eq!(coin_ids.contains(&first.coin_id), !is_submitted);
        assert!(coin_ids.contains(&second.coin_id));
    }

    Ok(())
}

/// The coin that's for sale can insist on a fee itself, which comes from what the vault pays.
#[test(tokio::test)]
async fn test_fill_a_partial_offer_with_a_fee_after_a_take_back_is_over() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let asset_id = issue(&mut alice).await?;
    let made = alice
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id: Some(asset_id),
            offered_amount: 100,
            requested_asset: PartialOfferAsset::Xch,
            requested_amount: 200,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: Some(3),
            fee: 0,
            selected_coin_ids: Vec::new(),
        })
        .await?;
    alice.transact(made.coin_spends).await?;
    wait_for_sync(&mut alice).await?;
    let (_vault, wallet) = open_with_take_back(&mut alice).await?;

    let bundle = PartialOfferBundle::from_coin(made.partial_offer);
    let taken = wallet.wallet.take_partial_offer(&bundle, 100, 5).await?;
    let coin_spends = taken.offer.take(taken.spend_bundle).coin_spends;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_cat(&wallet, asset_id, 50).await?;

    Ok(())
}

/// Signs an offer from a wallet that isn't a vault.
async fn offer_from(
    alice: &TestWallet,
    offered: Offered,
    requested: Requested,
) -> anyhow::Result<SpendBundle> {
    let offer = alice.wallet.make_offer(offered, requested, None).await?;
    Ok(alice
        .wallet
        .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), false)
        .await?)
}

/// The payment is for the coin on chain rather than the one that replaces it, so it can't be mistaken
/// for one that fills the vault's own partial offer.
#[test(tokio::test)]
async fn test_take_offer_next_to_partial_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(3000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_with_take_back(&mut alice).await?;
    let own = wallet
        .wallet
        .db
        .selectable_xch_coins()
        .await?
        .into_iter()
        .find(|coin| coin.amount == 100)
        .expect("the vault's own coin");

    let made = wallet
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id: None,
            offered_amount: 50,
            requested_asset: PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash: None,
            },
            requested_amount: 100,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: None,
            fee: 0,
            selected_coin_ids: vec![own.coin_id()],
        })
        .await?;
    wallet.wallet.save_partial_offer(made.partial_offer).await?;
    transact_for_vault(&wallet, made.coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;

    let offered = Offered {
        cats: indexmap! { asset_id => 100 },
        ..Default::default()
    };
    let requested = Requested {
        xch: 400,
        ..Default::default()
    };
    let offer = offer_from(&alice, offered, requested).await?;
    let taken = wallet.wallet.take_offer(offer, 0).await?;
    let coin_spends = taken.spend_bundle.coin_spends;
    wallet
        .wallet
        .ensure_insists_on_new(&coin_spends, &[])
        .await?;
    let spend_bundle = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wallet.push_bundle(taken.offer.take(spend_bundle)).await?;
    wait_for_cat(&wallet, asset_id, 100).await?;

    Ok(())
}

/// Tokens can pay for an offer no matter how they were sent to the vault.
#[test(tokio::test)]
async fn test_pay_with_tokens_after_a_take_back_is_over() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(3000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let until = wallet.new_block_with_current_time().await? + 3;
    let coin_spends = alice
        .wallet
        .send_cat(
            asset_id,
            vec![(wallet.puzzle_hash, 100)],
            0,
            true,
            Vec::new(),
            Some(until),
        )
        .await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(&mut alice).await?;

    while wallet.new_block_with_current_time().await? <= until {
        sleep(Duration::from_millis(200)).await;
    }
    wait_for_cat(&wallet, asset_id, 100).await?;

    let offer = offer_from(&alice, xch(200), requested_cat(asset_id, 40)).await?;
    let taken = wallet.wallet.take_offer(offer, 0).await?;
    let coin_spends = taken.spend_bundle.coin_spends;
    let spend_bundle = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wallet.push_bundle(taken.offer.take(spend_bundle)).await?;
    wait_for_balance(&mut wallet, 1200).await?;
    wait_for_cat(&wallet, asset_id, 60).await?;

    Ok(())
}

/// An option can be used while it can still be taken back, whether the vault pays for what's in it or
/// gets out what it put there.
#[test(tokio::test)]
async fn test_use_options_while_taking_them_back() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[300, 5000]).await?;
    let keys = [key(1).sk];
    let (coin_spends, asset_id) = wallet.wallet.issue_cat(500, 0, None).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;
    let balance = wallet.wallet.db.selectable_xch_balance().await?;

    for strike_type in [
        OptionType::Xch { amount: 50 },
        OptionType::Cat {
            asset_id,
            amount: 50,
        },
    ] {
        for is_cancelled in [false, true] {
            let mint = WalletOptionMint {
                expiration_seconds: now() + 5000,
                underlying_type: OptionType::Xch { amount: 100 },
                strike_type,
            };
            let (coin_spends, option) = wallet.wallet.mint_option(mint, 0).await?;
            let option_ids = vec![option.info.launcher_id];
            transact_for_vault(&wallet, coin_spends, &keys).await?;
            wait_for_sync(&mut wallet).await?;

            let until = wallet.new_block_with_current_time().await? + 2000;
            let coin_spends = wallet
                .wallet
                .transfer_options(option_ids.clone(), alice.puzzle_hash, 0, Some(until))
                .await?;
            transact_for_vault(&wallet, coin_spends, &keys).await?;
            wait_for_sync(&mut wallet).await?;

            let coin_spends = if is_cancelled {
                wallet.wallet.cancel_options(option_ids, 0).await?
            } else {
                wallet.wallet.exercise_options(option_ids, 0).await?
            };
            transact_for_vault(&wallet, coin_spends, &keys).await?;
            wait_for_sync(&mut wallet).await?;

            // The vault pays itself, so it ends up with what it started with.
            assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, balance);
            assert_eq!(
                wallet.wallet.db.selectable_cat_balance(asset_id).await?,
                500
            );
        }
    }

    Ok(())
}
