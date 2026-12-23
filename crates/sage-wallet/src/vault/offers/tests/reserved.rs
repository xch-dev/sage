//! Offers of coins that the vault has set aside for them.

use chia_wallet_sdk::{chia::puzzle_types::nft::NftMetadata, driver::Vault, prelude::*};
use indexmap::indexmap;
use sage_database::OfferStatus;
use test_log::test;

use crate::{
    Offered, PreSplitOffer, Requested, TestVault, TestWallet, WalletError, WalletNftMint,
    WalletOptionMint, change, config, key, open_vault, push, start, transact_for_vault,
    vault_p2_puzzle_hash, wait_for_balance, wait_for_sync, wait_for_vault,
};

use super::{
    is_accepted, issue, now, requested_cat, save, status, take, wait_for_cat, wait_for_status,
    wait_until,
};

/// Makes and saves a reserved offer, and waits until it can be taken.
async fn make(
    wallet: &mut TestWallet,
    offered: Offered,
    requested: Requested,
    expires_at: Option<u64>,
) -> anyhow::Result<(SpendBundle, Bytes32)> {
    let PreSplitOffer {
        offer,
        split_coin_spends,
    } = wallet
        .wallet
        .make_reserved_offer(offered, requested, expires_at, 5, &wallet.agg_sig)
        .await?;

    transact_for_vault(
        wallet,
        split_coin_spends.expect("reserved coins"),
        &[key(1).sk],
    )
    .await?;
    let offer_id = save(wallet, &offer, OfferStatus::Pending).await?;
    wait_for_status(wallet, offer_id, OfferStatus::Active).await?;
    wait_for_sync(wallet).await?;
    Ok((offer, offer_id))
}

fn xch(amount: u64) -> Offered {
    Offered {
        xch: amount,
        ..Default::default()
    }
}

/// An NFT with a royalty of 10%.
fn mint(royalty_puzzle_hash: Bytes32) -> WalletNftMint {
    WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: Some(royalty_puzzle_hash),
        royalty_basis_points: 1000,
    }
}

/// Opens the same vault on a device that doesn't know anything about it yet.
async fn reopen(test: &TestWallet, vault: &TestVault) -> anyhow::Result<TestWallet> {
    let mut wallet = test.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_sync(&mut wallet).await?;
    Ok(wallet)
}

#[test(tokio::test)]
async fn test_reserved_offers_are_separate() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    // They're the same, other than which coins they use.
    let request = requested_cat(asset_id, 100);
    let (first, first_id) =
        make(&mut wallet, xch(300), request.clone(), Some(now() + 1000)).await?;
    let (second, second_id) = make(&mut wallet, xch(300), request, None).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 390);
    assert_eq!(wallet.wallet.db.xch_balance().await?, 990);
    assert_eq!(wallet.wallet.db.vault_reserved_coins().await?.len(), 2);

    // Taking both with a single payment doesn't work.
    let taken = take(&alice, &first).await?;
    let mut ctx = SpendContext::new();
    let parsed = Offer::from_spend_bundle(&mut ctx, &second)?;
    let mut both = taken.clone();
    both.coin_spends
        .extend(parsed.spend_bundle().coin_spends.clone());
    both.aggregated_signature += &parsed.spend_bundle().aggregated_signature;
    assert!(!is_accepted(&alice, both).await?);

    assert!(is_accepted(&alice, taken.clone()).await?);
    alice.push_bundle(taken).await?;
    wait_for_status(&wallet, first_id, OfferStatus::Completed).await?;
    assert_eq!(status(&wallet, second_id).await?, OfferStatus::Active);
    wait_for_sync(&mut alice).await?;
    wait_for_cat(&wallet, asset_id, 100).await?;

    // The other one can be taken back.
    let taken = take(&alice, &second).await?;
    let coin_spends = wallet.wallet.cancel_offer(second, 10).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_status(&wallet, second_id, OfferStatus::Cancelled).await?;
    wait_for_balance(&mut wallet, 680).await?;
    assert!(!is_accepted(&alice, taken).await?);

    Ok(())
}

/// What's in the memos isn't enough to take the offer.
#[test(tokio::test)]
async fn test_reserved_offer_needs_its_signature() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (offer, _) = make(&mut wallet, xch(300), requested_cat(asset_id, 100), None).await?;
    let unsigned = SpendBundle::new(offer.coin_spends.clone(), Signature::default());
    let taken = take(&alice, &unsigned).await?;
    assert!(!is_accepted(&alice, taken).await?);

    let taken = take(&alice, &offer).await?;
    assert!(is_accepted(&alice, taken).await?);

    Ok(())
}

#[test(tokio::test)]
async fn test_reserved_offer_outlives_key_changes() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (offer, offer_id) = make(&mut wallet, xch(300), requested_cat(asset_id, 100), None).await?;
    let history = wallet.wallet.vault_status().await?.history;
    let vault = TestVault {
        vault: Vault::new(
            history.current().expect("a vault").coin,
            history.current_proof().expect("a proof"),
            vault.vault.info,
        ),
        layout: vault.layout,
    };

    let changed = change(&alice, &vault, 1, config(3, 2), true).await?;
    wait_for_vault(&mut wallet, &changed).await?;
    let recovering = start(&alice, &changed, 2, config(5, 6)).await?;
    wait_for_vault(&mut wallet, &recovering).await?;
    assert_eq!(status(&wallet, offer_id).await?, OfferStatus::Active);

    let taken = take(&alice, &offer).await?;
    assert!(is_accepted(&alice, taken.clone()).await?);
    alice.push_bundle(taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;

    Ok(())
}

/// XCH and a token at once, along with a fee and the royalties of what's requested.
#[test(tokio::test)]
async fn test_reserve_several_assets() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (coin_spends, asset_id) = wallet.wallet.issue_cat(500, 0, None).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;

    let (coin_spends, did) = alice.wallet.create_did(0).await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(&mut alice).await?;

    // Both have the same royalty, so they're paid the same.
    let mints = vec![mint(alice.puzzle_hash); 2];
    let (coin_spends, nfts) = alice
        .wallet
        .bulk_mint_nfts(0, did.info.launcher_id, mints)
        .await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(&mut alice).await?;

    let mut requested = Requested::default();

    for nft in &nfts {
        let info = alice
            .wallet
            .db
            .offer_nft_info(nft.info.launcher_id)
            .await?
            .expect("a known NFT");
        requested.nfts.insert(nft.info.launcher_id, info);
    }

    let offered = Offered {
        xch: 200,
        cats: indexmap! { asset_id => 100 },
        fee: 7,
        ..Default::default()
    };
    let (offer, offer_id) = make(&mut wallet, offered.clone(), requested.clone(), None).await?;

    // That's without 5 for the fee to reserve them, 200, royalties of 20, and a fee of 7.
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 268);
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        390
    );

    // All of it comes back if it's cancelled, since nothing else would ever use it.
    let coin_spends = wallet.wallet.cancel_offer(offer, 0).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Cancelled).await?;
    wait_for_balance(&mut wallet, 495).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        500
    );
    assert!(wallet.wallet.db.vault_reserved_coins().await?.is_empty());

    let (offer, offer_id) = make(&mut wallet, offered, requested, None).await?;
    let taken = take(&alice, &offer).await?;
    assert!(is_accepted(&alice, taken.clone()).await?);
    alice.push_bundle(taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;

    for nft in &nfts {
        let db = &wallet.wallet.db;
        wait_until(async || {
            let nft = db.nft(nft.info.launcher_id).await?;
            Ok(nft.is_some_and(|nft| nft.info.p2_puzzle_hash == wallet.puzzle_hash))
        })
        .await?;
    }

    Ok(())
}

#[test(tokio::test)]
async fn test_reserve_nfts_and_options() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(2000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];

    let (coin_spends, did) = wallet.wallet.create_did(0).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    let (coin_spends, nfts) = wallet
        .wallet
        .bulk_mint_nfts(0, did.info.launcher_id, vec![mint(alice.puzzle_hash)])
        .await?;
    let nft_id = nfts[0].info.launcher_id;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    let (coin_spends, option) = wallet
        .wallet
        .mint_option(
            WalletOptionMint {
                expiration_seconds: now() + 10_000,
                underlying_type: OptionType::Xch { amount: 100 },
                strike_type: OptionType::Xch { amount: 50 },
            },
            0,
        )
        .await?;
    let option_id = option.info.launcher_id;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    let offered = Offered {
        nfts: vec![nft_id],
        options: vec![option_id],
        ..Default::default()
    };
    let request = requested_cat(asset_id, 100);
    make(&mut wallet, offered.clone(), request.clone(), None).await?;

    // Another device finds them, and can take them back without knowing about the offer.
    let mut other = reopen(&alice, &vault).await?;
    let reserved = other.wallet.db.vault_reserved_coins().await?;
    assert_eq!(reserved.len(), 2);
    assert!(reserved.iter().all(|coin| coin.offer_id.is_none()));
    let coin_ids = reserved.iter().map(|coin| coin.coin_id).collect();
    let coin_spends = other.wallet.take_back_reserved_coins(coin_ids, 0).await?;
    transact_for_vault(&other, coin_spends, &keys).await?;
    wait_for_sync(&mut other).await?;
    assert!(other.wallet.db.vault_reserved_coins().await?.is_empty());
    let nft = other.wallet.db.nft(nft_id).await?.expect("an NFT");
    assert_eq!(nft.info.p2_puzzle_hash, wallet.puzzle_hash);

    while !wallet.wallet.db.vault_reserved_coins().await?.is_empty() {
        wallet.consume_until(|_| true).await;
    }
    wait_for_sync(&mut wallet).await?;

    let (offer, offer_id) = make(&mut wallet, offered, request, None).await?;
    let taken = take(&alice, &offer).await?;
    assert!(is_accepted(&alice, taken.clone()).await?);
    alice.push_bundle(taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;
    wait_for_sync(&mut alice).await?;
    wait_for_sync(&mut wallet).await?;
    assert!(alice.wallet.db.nft(nft_id).await?.is_some());
    assert!(alice.wallet.db.option(option_id).await?.is_some());
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        100
    );

    // The buyer paid 100 to the vault, and the royalty of 10% to the creator, who they are too.
    assert_eq!(alice.wallet.db.selectable_cat_balance(asset_id).await?, 900);

    Ok(())
}

/// As if the offer was lost along with the device that it was made on.
#[test(tokio::test)]
async fn test_find_reserved_coins_again() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let request = requested_cat(asset_id, 100);
    make(&mut wallet, xch(300), request, Some(now() + 1000)).await?;

    let mut other = reopen(&alice, &vault).await?;
    assert_eq!(other.wallet.db.xch_balance().await?, 995);
    assert_eq!(other.wallet.db.selectable_xch_balance().await?, 695);

    let [reserved] = other.wallet.db.vault_reserved_coins().await?[..] else {
        panic!("expected one reserved coin");
    };
    assert_eq!(reserved.amount, 300);
    assert!(matches!(
        other
            .wallet
            .take_back_reserved_coins(vec![Bytes32::default()], 0)
            .await,
        Err(WalletError::MissingCoin(_))
    ));

    let coin_spends = other
        .wallet
        .take_back_reserved_coins(vec![reserved.coin_id], 5)
        .await?;
    transact_for_vault(&other, coin_spends, &[key(1).sk]).await?;
    wait_for_balance(&mut other, 990).await
}

/// Anyone can say that a coin is reserved by the vault.
#[test(tokio::test)]
async fn test_forged_reserved_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let payer = key(1000);
    let layer = StandardLayer::new(payer.pk);
    let mut ctx = SpendContext::new();
    let conditions =
        Conditions::<NodePtr>::new().create_coin(Bytes32::new([1; 32]), 50, Memos::None);
    let memos = ctx.memos(&(wallet.puzzle_hash, (&conditions, ())))?;
    let coin = alice
        .sim
        .lock()
        .await
        .new_coin(layer.tree_hash().into(), 150);

    // One is somebody else's, and the other is really the vault's, just not reserved.
    let address = vault_p2_puzzle_hash(vault.launcher_id(), 1);
    layer.spend(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(Bytes32::new([2; 32]), 50, memos)
            .create_coin(address, 100, memos),
    )?;
    push(&alice, ctx.take(), &[payer.sk]).await?;
    wait_for_balance(&mut wallet, 1100).await?;
    assert_eq!(wallet.wallet.db.xch_balance().await?, 1100);
    assert!(wallet.wallet.db.vault_reserved_coins().await?.is_empty());

    let other = reopen(&alice, &vault).await?;
    assert_eq!(other.wallet.db.xch_balance().await?, 1100);
    assert!(other.wallet.db.vault_reserved_coins().await?.is_empty());

    Ok(())
}
