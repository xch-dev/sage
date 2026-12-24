//! Coins that the vault can spend, but that somebody else can spend as well.

use std::slice;

use chia_wallet_sdk::{
    chia::puzzle_types::nft::NftMetadata,
    driver::{CatSpend, ClawbackV2},
    prelude::*,
    test::sign_transaction,
};
use sage_database::{AssetFilter, CoinFilterMode, CoinSortMode};
use test_log::test;

use crate::{
    TestWallet, VAULT_MESSAGE_MODE, WalletNftMint, WalletOptionMint, key, open_vault,
    run_conditions, sign_for_vault, wait_for_balance,
};

use super::assets::{owner, transact, wait_until};

/// Spends a coin that the vault wanted to take back the way that its receiver can, with what the
/// vault approved for it.
async fn spend_as_receiver(
    wallet: &TestWallet,
    bundle: &SpendBundle,
    coin_id: Bytes32,
    receiver: &SecretKey,
    until: u64,
) -> anyhow::Result<SpendBundle> {
    let spend = bundle
        .coin_spends
        .iter()
        .find(|spend| spend.coin.coin_id() == coin_id)
        .expect("a spend");
    let coin = spend.coin;
    let message = run_conditions(&spend.puzzle_reveal, &spend.solution)?
        .into_iter()
        .find_map(Condition::into_receive_message)
        .expect("a message")
        .message;
    let status = wallet.wallet.vault_status().await?;
    let vault = status.history.current().expect("a vault").coin;

    let mut ctx = SpendContext::new();
    let layer = StandardLayer::new(receiver.public_key());
    let receiver_hash: Bytes32 = layer.tree_hash().into();
    let conditions = Conditions::new()
        .receive_message(
            VAULT_MESSAGE_MODE,
            message,
            vec![ctx.alloc(&vault.puzzle_hash)?],
        )
        .create_coin(receiver_hash, coin.amount, ctx.hint(receiver_hash)?);
    let inner_spend = layer.spend_with_conditions(&mut ctx, conditions)?;
    let cat = wallet.wallet.db.cat_coin(coin_id).await?;
    let spend = ClawbackV2::new(
        wallet.puzzle_hash,
        receiver_hash,
        until,
        coin.amount,
        cat.is_some(),
    )
    .receiver_spend(&mut ctx, inner_spend)?;

    if let Some(cat) = cat {
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;
    } else {
        ctx.spend(coin, spend)?;
    }

    let replacement = ctx.take();
    let signature = sign_transaction(&replacement, slice::from_ref(receiver))?;

    let mut coin_spends = bundle.coin_spends.clone();
    coin_spends.retain(|spend| spend.coin.coin_id() != coin_id);
    coin_spends.extend(replacement);

    Ok(SpendBundle::new(
        coin_spends,
        &bundle.aggregated_signature + &signature,
    ))
}

/// Everything else in the transaction needs the coins to go to the vault.
#[test(tokio::test)]
async fn test_take_back_along_with_other_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let receiver = key(50);
    let receiver_hash = StandardLayer::new(receiver.pk).tree_hash().into();

    let (coin_spends, asset_id) = wallet.wallet.issue_cat(500, 0, None).await?;
    transact(&mut wallet, coin_spends).await?;

    let until = wallet.new_block_with_current_time().await? + 600;
    let coin_spends = wallet
        .wallet
        .send_xch(vec![(receiver_hash, 100)], 0, Vec::new(), Some(until))
        .await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet
        .wallet
        .send_cat(
            asset_id,
            vec![(receiver_hash, 100)],
            0,
            true,
            Vec::new(),
            Some(until),
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;

    let mut shared = Vec::new();

    for asset_id in [Bytes32::default(), asset_id] {
        let (coins, _) = wallet
            .wallet
            .db
            .coin_records(
                AssetFilter::Id(asset_id),
                10,
                0,
                CoinSortMode::Amount,
                false,
                CoinFilterMode::Clawback,
            )
            .await?;
        shared.extend(coins.iter().map(|row| row.coin.coin_id()));
    }
    assert_eq!(shared.len(), 2);

    let own_xch = wallet.wallet.db.selectable_xch_coins().await?;
    let own_cats = wallet.wallet.db.selectable_cat_coins(asset_id).await?;
    let own = [own_xch[0].coin_id(), own_cats[0].coin.coin_id()];
    let mut bundles = Vec::new();

    // The shared coin comes first, so it would be what everything else is up to.
    for (shared, own) in shared.into_iter().zip(own) {
        let coin_spends = wallet.wallet.combine(vec![shared, own], 10).await?;
        let bundle = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
        bundles.push((shared, bundle));
    }

    wallet.sim.lock().await.set_next_timestamp(until + 1)?;

    for (coin_id, bundle) in bundles {
        let changed = spend_as_receiver(&wallet, &bundle, coin_id, &receiver.sk, until).await?;
        let result = wallet.sim.lock().await.new_transaction(changed);
        assert_eq!(
            result.expect_err("the coin is gone").to_string(),
            "Validation error: UnknownUnspent"
        );
    }

    Ok(())
}

/// Every kind of asset can be used right away once it can't be taken back anymore.
#[test(tokio::test)]
async fn test_use_assets_that_could_be_taken_back() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let address = wallet.puzzle_hash;

    let (coin_spends, did) = wallet.wallet.create_did(0).await?;
    let did_id = did.info.launcher_id;
    transact(&mut wallet, coin_spends).await?;

    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: None,
        royalty_basis_points: 0,
    };
    let (coin_spends, nfts) = wallet.wallet.bulk_mint_nfts(0, did_id, vec![mint]).await?;
    let nft_id = nfts[0].info.launcher_id;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet.wallet.assign_nfts(vec![nft_id], None, 0).await?;
    transact(&mut wallet, coin_spends).await?;

    let now = wallet.new_block_with_current_time().await?;
    let (coin_spends, option) = wallet
        .wallet
        .mint_option(
            WalletOptionMint {
                expiration_seconds: now + 1000,
                underlying_type: OptionType::Xch { amount: 100 },
                strike_type: OptionType::Xch { amount: 50 },
            },
            0,
        )
        .await?;
    let option_id = option.info.launcher_id;
    transact(&mut wallet, coin_spends).await?;

    let until = wallet.new_block_with_current_time().await? + 8;
    let coin_spends = wallet
        .wallet
        .transfer_dids(vec![did_id], address, 0, Some(until))
        .await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet
        .wallet
        .transfer_nfts(vec![nft_id], address, 0, Some(until))
        .await?;
    transact(&mut wallet, coin_spends).await?;
    let coin_spends = wallet
        .wallet
        .transfer_options(vec![option_id], address, 0, Some(until))
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_ne!(owner(&wallet, nft_id).await?, address);

    wait_until(&wallet, until).await?;

    let coin_spends = wallet
        .wallet
        .assign_nfts(vec![nft_id], Some(did_id), 10)
        .await?;
    transact(&mut wallet, coin_spends).await?;
    assert_eq!(owner(&wallet, nft_id).await?, address);
    let nft = wallet.wallet.db.nft(nft_id).await?.expect("an NFT");
    assert_eq!(nft.info.current_owner, Some(did_id));

    let coin_spends = wallet.wallet.exercise_options(vec![option_id], 10).await?;
    transact(&mut wallet, coin_spends).await?;
    wait_for_balance(&mut wallet, 978).await?;

    Ok(())
}

/// Sends everything that the vault has to itself, in a way that can be taken back for a moment.
async fn send_to_itself(wallet: &mut TestWallet) -> anyhow::Result<()> {
    let balance = wallet.wallet.db.selectable_xch_balance().await?;
    let until = wallet.new_block_with_current_time().await? + 3;
    let coin_spends = wallet
        .wallet
        .send_xch(
            vec![(wallet.puzzle_hash, balance.try_into()?)],
            0,
            Vec::new(),
            Some(until),
        )
        .await?;
    transact(wallet, coin_spends).await?;
    wait_until(wallet, until).await?;
    wait_for_balance(wallet, balance).await
}

/// What's minted is worth more than its launcher, which comes from the same coins.
#[test(tokio::test)]
async fn test_mint_with_a_coin_that_could_be_taken_back() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    send_to_itself(&mut wallet).await?;
    let (coin_spends, did) = wallet.wallet.create_did(0).await?;
    transact(&mut wallet, coin_spends).await?;

    send_to_itself(&mut wallet).await?;
    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: None,
        royalty_basis_points: 0,
    };
    let (coin_spends, _) = wallet
        .wallet
        .bulk_mint_nfts(10, did.info.launcher_id, vec![mint.clone(), mint])
        .await?;
    transact(&mut wallet, coin_spends).await?;

    send_to_itself(&mut wallet).await?;
    let (coin_spends, _) = wallet.wallet.issue_cat(100, 10, None).await?;
    transact(&mut wallet, coin_spends).await?;

    send_to_itself(&mut wallet).await?;
    let now = wallet.new_block_with_current_time().await?;
    let (coin_spends, _) = wallet
        .wallet
        .mint_option(
            WalletOptionMint {
                expiration_seconds: now + 1000,
                underlying_type: OptionType::Xch { amount: 100 },
                strike_type: OptionType::Xch { amount: 50 },
            },
            0,
        )
        .await?;
    transact(&mut wallet, coin_spends).await?;
    wait_for_balance(&mut wallet, 1000 - 1 - 12 - 110 - 101).await?;

    Ok(())
}
