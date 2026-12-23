//! Coins whose memos say that they're something which only the wallet itself should decide.

use std::num::NonZeroU64;

use chia_wallet_sdk::{
    clvm_traits::{clvm_curried_args, clvm_quote},
    clvm_utils::CurriedProgram,
    driver::{
        OptionLauncher, OptionLauncherInfo, P2ConditionsOrSingleton,
        P2ConditionsOrSingletonVersion, PartialOfferAsset, PartialOfferInfo,
    },
    prelude::*,
    puzzles::{AUGMENTED_CONDITION, AUGMENTED_CONDITION_HASH},
    types::{
        MerkleTree,
        puzzles::{P2OneOfManyArgs, P2OneOfManySolution},
    },
};
use test_log::test;

use crate::{TestWallet, key, open_vault, push, wait_for_sync};

use super::{now, wait_until};

/// Anyone can make a coin that the vault could take back, but that they can also take back
/// themselves. So it isn't the vault's.
#[test(tokio::test)]
async fn test_coin_that_someone_else_reserved_isnt_counted() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;

    let payer = key(1000);
    let layer = StandardLayer::new(payer.pk);
    let mut ctx = SpendContext::new();

    let conditions =
        Conditions::<NodePtr>::new().create_coin(layer.tree_hash().into(), 5000, Memos::None);
    let quoted = ctx.alloc(&clvm_quote!(&conditions))?;
    let p2 = P2ConditionsOrSingleton::from_quoted_conditions_hash(
        vault.launcher_id(),
        0,
        ctx.tree_hash(quoted).into(),
        P2ConditionsOrSingletonVersion::FixedPuzzleMember,
    );
    let memos = ctx.memos(&(wallet.puzzle_hash, (&conditions, ())))?;
    let coin = alice
        .sim
        .lock()
        .await
        .new_coin(layer.tree_hash().into(), 5001);

    // The coin that's really sent shows when both have been synced.
    layer.spend(
        &mut ctx,
        coin,
        Conditions::new()
            .create_coin(p2.tree_hash().into(), 5000, memos)
            .create_coin(wallet.puzzle_hash, 1, Memos::None),
    )?;
    push(&alice, ctx.take(), &[payer.sk]).await?;

    let db = wallet.wallet.db.clone();
    wait_until(async || Ok(db.xch_balance().await? != 1000)).await?;
    wait_for_sync(&mut wallet).await?;
    assert_eq!(db.xch_balance().await?, 1001);
    assert!(db.vault_reserved_coins().await?.is_empty());

    Ok(())
}

/// The terms of a partial offer are only published for the maker, so somebody else's would let them
/// decide what the maker's funds are worth.
#[test(tokio::test)]
async fn test_terms_that_someone_else_published_arent_used() -> anyhow::Result<()> {
    let alice = TestWallet::new(1000).await?;
    let mut bob = alice.next(1000).await?;

    let info = PartialOfferInfo::from_amounts(
        PartialOfferAsset::Xch,
        PartialOfferAsset::Cat {
            asset_id: Bytes32::new([3; 32]),
            hidden_puzzle_hash: None,
        },
        alice.puzzle_hash,
        NonZeroU64::new(600).expect("nonzero"),
        NonZeroU64::new(1).expect("nonzero"),
    );

    let mut ctx = SpendContext::new();
    let memos = info.creation_memos(&mut ctx)?;
    let actions = [Action::send(Id::Xch, info.p2_puzzle_hash(), 600, memos)];
    let mut spends = bob
        .wallet
        .prepare_spends(&mut ctx, Vec::new(), &actions)
        .await?;
    let hint = info.alloc_hint(&mut ctx, None)?;
    let rest = ctx.alloc(&("partial_offer", (hint, ())))?;
    spends.conditions.required = Conditions::new().remark(rest);
    let deltas = spends.apply(&mut ctx, &actions)?;
    bob.wallet
        .complete_spends(&mut ctx, &deltas, spends)
        .await?;
    bob.transact(ctx.take()).await?;
    wait_for_sync(&mut bob).await?;

    let db = alice.wallet.db.clone();
    wait_until(async || Ok(db.partial_offers(None).await?.len() == 1)).await?;
    assert!(db.partial_offers(None).await?[0].info.is_none());
    assert_eq!(db.xch_balance().await?, 1000);

    Ok(())
}

/// Whoever makes an option writes the memos of the coin that it's for, which can't be a way to hide
/// the option from its owner.
#[test(tokio::test)]
async fn test_memos_cant_hide_an_option() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let mut bob = alice.next(1000).await?;
    let (coin_spends, asset_id) = bob.wallet.issue_cat(300, 0, None).await?;
    bob.transact(coin_spends).await?;
    wait_for_sync(&mut bob).await?;

    for is_partial_offer in [false, true] {
        let mut ctx = SpendContext::new();
        let parent = bob.wallet.db.selectable_xch_coins().await?[0];
        let public_key = bob
            .wallet
            .db
            .public_key(parent.puzzle_hash)
            .await?
            .expect("a key");
        let launcher = OptionLauncher::new(
            &mut ctx,
            parent.coin_id(),
            OptionLauncherInfo::new(
                bob.puzzle_hash,
                alice.puzzle_hash,
                now() + 10_000,
                100,
                OptionType::Xch { amount: 5 },
            ),
            1,
        )?;
        let option_id = launcher.launcher().coin().coin_id();
        let p2_puzzle_hash = launcher.p2_puzzle_hash();

        let memos = if is_partial_offer {
            PartialOfferInfo::from_amounts(
                PartialOfferAsset::Cat {
                    asset_id,
                    hidden_puzzle_hash: None,
                },
                PartialOfferAsset::Xch,
                bob.puzzle_hash,
                NonZeroU64::new(100).expect("nonzero"),
                NonZeroU64::new(1).expect("nonzero"),
            )
            .creation_memos(&mut ctx)?
        } else {
            let conditions = Conditions::<NodePtr>::new().reserve_fee(1);
            ctx.memos(&(Bytes32::new([9; 32]), (&conditions, ())))?
        };

        let outputs = bob
            .wallet
            .spend(
                &mut ctx,
                Vec::new(),
                &[Action::send(
                    Id::Existing(asset_id),
                    p2_puzzle_hash,
                    100,
                    memos,
                )],
            )
            .await?;
        let underlying = outputs.cats[&Id::Existing(asset_id)]
            .iter()
            .find(|cat| cat.info.p2_puzzle_hash == p2_puzzle_hash)
            .expect("the underlying coin")
            .coin;
        bob.transact(ctx.take()).await?;
        wait_for_sync(&mut bob).await?;

        let (mint, _) = launcher
            .with_underlying(underlying.coin_id())
            .mint(&mut ctx)?;
        StandardLayer::new(public_key).spend(
            &mut ctx,
            parent,
            mint.create_coin(bob.puzzle_hash, parent.amount - 1, Memos::None),
        )?;
        bob.transact(ctx.take()).await?;
        wait_for_sync(&mut bob).await?;

        let db = alice.wallet.db.clone();
        wait_until(async || Ok(db.option(option_id).await?.is_some())).await?;
    }

    Ok(())
}

/// Anyone can make a coin whose spend looks like one that Sage reads, but isn't. What comes from it
/// still has to be synced, or it would keep other coins from being synced as well.
#[test(tokio::test)]
async fn test_coins_from_a_malformed_spend_are_synced() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(0).await?;

    let mut ctx = SpendContext::new();
    let forged = Conditions::<NodePtr>::new().reserve_fee(1);
    let memos = ctx.memos(&(alice.puzzle_hash, (&forged, ())))?;
    let conditions = Conditions::new().create_coin(Bytes32::new([7; 32]), 100, memos);
    let inner_puzzle = ctx.alloc(&clvm_quote!(&conditions))?;
    let program = ctx.puzzle(AUGMENTED_CONDITION_HASH.into(), &AUGMENTED_CONDITION)?;
    let remark = ctx.alloc(&Condition::<NodePtr>::remark(NodePtr::NIL))?;

    // One more argument than usual takes the place of the inner solution.
    let path = ctx.alloc(&CurriedProgram {
        program,
        args: clvm_curried_args!(remark, inner_puzzle, ()),
    })?;
    let path_hash: Bytes32 = ctx.tree_hash(path).into();
    let tree = MerkleTree::new(&[path_hash]);
    let puzzle = ctx.curry(P2OneOfManyArgs {
        merkle_root: tree.root(),
    })?;
    let inner_solution = ctx.alloc(&[NodePtr::NIL])?;
    let solution = ctx.alloc(&P2OneOfManySolution::new(
        tree.proof(path_hash).expect("it's in the tree"),
        path,
        inner_solution,
    ))?;

    let puzzle_hash = ctx.tree_hash(puzzle).into();
    let coin = alice.sim.lock().await.new_coin(puzzle_hash, 100);
    ctx.spend(coin, Spend::new(puzzle, solution))?;
    push(&alice, ctx.take(), &[]).await?;

    // It isn't this wallet's, so it's removed once it has been synced.
    alice.wait_for_puzzles().await;
    let mut tx = alice.wallet.db.read_tx().await?;
    let coin = Coin::new(coin.coin_id(), Bytes32::new([7; 32]), 100);
    assert!(!tx.is_known_coin(coin.coin_id()).await?);

    Ok(())
}
