//! Everything besides XCH that a vault can have, and what can still be taken back.

use std::{slice, time::Duration};

use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    driver::{Clawback as ClawbackV1, MetadataUpdate},
    prelude::*,
    test::sign_transaction,
};
use sage_database::{AssetFilter, CoinFilterMode, CoinSortMode};
use test_log::test;
use tokio::time::sleep;

use crate::{
    TestWallet, WalletNftMint, WalletOptionMint, key, open_vault, transact_for_vault,
    wait_for_balance, wait_for_sync,
};

pub(super) async fn transact(
    wallet: &mut TestWallet,
    coin_spends: Vec<CoinSpend>,
) -> anyhow::Result<()> {
    transact_for_vault(wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(wallet).await
}

/// The address that an NFT is at.
pub(super) async fn owner(test: &TestWallet, nft_id: Bytes32) -> anyhow::Result<Bytes32> {
    let nft = test.wallet.db.nft(nft_id).await?.expect("an NFT");
    Ok(nft.info.p2_puzzle_hash)
}

/// Waits until a block is later than the timestamp.
pub(super) async fn wait_until(test: &TestWallet, timestamp: u64) -> anyhow::Result<()> {
    while test.new_block_with_current_time().await? <= timestamp {
        sleep(Duration::from_millis(200)).await;
    }

    Ok(())
}

#[test(tokio::test)]
async fn test_tokens() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (coin_spends, asset_id) = wallet.wallet.issue_cat(500, 10, None).await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        500
    );
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 490);

    let coin_spends = wallet
        .wallet
        .send_cat(
            asset_id,
            vec![(alice.puzzle_hash, 200)],
            10,
            true,
            Vec::new(),
            None,
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;
    wait_for_sync(&mut alice).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        300
    );
    assert_eq!(alice.wallet.db.selectable_cat_balance(asset_id).await?, 200);

    let coin_spends = alice
        .wallet
        .send_cat(
            asset_id,
            vec![(wallet.puzzle_hash, 200)],
            0,
            true,
            Vec::new(),
            None,
        )
        .await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(&mut alice).await?;

    while wallet.wallet.db.selectable_cat_balance(asset_id).await? != 500 {
        wallet.consume_until(|_| true).await;
    }

    let coins = wallet.wallet.db.selectable_cat_coins(asset_id).await?;
    assert_eq!(coins.len(), 2);
    let coin_ids = coins.iter().map(|cat| cat.coin.coin_id()).collect();
    let coin_spends = wallet.wallet.combine(coin_ids, 10).await?;
    transact(&mut wallet, coin_spends).await?;
    let coins = wallet.wallet.db.selectable_cat_coins(asset_id).await?;
    assert_eq!(coins.len(), 1);

    Ok(())
}

#[test(tokio::test)]
async fn test_revocable_token() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let hidden_puzzle_hash = wallet.puzzle_hash;
    let (coin_spends, asset_id) = wallet
        .wallet
        .issue_cat_with_hidden_puzzle_hash(500, 0, None, Some(hidden_puzzle_hash))
        .await?;
    transact(&mut wallet, coin_spends).await?;

    let coin_spends = wallet
        .wallet
        .send_cat(
            asset_id,
            vec![(alice.puzzle_hash, 200)],
            0,
            true,
            Vec::new(),
            None,
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        300
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_dids_and_nfts() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (coin_spends, did) = wallet.wallet.create_did(10).await?;
    let did_id = did.info.launcher_id;
    transact(&mut wallet, coin_spends).await?;

    // DIDs made by some other wallets have settings that apps don't expect.
    let coin_spends = wallet.wallet.normalize_dids(vec![did_id], 0).await?;
    transact(&mut wallet, coin_spends).await?;

    let mint = WalletNftMint {
        metadata: NftMetadata {
            data_uris: vec!["https://example.com/a.png".to_string()],
            data_hash: Some(Bytes32::new([1; 32])),
            ..Default::default()
        },
        p2_puzzle_hash: None,
        royalty_puzzle_hash: None,
        royalty_basis_points: 300,
    };
    let (coin_spends, nfts) = wallet
        .wallet
        .bulk_mint_nfts(10, did_id, vec![mint.clone(), mint])
        .await?;
    transact(&mut wallet, coin_spends).await?;
    let [first, second] = [0, 1].map(|index| nfts[index].info.launcher_id);

    let coin_spends = wallet
        .wallet
        .add_nft_uri(
            first,
            0,
            MetadataUpdate {
                kind: chia_wallet_sdk::driver::UriKind::Data,
                uri: "https://example.com/b.png".to_string(),
            },
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;

    for did_id in [None, Some(did_id)] {
        let coin_spends = wallet
            .wallet
            .assign_nfts(vec![first, second], did_id, 0)
            .await?;
        transact(&mut wallet, coin_spends).await?;
    }

    // One leaves, and the other can be taken back for a while.
    let coin_spends = wallet
        .wallet
        .transfer_nfts(vec![first], alice.puzzle_hash, 10, None)
        .await?;
    transact(&mut wallet, coin_spends).await?;

    let now = wallet.new_block_with_current_time().await?;
    let coin_spends = wallet
        .wallet
        .transfer_nfts(vec![second], alice.puzzle_hash, 0, Some(now + 1000))
        .await?;
    transact(&mut wallet, coin_spends).await?;

    wait_for_sync(&mut alice).await?;
    assert_eq!(owner(&alice, first).await?, alice.puzzle_hash);
    assert_ne!(owner(&wallet, second).await?, wallet.puzzle_hash);

    let coin_spends = wallet
        .wallet
        .transfer_nfts(vec![second], wallet.puzzle_hash, 0, None)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(owner(&wallet, second).await?, wallet.puzzle_hash);

    let coin_spends = wallet
        .wallet
        .transfer_dids(vec![did_id], alice.puzzle_hash, 10, None)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    wait_for_sync(&mut alice).await?;
    assert!(alice.wallet.db.did(did_id).await?.is_some());

    Ok(())
}

#[test(tokio::test)]
async fn test_options() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (coin_spends, asset_id) = wallet.wallet.issue_cat(300, 0, None).await?;
    transact(&mut wallet, coin_spends).await?;

    let now = wallet.new_block_with_current_time().await?;
    let mut mint = WalletOptionMint {
        expiration_seconds: now + 1000,
        underlying_type: OptionType::Cat {
            asset_id,
            amount: 100,
        },
        strike_type: OptionType::Xch { amount: 50 },
    };

    // It's paid for with the strike asset, which goes back to the vault that made it.
    let (coin_spends, option) = wallet.wallet.mint_option(mint, 10).await?;
    transact(&mut wallet, coin_spends).await?;
    let option_id = option.info.launcher_id;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        200
    );
    let coin_spends = wallet
        .wallet
        .transfer_options(vec![option_id], wallet.puzzle_hash, 0, None)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet.wallet.exercise_options(vec![option_id], 10).await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        300
    );

    let (coin_spends, option) = wallet.wallet.mint_option(mint, 0).await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet
        .wallet
        .cancel_options(vec![option.info.launcher_id], 0)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        300
    );

    // Once it expires, what was locked up in it can be spent again.
    mint.expiration_seconds = wallet.new_block_with_current_time().await? + 3;
    let (coin_spends, option) = wallet.wallet.mint_option(mint, 0).await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet
        .wallet
        .transfer_options(vec![option.info.launcher_id], alice.puzzle_hash, 0, None)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    wait_until(&wallet, mint.expiration_seconds).await?;

    let coin_spends = wallet
        .wallet
        .send_cat(
            asset_id,
            vec![(alice.puzzle_hash, 300)],
            0,
            true,
            Vec::new(),
            None,
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;
    wait_for_sync(&mut alice).await?;
    assert_eq!(alice.wallet.db.selectable_cat_balance(asset_id).await?, 300);

    Ok(())
}

#[test(tokio::test)]
async fn test_take_back() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let (coin_spends, asset_id) = wallet.wallet.issue_cat(500, 0, None).await?;
    transact(&mut wallet, coin_spends).await?;

    let until = wallet.new_block_with_current_time().await? + 1000;
    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 100)], 0, Vec::new(), Some(until))
        .await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet
        .wallet
        .send_cat(
            asset_id,
            vec![(alice.puzzle_hash, 100)],
            0,
            true,
            Vec::new(),
            Some(until),
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 400);
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        400
    );

    for asset_id in [None, Some(asset_id)] {
        let (coins, _) = wallet
            .wallet
            .db
            .coin_records(
                asset_id.map_or(AssetFilter::Id(Bytes32::default()), AssetFilter::Id),
                10,
                0,
                CoinSortMode::Amount,
                false,
                CoinFilterMode::Clawback,
            )
            .await?;
        assert_eq!(coins.len(), 1);
        let coin_spends = wallet
            .wallet
            .combine(vec![coins[0].coin.coin_id()], 0)
            .await?;
        transact(&mut wallet, coin_spends).await?;
    }

    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 500);
    assert_eq!(
        wallet.wallet.db.selectable_cat_balance(asset_id).await?,
        500
    );

    Ok(())
}

/// What's sent to a vault, but could be taken back until now.
#[test(tokio::test)]
async fn test_receive_take_backs() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[100]).await?;

    let until = wallet.new_block_with_current_time().await? + 3;

    for amount in [300, 200] {
        let coin_spends = alice
            .wallet
            .send_xch(
                vec![(wallet.puzzle_hash, amount)],
                0,
                Vec::new(),
                Some(until),
            )
            .await?;
        alice.transact(coin_spends).await?;
        wait_for_sync(&mut alice).await?;
    }

    wait_until(&wallet, until).await?;
    wait_for_balance(&mut wallet, 600).await?;

    // One of them is spent directly, and the other goes to the vault's own address first.
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let id = |amount: u64| {
        coins
            .iter()
            .find(|coin| coin.amount == amount)
            .expect("a coin")
            .coin_id()
    };
    let coin_spends = wallet.wallet.finalize_clawback(vec![id(200)], 10).await?;
    transact(&mut wallet, coin_spends).await?;
    wait_for_balance(&mut wallet, 590).await?;

    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 580)], 10, Vec::new(), None)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(wallet.wallet.db.selectable_xch_balance().await?, 0);

    Ok(())
}

/// Sage doesn't make these, but other wallets do. They need the receiver to claim them.
#[test(tokio::test)]
async fn test_claim_old_take_back() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[100]).await?;

    let payer = key(1000);
    let layer = StandardLayer::new(payer.pk);
    let clawback = ClawbackV1::new(1, layer.tree_hash().into(), wallet.puzzle_hash);
    let mut coin_ids = Vec::new();

    for amount in [300, 200] {
        let coin = wallet
            .sim
            .lock()
            .await
            .new_coin(layer.tree_hash().into(), amount);

        let mut ctx = SpendContext::new();
        let hint = ctx.hint(wallet.puzzle_hash)?;
        let remark = clawback.get_remark_condition(&mut ctx)?;
        let conditions = Conditions::new()
            .create_coin(clawback.tree_hash().into(), amount, hint)
            .with(remark);
        layer.spend(&mut ctx, coin, conditions)?;

        let coin_spends = ctx.take();
        let signature = sign_transaction(&coin_spends, slice::from_ref(&payer.sk))?;
        wallet
            .push_bundle(SpendBundle::new(coin_spends, signature))
            .await?;
        wait_for_sync(&mut wallet).await?;
        coin_ids.push(Coin::new(coin.coin_id(), clawback.tree_hash().into(), amount).coin_id());
    }

    let created = wallet.new_block_with_current_time().await?;
    wait_until(&wallet, created + 1).await?;

    for (coin_id, fee, balance) in [(coin_ids[0], 0, 400), (coin_ids[1], 10, 590)] {
        let coin_spends = wallet.wallet.claim_clawback(vec![coin_id], fee).await?;
        transact(&mut wallet, coin_spends).await?;
        wait_for_balance(&mut wallet, balance).await?;
    }

    Ok(())
}
