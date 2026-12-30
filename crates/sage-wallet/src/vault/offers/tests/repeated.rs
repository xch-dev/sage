//! One payment that several offers or transactions could count on, if they were in the same block.

use chia_wallet_sdk::{
    chia::puzzle_types::{
        cat::CatSolution,
        nft::NftMetadata,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::{FromClvm, ToClvm, clvm_list, clvm_quote},
    clvmr::{Allocator, NodePtr, serde::node_to_bytes},
    driver::{
        CatInfo, CatLayer, CatSpend, OptionType, P2Singleton, PartialOfferAsset, PartialOfferInfo,
        encode_offer,
    },
    prelude::*,
    puzzles::{NFT_METADATA_UPDATER_DEFAULT_HASH, SETTLEMENT_PAYMENT_HASH},
    types::{payment_assertion, tree_hash_notarized_payment},
};
use indexmap::indexmap;
use sage_database::{
    DeserializePrimitive, NftOfferInfo, OfferRow, OfferStatus, P2Puzzle, PartialOfferFillRow,
};
use test_log::test;

use crate::{
    Offered, PartialOfferRequest, PreSplitOffer, Requested, TestVault, TestWallet,
    VAULT_FINAL_BLOCKS, VAULT_MESSAGE_MODE, VaultSafetyError, VaultSpender, WalletError,
    WalletNftMint, WalletOptionMint, is_placeholder_spend, key, open_vault, pay_through_settlement,
    sign_for_vault, spend_custody_side, spend_vault_coin, transact_for_vault, vault_p2_puzzle_hash,
    wait_for_sync,
};

use super::{issue, make_normal, now, requested_cat, save, take, wait_for_cat, wait_for_status};

const CREATOR: Bytes32 = Bytes32::new([44; 32]);
const MERCHANT: Bytes32 = Bytes32::new([8; 32]);

/// The assertion of what an offer asks for, and the placeholder that says what it is.
fn requested_payment(offer: &SpendBundle) -> anyhow::Result<(AssertPuzzleAnnouncement, CoinSpend)> {
    let spend = offer
        .coin_spends
        .iter()
        .find(|spend| is_placeholder_spend(spend))
        .expect("a requested payment")
        .clone();
    let mut allocator = Allocator::new();
    let solution = spend.solution.to_clvm(&mut allocator)?;
    let solution = SettlementPaymentsSolution::<NodePtr>::from_clvm(&allocator, solution)?;
    let hash = tree_hash_notarized_payment(&allocator, &solution.notarized_payments[0]);
    let assertion = payment_assertion(spend.coin.puzzle_hash, hash);
    Ok((assertion, spend))
}

/// A trade of the vault's biggest coin for a payment.
async fn trade(
    vault: &TestVault,
    wallet: &TestWallet,
    assertion: AssertPuzzleAnnouncement,
) -> anyhow::Result<Vec<CoinSpend>> {
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let coin = coins
        .into_iter()
        .max_by_key(|coin| coin.amount)
        .expect("a coin");
    let mut ctx = SpendContext::new();
    let conditions = Conditions::new()
        .create_coin(SETTLEMENT_PAYMENT_HASH.into(), coin.amount, Memos::None)
        .with(assertion);
    spend_vault_coin(&mut ctx, vault, coin, conditions, now() + 600)?;
    Ok(ctx.take())
}

/// Mints an NFT with royalties for the vault.
async fn mint_nft(wallet: &mut TestWallet) -> anyhow::Result<Bytes32> {
    let keys = [key(1).sk];
    let (coin_spends, did) = wallet.wallet.create_did(0).await?;
    transact_for_vault(wallet, coin_spends, &keys).await?;
    wait_for_sync(wallet).await?;
    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: None,
        royalty_puzzle_hash: Some(CREATOR),
        royalty_basis_points: 1000,
    };
    let (coin_spends, nfts) = wallet
        .wallet
        .bulk_mint_nfts(0, did.info.launcher_id, vec![mint])
        .await?;
    transact_for_vault(wallet, coin_spends, &keys).await?;
    wait_for_sync(wallet).await?;
    Ok(nfts[0].info.launcher_id)
}

async fn is_repeated(wallet: &TestWallet, coin_spends: &[CoinSpend]) -> anyhow::Result<bool> {
    match wallet.wallet.ensure_insists_on_new(coin_spends, &[]).await {
        Ok(()) => Ok(false),
        Err(WalletError::VaultSafety(VaultSafetyError::RepeatedPayment)) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

#[test(tokio::test)]
async fn test_payment_of_a_normal_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, wallet) = open_vault(&alice, &[300, 1000]).await?;
    let (offer, _) = make_normal(&wallet, 300, asset_id).await?;

    let (assertion, payment) = requested_payment(&offer)?;
    let mut coin_spends = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &coin_spends).await?);
    coin_spends.push(payment);
    assert!(is_repeated(&wallet, &coin_spends).await?);

    // Making the same offer again is fine, since it needs the same coin.
    assert!(!is_repeated(&wallet, &offer.coin_spends).await?);

    // So is another offer for the same thing.
    make_normal(&wallet, 700, asset_id).await?;
    Ok(())
}

#[test(tokio::test)]
async fn test_payment_of_a_reserved_offer() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[300, 1000]).await?;
    let PreSplitOffer {
        offer,
        split_coin_spends,
    } = wallet
        .wallet
        .make_reserved_offer(
            Offered {
                xch: 300,
                ..Default::default()
            },
            requested_cat(asset_id, 100),
            None,
            0,
            &wallet.agg_sig,
        )
        .await?;
    let split = split_coin_spends.expect("reserved coins");
    let split = sign_for_vault(&wallet, split, &[key(1).sk]).await?;
    let (assertion, _) = requested_payment(&offer)?;

    // The coins count as soon as they're signed for, which leaves another coin for this.
    wallet.wallet.hold_signed_transaction(&split).await?;
    let repeated = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &repeated).await?);

    wallet.push_bundle(split).await?;
    wait_for_sync(&mut wallet).await?;
    super::wait_until(async || Ok(wallet.wallet.db.vault_reserved_coins().await?.len() == 1))
        .await?;

    // Neither the offer nor what made its coins has to be there.
    let db = &wallet.wallet.db;
    let mut tx = db.tx().await?;
    for transaction in db.vault_transactions().await? {
        tx.delete_vault_transaction(transaction.hash).await?;
    }
    tx.commit().await?;
    let repeated = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &repeated).await?);

    let offer_id = save(&wallet, &offer, OfferStatus::Active).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Active).await?;
    assert!(is_repeated(&wallet, &repeated).await?);

    // Somebody could add what's missing, and another coin, before the user imports it again.
    let mut taken = take(&alice, &offer).await?;
    let other_coin_spends = repeated
        .iter()
        .filter(|spend| spend.coin.amount == 1000)
        .cloned();
    taken.coin_spends.extend(other_coin_spends);
    let mut tx = wallet.wallet.db.tx().await?;
    tx.insert_offer(OfferRow {
        offer_id: taken.name(),
        encoded_offer: encode_offer(&taken)?,
        expiration_height: None,
        expiration_timestamp: None,
        fee: 0,
        status: OfferStatus::Active,
        inserted_timestamp: now() + 1000,
    })
    .await?;
    tx.commit().await?;
    assert!(is_repeated(&wallet, &repeated).await?);
    Ok(())
}

/// Whoever fills it decides how much, so it can be for any amount.
#[test(tokio::test)]
async fn test_payment_of_a_partial_offer() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let (coin_spends, asset_id) = wallet.wallet.issue_cat(400, 0, None).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    let vault = vault.child(vault.layout.clone());

    let made = wallet
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id: Some(asset_id),
            offered_amount: 400,
            requested_asset: PartialOfferAsset::Xch,
            requested_amount: 200,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: None,
            fee: 0,
            selected_coin_ids: Vec::new(),
        })
        .await?;
    let partial_offer = made.partial_offer;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let pay = |nonce| {
        let maker = partial_offer.info.maker_puzzle_hash;
        let payment = NotarizedPayment::new(nonce, vec![Payment::new(maker, 77, Memos::None)]);
        pay_through_settlement(&vault, coins[0], &payment, now() + 600)
    };
    let repeated = pay(partial_offer.coin.parent_coin_info)?;
    // Filling it partially makes another coin, which can be filled in the same block.
    let repeated_later = pay(partial_offer.coin.coin_id())?;
    let own = pay(Offer::nonce(vec![coins[0].coin_id()]))?;
    assert!(!is_repeated(&wallet, &repeated).await?);

    // It could also be made after something else was signed.
    let signed = sign_for_vault(&wallet, repeated.clone(), &[key(1).sk]).await?;
    wallet.wallet.hold_signed_transaction(&signed).await?;
    assert!(is_repeated(&wallet, &made.coin_spends).await?);
    let mut tx = wallet.wallet.db.tx().await?;
    tx.delete_vault_transaction(signed.name()).await?;
    tx.commit().await?;

    wallet.wallet.save_partial_offer(partial_offer).await?;
    transact_for_vault(&wallet, made.coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    assert!(is_repeated(&wallet, &repeated).await?);
    assert!(is_repeated(&wallet, &repeated_later).await?);
    assert!(!is_repeated(&wallet, &own).await?);

    // A reorg can undo that it was filled, until it's final.
    let db = &wallet.wallet.db;
    let offer = &db.partial_offers(None).await?[0];
    let height = 1_000_000;
    let mut tx = db.tx().await?;
    let fill = PartialOfferFillRow {
        coin_id: offer.offer_id,
        requested_amount: 200,
        offered_amount: 400,
        height,
        timestamp: None,
    };
    tx.insert_height(height).await?;
    tx.insert_partial_offer_fill(offer.offer_id, fill).await?;
    tx.set_partial_offer_coin(offer.offer_id, None, None, OfferStatus::Completed)
        .await?;
    for transaction in db.vault_transactions().await? {
        tx.delete_vault_transaction(transaction.hash).await?;
    }
    tx.commit().await?;

    for (blocks, expected) in [(VAULT_FINAL_BLOCKS - 1, true), (VAULT_FINAL_BLOCKS, false)] {
        db.insert_block(height + blocks, Bytes32::default(), None, true)
            .await?;
        assert_eq!(is_repeated(&wallet, &repeated).await?, expected);
    }

    Ok(())
}

/// Offers and partial offers for the same thing don't get in each other's way, no matter which is
/// first, and neither do offers of others.
#[test(tokio::test)]
async fn test_partial_offer_next_to_other_trades() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let keys = [key(1).sk];
    let offered = Offered {
        xch: 300,
        ..Default::default()
    };

    let PreSplitOffer {
        offer,
        split_coin_spends,
    } = wallet
        .wallet
        .make_reserved_offer(
            offered.clone(),
            requested_cat(asset_id, 100),
            None,
            0,
            &wallet.agg_sig,
        )
        .await?;
    let split = split_coin_spends.expect("reserved coins");
    transact_for_vault(&wallet, split, &keys).await?;
    let offer_id = save(&wallet, &offer, OfferStatus::Pending).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Active).await?;
    wait_for_sync(&mut wallet).await?;

    let made = wallet
        .wallet
        .make_partial_offer(PartialOfferRequest {
            offered_asset_id: None,
            offered_amount: 300,
            requested_asset: PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash: None,
            },
            requested_amount: 100,
            min_requested_amount: Some(10),
            expires_at: Some(now() + 1000),
            required_fee: None,
            fee: 0,
            selected_coin_ids: Vec::new(),
        })
        .await?;
    assert!(!is_repeated(&wallet, &made.coin_spends).await?);
    wallet.wallet.save_partial_offer(made.partial_offer).await?;
    transact_for_vault(&wallet, made.coin_spends, &keys).await?;
    wait_for_sync(&mut wallet).await?;

    let again = wallet
        .wallet
        .make_offer(offered, requested_cat(asset_id, 100), Some(now() + 600))
        .await?;
    assert!(!is_repeated(&wallet, &again.coin_spends).await?);

    // Alice sells the same token.
    let offered = Offered {
        cats: indexmap! { asset_id => 100 },
        ..Default::default()
    };
    let requested = Requested {
        xch: 100,
        ..Default::default()
    };
    let offer = alice.wallet.make_offer(offered, requested, None).await?;
    let offer = alice
        .wallet
        .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
        .await?;
    let taken = wallet.wallet.take_offer(offer, 0).await?.spend_bundle;
    assert!(!is_repeated(&wallet, &taken.coin_spends).await?);

    let settlement = taken
        .coin_spends
        .iter()
        .find(|spend| {
            spend.coin.amount == 100
                && spend.coin.puzzle_hash
                    == PartialOfferAsset::Cat {
                        asset_id,
                        hidden_puzzle_hash: None,
                    }
                    .puzzle_hash(SETTLEMENT_PAYMENT_HASH.into())
        })
        .expect("a settlement coin")
        .clone();

    // Other apps use the ID of the settlement coin as the nonce. That's fine as well, but only because
    // it's clear that it belongs to a coin that isn't the partial offer's.
    let mut allocator = Allocator::new();
    let solution = settlement.solution.to_clvm(&mut allocator)?;
    let solution =
        CatSolution::<SettlementPaymentsSolution<NodePtr>>::from_clvm(&allocator, solution)?;
    let payment = &solution.inner_puzzle_solution.notarized_payments[0];
    let renamed = NotarizedPayment::new(settlement.coin.coin_id(), payment.payments.clone());
    let assertion = |payment| {
        let hash = tree_hash_notarized_payment(&allocator, payment);
        payment_assertion(settlement.coin.puzzle_hash, hash).announcement_id
    };
    let changes = [
        (payment.nonce, renamed.nonce),
        (assertion(payment), assertion(&renamed)),
    ];

    let mut replaced = taken.coin_spends;
    for spend in &mut replaced {
        let mut solution = hex::encode(&spend.solution);
        for (from, to) in &changes {
            solution = solution.replace(&hex::encode(from), &hex::encode(to));
        }
        spend.solution = hex::decode(solution)?.into();
    }
    assert!(!is_repeated(&wallet, &replaced).await?);
    for spend in &mut replaced {
        if spend.coin == settlement.coin {
            spend.coin.amount = 101;
        }
    }
    assert!(is_repeated(&wallet, &replaced).await?);
    Ok(())
}

/// A single transaction can also do several things that one payment would be enough for.
#[test(tokio::test)]
async fn test_partial_offers_that_share_a_payment() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let asset_id = Bytes32::new([3; 32]);
    let requested_asset = PartialOfferAsset::Cat {
        asset_id,
        hidden_puzzle_hash: None,
    };

    // They're all made from the first coin, by address and amount.
    let offers = |offers: &[(Bytes32, u64)]| -> anyhow::Result<Vec<CoinSpend>> {
        let mut ctx = SpendContext::new();
        let mut conditions = Conditions::new();

        for &(maker_puzzle_hash, amount) in offers {
            let info = PartialOfferInfo::from_amounts(
                PartialOfferAsset::Xch,
                requested_asset,
                maker_puzzle_hash,
                amount.try_into()?,
                20.try_into()?,
            );
            let memos = info.creation_memos(&mut ctx)?;
            conditions = conditions.create_coin(info.p2_puzzle_hash(), amount, memos);
        }

        spend_vault_coin(&mut ctx, &vault, coins[0], conditions, now() + 600)?;
        Ok(ctx.take())
    };

    let other = vault_p2_puzzle_hash(vault.launcher_id(), 1);
    assert!(!is_repeated(&wallet, &offers(&[(wallet.puzzle_hash, 400)])?).await?);
    assert!(
        !is_repeated(
            &wallet,
            &offers(&[(wallet.puzzle_hash, 400), (other, 401)])?
        )
        .await?
    );
    assert!(
        is_repeated(
            &wallet,
            &offers(&[(wallet.puzzle_hash, 400), (wallet.puzzle_hash, 401)])?
        )
        .await?
    );

    // Or it asks for the payment itself.
    let payment = NotarizedPayment::new(
        coins[0].coin_id(),
        vec![Payment::new(wallet.puzzle_hash, 20, Memos::None)],
    );
    let mut ctx = SpendContext::new();
    let settlement = requested_asset.puzzle_hash(SETTLEMENT_PAYMENT_HASH.into());
    let assertion = payment_assertion(settlement, tree_hash_notarized_payment(&ctx, &payment));
    let shown = CoinSpend::new(
        Coin::new(Bytes32::default(), settlement, 0),
        Program::from(vec![1]),
        ctx.serialize(&SettlementPaymentsSolution::new(vec![payment]))?,
    );
    let mut coin_spends = offers(&[(wallet.puzzle_hash, 400)])?;
    coin_spends.push(shown);
    assert!(!is_repeated(&wallet, &coin_spends).await?);

    let helper = ctx.alloc(&clvm_quote!(Conditions::new().with(assertion)))?;
    let helper_coin = Coin::new(coins[0].coin_id(), ctx.tree_hash(helper).into(), 0);
    let info = PartialOfferInfo::from_amounts(
        PartialOfferAsset::Xch,
        requested_asset,
        wallet.puzzle_hash,
        400.try_into()?,
        20.try_into()?,
    );
    let memos = info.creation_memos(&mut ctx)?;
    let conditions = Conditions::new()
        .create_coin(info.p2_puzzle_hash(), 400, memos)
        .create_coin(helper_coin.puzzle_hash, 0, Memos::None)
        .assert_concurrent_spend(helper_coin.coin_id());
    spend_vault_coin(&mut ctx, &vault, coins[0], conditions, now() + 600)?;
    ctx.spend(helper_coin, Spend::new(helper, NodePtr::NIL))?;
    let mut with_payment = ctx.take();
    with_payment.push(coin_spends.pop().expect("the payment"));
    assert!(is_repeated(&wallet, &with_payment).await?);
    Ok(())
}

/// It's the same if a coin that the vault creates insists on the payment instead.
#[test(tokio::test)]
async fn test_payment_that_another_coin_insists_on() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(wallet.puzzle_hash, 1500, Memos::None)],
    );
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();

    let indirect = |coin: Coin| -> anyhow::Result<Vec<CoinSpend>> {
        let mut ctx = SpendContext::new();
        let hash = tree_hash_notarized_payment(&ctx, &payment);
        let assertion = payment_assertion(settlement, hash);
        let helper = ctx.alloc(&clvm_quote!(Conditions::new().with(assertion)))?;
        let helper_coin = Coin::new(coin.coin_id(), ctx.tree_hash(helper).into(), 0);
        let conditions = Conditions::new()
            .create_coin(settlement, coin.amount, Memos::None)
            .create_coin(helper_coin.puzzle_hash, 0, Memos::None)
            .assert_concurrent_spend(helper_coin.coin_id());
        spend_vault_coin(&mut ctx, &vault, coin, conditions, now() + 600)?;
        ctx.spend(helper_coin, Spend::new(helper, NodePtr::NIL))?;
        Ok(ctx.take())
    };

    let direct = pay_through_settlement(&vault, coins[0], &payment, now() + 600)?;

    for first in [direct, indirect(coins[0])?] {
        let first = sign_for_vault(&wallet, first, &[key(1).sk]).await?;
        wallet.wallet.hold_signed_transaction(&first).await?;
        assert!(is_repeated(&wallet, &indirect(coins[1])?).await?);
        let mut tx = wallet.wallet.db.tx().await?;
        tx.delete_vault_transaction(first.name()).await?;
        tx.commit().await?;
    }

    Ok(())
}

/// If the vault gets the royalties itself, it has to get them each time. It could sell the NFT in
/// between, and buy it again in the same block.
#[test(tokio::test)]
async fn test_royalties_for_the_vault() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, wallet) = open_vault(&alice, &[2000, 2000]).await?;
    let mut allocator = Allocator::new();
    let metadata = NftMetadata::default().to_clvm(&mut allocator)?;
    let metadata: Program = node_to_bytes(&allocator, metadata)?.into();

    for (id, royalty_puzzle_hash) in [(3, CREATOR), (4, wallet.puzzle_hash)] {
        let nft = NftOfferInfo {
            metadata: metadata.clone(),
            metadata_updater_puzzle_hash: NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
            royalty_puzzle_hash,
            royalty_basis_points: 1000,
        };
        let requested = Requested {
            nfts: indexmap! { Bytes32::new([id; 32]) => nft },
            ..Default::default()
        };
        let offered = Offered {
            xch: 1000,
            ..Default::default()
        };
        let make = async |expires_at| {
            let (offered, requested) = (offered.clone(), requested.clone());
            wallet
                .wallet
                .make_offer(offered, requested, Some(expires_at))
                .await
        };

        let offer = make(now() + 600).await?;
        assert!(!is_repeated(&wallet, &offer.coin_spends).await?);
        let offer = sign_for_vault(&wallet, offer.coin_spends, &[key(1).sk]).await?;
        let offer_id = save(&wallet, &offer, OfferStatus::Active).await?;

        let again = make(now() + 1200).await?;
        assert_eq!(
            is_repeated(&wallet, &again.coin_spends).await?,
            royalty_puzzle_hash == wallet.puzzle_hash
        );
        wallet.wallet.db.delete_offer(offer_id).await?;
    }

    Ok(())
}

/// An NFT that anyone could deliver to the vault, with royalties for the vault.
async fn nft_for_sale(
    ctx: &mut SpendContext,
    alice: &mut TestWallet,
    vault: &TestWallet,
) -> anyhow::Result<Nft> {
    let (coin_spends, did) = alice.wallet.create_did(0).await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(alice).await?;
    let mint = WalletNftMint {
        metadata: NftMetadata::default(),
        p2_puzzle_hash: Some(SETTLEMENT_PAYMENT_HASH.into()),
        royalty_puzzle_hash: Some(vault.puzzle_hash),
        royalty_basis_points: 0,
    };
    let (coin_spends, mut nfts) = alice
        .wallet
        .bulk_mint_nfts(0, did.info.launcher_id, vec![mint])
        .await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(alice).await?;
    Ok(DeserializePrimitive::deserialize(nfts.remove(0), ctx)?)
}

/// Delivers an NFT to the vault, and returns what the vault asserts to insist on it.
fn deliver_nft(
    ctx: &mut SpendContext,
    nft: &Nft,
    vault: &TestWallet,
    nonce: Bytes32,
) -> anyhow::Result<(AssertPuzzleAnnouncement, Vec<CoinSpend>)> {
    let memos = ctx.hint(vault.puzzle_hash)?;
    let payment = NotarizedPayment::new(nonce, vec![Payment::new(vault.puzzle_hash, 1, memos)]);
    let hash = tree_hash_notarized_payment(ctx, &payment);
    let solution = SettlementPaymentsSolution::new(vec![payment]);
    let spend = SettlementLayer.construct_spend(ctx, solution)?;
    let _ = nft.spend(ctx, spend)?;
    Ok((payment_assertion(nft.coin.puzzle_hash, hash), ctx.take()))
}

/// An NFT that's paid with its own ID as the nonce, like royalties are, still only arrives once.
#[test(tokio::test)]
async fn test_nft_paid_like_royalties() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let (vault, wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let mut ctx = SpendContext::new();
    let nft = nft_for_sale(&mut ctx, &mut alice, &wallet).await?;
    let (assertion, delivery) = deliver_nft(&mut ctx, &nft, &wallet, nft.info.launcher_id)?;

    // Each purchase pays with another coin.
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let buy = |coin: Coin| -> anyhow::Result<Vec<CoinSpend>> {
        let mut ctx = SpendContext::new();
        let conditions = Conditions::new()
            .create_coin(SETTLEMENT_PAYMENT_HASH.into(), coin.amount, Memos::None)
            .with(assertion);
        spend_vault_coin(&mut ctx, &vault, coin, conditions, now() + 600)?;
        Ok([ctx.take(), delivery.clone()].concat())
    };

    let (first, second) = (buy(coins[0])?, buy(coins[1])?);
    assert!(!is_repeated(&wallet, &first).await?);
    let first = sign_for_vault(&wallet, first, &[key(1).sk]).await?;
    wallet.wallet.hold_signed_transaction(&first).await?;
    assert!(is_repeated(&wallet, &second).await?);

    Ok(())
}

/// The vault could sell an NFT that it buys twice in between, so what else the purchases insist on
/// is compared as well.
#[test(tokio::test)]
async fn test_partial_offer_next_to_the_same_nft() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let (vault, wallet) = open_vault(&alice, &[1000, 1000]).await?;
    let mut ctx = SpendContext::new();
    let nft = nft_for_sale(&mut ctx, &mut alice, &wallet).await?;
    let [first_nft, second_nft] = [
        deliver_nft(&mut ctx, &nft, &wallet, Bytes32::new([1; 32]))?,
        deliver_nft(&mut ctx, &nft, &wallet, Bytes32::new([2; 32]))?,
    ];
    let coins = wallet.wallet.db.selectable_xch_coins().await?;

    // The first one also makes a partial offer.
    let requested_asset = PartialOfferAsset::Cat {
        asset_id: Bytes32::new([3; 32]),
        hidden_puzzle_hash: None,
    };
    let info = PartialOfferInfo::from_amounts(
        PartialOfferAsset::Xch,
        requested_asset,
        wallet.puzzle_hash,
        400.try_into()?,
        20.try_into()?,
    );
    let memos = info.creation_memos(&mut ctx)?;
    let conditions = Conditions::new()
        .create_coin(info.p2_puzzle_hash(), 400, memos)
        .with(first_nft.0);
    spend_vault_coin(&mut ctx, &vault, coins[0], conditions, now() + 600)?;
    let first = [ctx.take(), first_nft.1].concat();
    assert!(!is_repeated(&wallet, &first).await?);
    let first = sign_for_vault(&wallet, first, &[key(1).sk]).await?;
    wallet.wallet.hold_signed_transaction(&first).await?;

    // The second one can also ask for a payment of the same token.
    for (puzzle_hash, expected) in [(MERCHANT, false), (wallet.puzzle_hash, true)] {
        let payment = NotarizedPayment::new(
            Bytes32::new([6; 32]),
            vec![Payment::new(puzzle_hash, 20, Memos::None)],
        );
        let settlement = requested_asset.puzzle_hash(SETTLEMENT_PAYMENT_HASH.into());
        let hash = tree_hash_notarized_payment(&ctx, &payment);
        let shown = CoinSpend::new(
            Coin::new(Bytes32::default(), settlement, 0),
            Program::from(vec![1]),
            ctx.serialize(&SettlementPaymentsSolution::new(vec![payment]))?,
        );
        let conditions = Conditions::new()
            .create_coin(SETTLEMENT_PAYMENT_HASH.into(), 1000, Memos::None)
            .with(second_nft.0)
            .with(payment_assertion(settlement, hash));
        spend_vault_coin(&mut ctx, &vault, coins[1], conditions, now() + 600)?;
        let second = [ctx.take(), second_nft.1.clone(), vec![shown]].concat();
        assert_eq!(is_repeated(&wallet, &second).await?, expected);
    }

    Ok(())
}

/// The royalties of an NFT depend on nothing but its price. It can only be bought once per block, but
/// buying it once could count for something else as well.
#[test(tokio::test)]
async fn test_same_nft_twice() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[2000, 2000, 3000]).await?;
    let mut allocator = Allocator::new();
    let metadata = NftMetadata::default().to_clvm(&mut allocator)?;
    let nft = NftOfferInfo {
        metadata: node_to_bytes(&allocator, metadata)?.into(),
        metadata_updater_puzzle_hash: NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
        royalty_puzzle_hash: CREATOR,
        royalty_basis_points: 1000,
    };
    let requested = Requested {
        nfts: indexmap! { Bytes32::new([3; 32]) => nft },
        ..Default::default()
    };

    for expires_at in [now() + 600, now() + 1200] {
        let offered = Offered {
            xch: 1000,
            ..Default::default()
        };
        let offer = wallet
            .wallet
            .make_offer(offered, requested.clone(), Some(expires_at))
            .await?;
        assert!(!is_repeated(&wallet, &offer.coin_spends).await?);
        let offer = sign_for_vault(&wallet, offer.coin_spends, &[key(1).sk]).await?;
        save(&wallet, &offer, OfferStatus::Active).await?;

        let (assertion, payment) = requested_payment(&offer)?;
        let mut coin_spends = trade(&vault, &wallet, assertion).await?;
        coin_spends.push(payment);
        assert!(is_repeated(&wallet, &coin_spends).await?);
    }

    Ok(())
}

/// If the block with an offer that was taken is replaced, it could be taken again next to something
/// else that counts on the same payment.
#[test(tokio::test)]
async fn test_payment_of_an_offer_that_was_just_taken() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[300, 1000]).await?;
    let offered = Offered {
        xch: 300,
        ..Default::default()
    };
    let expires_at = Some(now() + 1000);
    let made = wallet
        .wallet
        .make_reserved_offer(
            offered,
            requested_cat(asset_id, 100),
            expires_at,
            0,
            &wallet.agg_sig,
        )
        .await?;
    let split = made.split_coin_spends.expect("reserved coins");
    transact_for_vault(&wallet, split, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    let vault = vault.child(vault.layout.clone());
    let offer_id = save(&wallet, &made.offer, OfferStatus::Active).await?;

    let taken = take(&alice, &made.offer).await?;
    alice.push_bundle(taken).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Completed).await?;

    let (assertion, _) = requested_payment(&made.offer)?;
    let coin_spends = trade(&vault, &wallet, assertion).await?;
    assert!(is_repeated(&wallet, &coin_spends).await?);
    Ok(())
}

/// An offer that others made up from two of the vault's doesn't change what their coins are for.
#[test(tokio::test)]
async fn test_offers_that_were_combined() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[300, 200, 1000]).await?;
    let db = wallet.wallet.db.clone();
    let mut offers = Vec::new();

    for (count, xch) in [(1, 301), (2, 202)] {
        let offered = Offered {
            xch,
            ..Default::default()
        };
        let requested = requested_cat(asset_id, 100);
        let made = wallet
            .wallet
            .make_reserved_offer(offered, requested, None, 0, &wallet.agg_sig)
            .await?;
        let split = made.split_coin_spends.expect("reserved coins");
        transact_for_vault(&wallet, split, &[key(1).sk]).await?;
        wait_for_sync(&mut wallet).await?;
        super::wait_until(async || Ok(db.vault_reserved_coins().await?.len() == count)).await?;
        offers.push(made.offer);
    }

    // Only the combined one is saved.
    let [first, second] = &offers[..] else {
        unreachable!()
    };
    let other = second
        .coin_spends
        .iter()
        .find(|spend| spend.coin.amount == 202 && !is_placeholder_spend(spend))
        .expect("the other coin")
        .clone();
    let other_coin = other.coin;
    let mut combined = first.clone();
    combined.coin_spends.push(other);
    combined.aggregated_signature += &second.aggregated_signature;
    let offer_id = save(&wallet, &combined, OfferStatus::Active).await?;
    let (assertion, _) = requested_payment(first)?;

    // The other coin is traded for the first one's payment.
    let status = wallet.wallet.vault_status().await?;
    let mut spender = VaultSpender::new(vault.launcher_id(), &status, &[key(1).pk])?;
    let P2Puzzle::VaultReserved(reserved) = db.p2_puzzle(other_coin.puzzle_hash).await? else {
        panic!("the coin isn't reserved");
    };
    let mut ctx = SpendContext::new();
    let conditions = Conditions::new()
        .create_coin(
            SETTLEMENT_PAYMENT_HASH.into(),
            other_coin.amount,
            Memos::None,
        )
        .with(assertion);
    let spend =
        spender.spend_reserved_coin(&mut ctx, other_coin.coin_id(), reserved, conditions)?;
    ctx.spend(other_coin, spend)?;
    spender.finish(&mut ctx, Some(now() + 600), &[])?;
    assert!(is_repeated(&wallet, &ctx.take()).await?);

    // Once the other coin was taken back, the combined offer can't be taken, but the first one can.
    let coin_spends = wallet.wallet.cancel_offer(second.clone(), 0).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Cancelled).await?;
    let vault = TestVault {
        vault: wallet
            .wallet
            .vault_status()
            .await?
            .vault(vault.launcher_id())?,
        layout: vault.layout.clone(),
    };
    assert!(is_repeated(&wallet, &trade(&vault, &wallet, assertion).await?).await?);
    Ok(())
}

/// The royalties stay the same if an NFT is offered for the same price again.
#[test(tokio::test)]
async fn test_offer_an_nft_again() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];
    let offered = Offered {
        nfts: vec![mint_nft(&mut wallet).await?],
        ..Default::default()
    };
    let requested = requested_cat(asset_id, 100);

    let make = async || {
        wallet
            .wallet
            .make_offer(offered.clone(), requested.clone(), Some(now() + 1000))
            .await
    };

    let offer = sign_for_vault(&wallet, make().await?.coin_spends, &keys).await?;
    let offer_id = save(&wallet, &offer, OfferStatus::Active).await?;
    let coin_spends = wallet.wallet.cancel_offer(offer, 0).await?;
    transact_for_vault(&wallet, coin_spends, &keys).await?;
    wait_for_status(&wallet, offer_id, OfferStatus::Cancelled).await?;
    super::wait_until(async || {
        let offer = make().await;
        Ok(offer.is_ok() && !is_repeated(&wallet, &offer?.coin_spends).await?)
    })
    .await
}

/// Somebody who takes an offer that isn't saved here can't hold on to its coins. Royalties don't make
/// it a payment.
#[test(tokio::test)]
async fn test_failed_sale_with_royalties() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let keys = [key(1).sk];
    let offered = Offered {
        nfts: vec![mint_nft(&mut wallet).await?],
        ..Default::default()
    };
    let offer = wallet
        .wallet
        .make_offer(offered, requested_cat(asset_id, 100), Some(now() + 1000))
        .await?;
    let offer = sign_for_vault(&wallet, offer.coin_spends, &keys).await?;
    let taken = take(&alice, &offer).await?;
    let kept = wallet.wallet.discovered_vault_transaction(&taken).await?;
    assert!(kept.is_none());
    Ok(())
}

/// Whoever is paid could add a spend that doesn't make sense, but the coins are gone either way.
#[test(tokio::test)]
async fn test_payment_with_an_odd_spend_is_kept() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, wallet) = open_vault(&alice, &[1000]).await?;
    let coins = wallet.wallet.db.selectable_xch_coins().await?;
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(MERCHANT, 1000, Memos::None)],
    );
    let coin_spends = pay_through_settlement(&vault, coins[0], &payment, now() + 600)?;
    let mut signed = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;

    // The nonce is only one byte.
    let mut ctx = SpendContext::new();
    let puzzle = SettlementLayer.construct_puzzle(&mut ctx)?;
    let solution = ctx.alloc(&clvm_list!((1, clvm_list!(clvm_list!(MERCHANT, 1)))))?;
    let coin = Coin::new(Bytes32::new([2; 32]), SETTLEMENT_PAYMENT_HASH.into(), 1);
    ctx.spend(coin, Spend::new(puzzle, solution))?;
    signed.coin_spends.extend(ctx.take());

    let kept = wallet.wallet.discovered_vault_transaction(&signed).await?;
    assert!(kept.is_some());
    Ok(())
}

/// Bidding on an NFT with royalties again, or buying it for the same price, only pays them once.
#[test(tokio::test)]
async fn test_bid_twice_with_reserved_coins() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[2000, 2000, 3000]).await?;
    let mut allocator = Allocator::new();
    let metadata = NftMetadata::default().to_clvm(&mut allocator)?;
    let nft = NftOfferInfo {
        metadata: node_to_bytes(&allocator, metadata)?.into(),
        metadata_updater_puzzle_hash: NFT_METADATA_UPDATER_DEFAULT_HASH.into(),
        royalty_puzzle_hash: CREATOR,
        royalty_basis_points: 1000,
    };
    let requested = Requested {
        nfts: indexmap! { Bytes32::new([3; 32]) => nft },
        ..Default::default()
    };
    let offered = Offered {
        xch: 1000,
        ..Default::default()
    };

    for count in 1..=2 {
        let made = wallet
            .wallet
            .make_reserved_offer(
                offered.clone(),
                requested.clone(),
                Some(now() + 600),
                0,
                &wallet.agg_sig,
            )
            .await?;
        let split = made.split_coin_spends.expect("reserved coins");
        wallet
            .wallet
            .ensure_insists_on_new(&split, &made.offer.coin_spends)
            .await?;

        transact_for_vault(&wallet, split, &[key(1).sk]).await?;
        wait_for_sync(&mut wallet).await?;
        let db = wallet.wallet.db.clone();
        super::wait_until(async || Ok(db.vault_reserved_coins().await?.len() == count)).await?;
        save(&wallet, &made.offer, OfferStatus::Pending).await?;

        // Both the coins and what made them count, but the offer says what they're for.
        let other = wallet
            .wallet
            .make_offer(offered.clone(), requested.clone(), Some(now() + 1200))
            .await?;
        assert!(!is_repeated(&wallet, &other.coin_spends).await?);

        // The NFT itself can still only be paid for once.
        let vault = TestVault {
            vault: wallet
                .wallet
                .vault_status()
                .await?
                .vault(vault.launcher_id())?,
            layout: vault.layout.clone(),
        };
        let (assertion, _) = requested_payment(&made.offer)?;
        assert!(is_repeated(&wallet, &trade(&vault, &wallet, assertion).await?).await?);
    }

    Ok(())
}

/// This device's clock could be ahead of the blocks, so an offer that it says is expired can still
/// be taken.
#[test(tokio::test)]
async fn test_payment_of_an_offer_that_expired_only_here() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, wallet) = open_vault(&alice, &[300, 1000]).await?;
    let (offer, offer_id) = make_normal(&wallet, 300, asset_id).await?;
    let (assertion, _) = requested_payment(&offer)?;
    let coin_spends = trade(&vault, &wallet, assertion).await?;

    let mut tx = wallet.wallet.db.tx().await?;
    tx.update_offer_status(offer_id, OfferStatus::Expired)
        .await?;
    tx.commit().await?;
    assert!(is_repeated(&wallet, &coin_spends).await?);
    Ok(())
}

/// Two transactions with a coin in common can't both happen, unless somebody else can spend it too.
#[test(tokio::test)]
async fn test_payment_of_two_transactions_with_the_same_coin() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[2000, 1000, 1000]).await?;
    let p2 = P2Singleton::new(vault.launcher_id(), 0);
    let payment = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(MERCHANT, 1000, Memos::None)],
    );
    let mut common = Vec::new();

    for hidden_puzzle_hash in [None, Some(CREATOR)] {
        let (coin_spends, asset_id) = wallet
            .wallet
            .issue_cat_with_hidden_puzzle_hash(100, 0, None, hidden_puzzle_hash)
            .await?;
        transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
        wait_for_cat(&wallet, asset_id, 100).await?;
        wait_for_sync(&mut wallet).await?;
        common.push(wallet.wallet.db.selectable_cat_coins(asset_id).await?[0]);
    }

    let vault = vault.child(vault.layout.clone());
    let vault = vault.child(vault.layout.clone());
    let coins = wallet.wallet.db.selectable_xch_coins().await?;

    // Each of them pays with another coin, and sends the token back to the vault.
    let pay = |coin: Coin, cat: Cat| -> anyhow::Result<Vec<CoinSpend>> {
        let mut ctx = SpendContext::new();
        let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
        let hash = tree_hash_notarized_payment(&ctx, &payment);
        let hint = ctx.hint(wallet.puzzle_hash)?;
        let approve = |ctx: &mut SpendContext, coin: Coin, conditions: Conditions| {
            let delegated = ctx.delegated_spend(conditions)?;
            let approved: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
            let coin_id = ctx.alloc(&coin.coin_id())?;
            let spend = p2.spend(ctx, vault.inner_puzzle_hash(), 1, delegated)?;
            anyhow::Ok((spend, approved, coin_id))
        };

        let (spend, first, first_id) = approve(
            &mut ctx,
            coin,
            Conditions::new()
                .create_coin(settlement, coin.amount, Memos::None)
                .with(payment_assertion(settlement, hash)),
        )?;
        ctx.spend(coin, spend)?;
        let (spend, second, second_id) = approve(
            &mut ctx,
            cat.coin,
            Conditions::new().create_coin(wallet.puzzle_hash, cat.coin.amount, hint),
        )?;
        Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;

        let delegated = ctx.delegated_spend(
            Conditions::new()
                .create_coin(vault.inner_puzzle_hash(), 1, Memos::None)
                .send_message(VAULT_MESSAGE_MODE, first.to_vec().into(), vec![first_id])
                .send_message(VAULT_MESSAGE_MODE, second.to_vec().into(), vec![second_id])
                .assert_before_seconds_absolute(now() + 600),
        )?;
        let spend = spend_custody_side(&mut ctx, &vault.layout, delegated, &[key(1).pk])?;
        vault.vault.spend(&mut ctx, &spend)?;
        Ok(ctx.take())
    };

    for (cat, expected) in [(common[0], false), (common[1], true)] {
        let first = sign_for_vault(&wallet, pay(coins[0], cat)?, &[key(1).sk]).await?;
        wallet.wallet.hold_signed_transaction(&first).await?;
        assert_eq!(is_repeated(&wallet, &pay(coins[1], cat)?).await?, expected);
        let mut tx = wallet.wallet.db.tx().await?;
        tx.delete_vault_transaction(first.name()).await?;
        tx.commit().await?;
    }

    Ok(())
}

/// Whoever has an option that the vault created can pay the strike price at any time. That could be
/// the same payment as the one for something else.
#[test(tokio::test)]
async fn test_strike_price_of_an_option() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (vault, mut wallet) = open_vault(&alice, &[300, 5000]).await?;
    let keys = [key(1).sk];
    let mut current = vault;

    for strike_type in [
        OptionType::Xch { amount: 50 },
        OptionType::Cat {
            asset_id,
            amount: 50,
        },
    ] {
        let mint = WalletOptionMint {
            expiration_seconds: now() + 5000,
            underlying_type: OptionType::Xch { amount: 100 },
            strike_type,
        };
        let (minted, option) = wallet.wallet.mint_option(mint, 0).await?;
        let option_id = option.info.launcher_id;
        let sell = async |wallet: &TestWallet, vault: &TestVault| {
            let mut ctx = SpendContext::new();
            let creator = wallet.puzzle_hash;
            let memos = match strike_type {
                OptionType::Xch { .. } => Memos::None,
                _ => ctx.hint(creator)?,
            };
            let payment = NotarizedPayment::new(option_id, vec![Payment::new(creator, 50, memos)]);
            let hash = tree_hash_notarized_payment(&ctx, &payment);
            let puzzle_hash = match strike_type {
                OptionType::Xch { .. } => SETTLEMENT_PAYMENT_HASH.into(),
                _ => CatInfo::new(asset_id, None, SETTLEMENT_PAYMENT_HASH.into())
                    .puzzle_hash()
                    .into(),
            };
            let settlement = SettlementLayer.construct_puzzle(&mut ctx)?;
            let puzzle = match strike_type {
                OptionType::Xch { .. } => settlement,
                _ => CatLayer::new(asset_id, settlement).construct_puzzle(&mut ctx)?,
            };
            let solution = ctx.alloc(&SettlementPaymentsSolution::new(vec![payment]))?;
            let coin = Coin::new(Bytes32::default(), puzzle_hash, 0);
            let mut coin_spends =
                trade(vault, wallet, payment_assertion(puzzle_hash, hash)).await?;
            ctx.spend(coin, Spend::new(puzzle, solution))?;
            coin_spends.extend(ctx.take());
            anyhow::Ok(coin_spends)
        };

        // It doesn't matter which one is signed first.
        let sale = sell(&wallet, &current).await?;
        assert!(!is_repeated(&wallet, &sale).await?);
        let signed = sign_for_vault(&wallet, sale, &keys).await?;
        wallet.wallet.hold_signed_transaction(&signed).await?;
        assert!(is_repeated(&wallet, &minted).await?);
        let mut tx = wallet.wallet.db.tx().await?;
        tx.delete_vault_transaction(signed.name()).await?;
        tx.commit().await?;

        assert!(!is_repeated(&wallet, &minted).await?);
        let transfer = async |wallet: &mut TestWallet, coin_spends| {
            transact_for_vault(wallet, coin_spends, &keys).await?;
            wait_for_sync(wallet).await
        };
        transfer(&mut wallet, minted).await?;
        current = current.child(current.layout.clone());

        let coin_spends = wallet
            .wallet
            .transfer_options(vec![option_id], alice.puzzle_hash, 0, None)
            .await?;
        assert!(!is_repeated(&wallet, &coin_spends).await?);
        transfer(&mut wallet, coin_spends).await?;
        current = current.child(current.layout.clone());
        assert!(is_repeated(&wallet, &sell(&wallet, &current).await?).await?);
    }

    Ok(())
}

/// Creates an option for the vault to have.
async fn create_option(wallet: &mut TestWallet) -> anyhow::Result<Bytes32> {
    let mint = WalletOptionMint {
        expiration_seconds: now() + 5000,
        underlying_type: OptionType::Xch { amount: 100 },
        strike_type: OptionType::Xch { amount: 50 },
    };
    let (coin_spends, option) = wallet.wallet.mint_option(mint, 0).await?;
    transact_for_vault(wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(wallet).await?;
    Ok(option.info.launcher_id)
}

/// The vault can cancel or exercise its own option, which also pays the strike price.
async fn check_own_option(wallet: &TestWallet, option_id: Bytes32) -> anyhow::Result<()> {
    let cancel = wallet.wallet.cancel_options(vec![option_id], 0).await?;
    assert!(!is_repeated(wallet, &cancel).await?);
    let exercise = wallet.wallet.exercise_options(vec![option_id], 0).await?;
    assert!(!is_repeated(wallet, &exercise).await?);
    Ok(())
}

/// An option that can still be taken back is moved to the vault's address first.
#[test(tokio::test)]
async fn test_use_an_option_with_a_take_back() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[300, 5000]).await?;
    let option_id = create_option(&mut wallet).await?;
    check_own_option(&wallet, option_id).await?;

    let until = wallet.new_block_with_current_time().await? + 2000;
    let coin_spends = wallet
        .wallet
        .transfer_options(vec![option_id], alice.puzzle_hash, 0, Some(until))
        .await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    check_own_option(&wallet, option_id).await
}

/// So is one that's reserved for an offer.
#[test(tokio::test)]
async fn test_use_a_reserved_option() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let asset_id = issue(&mut alice).await?;
    let (_vault, mut wallet) = open_vault(&alice, &[300, 5000]).await?;
    let option_id = create_option(&mut wallet).await?;
    let offered = Offered {
        options: vec![option_id],
        ..Default::default()
    };
    let made = wallet
        .wallet
        .make_reserved_offer(
            offered,
            requested_cat(asset_id, 100),
            None,
            0,
            &wallet.agg_sig,
        )
        .await?;
    let split = made.split_coin_spends.expect("reserved coins");
    transact_for_vault(&wallet, split, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    let db = wallet.wallet.db.clone();
    super::wait_until(async || Ok(db.vault_reserved_coins().await?.len() == 1)).await?;
    check_own_option(&wallet, option_id).await
}

/// Every device knows the options that the vault gave away, until it's final that they were used.
#[test(tokio::test)]
async fn test_options_that_others_have() -> anyhow::Result<()> {
    let mut alice = TestWallet::new(1000).await?;
    let (vault, mut wallet) = open_vault(&alice, &[300, 5000]).await?;
    let option_id = create_option(&mut wallet).await?;
    let coin_spends = wallet
        .wallet
        .transfer_options(vec![option_id], alice.puzzle_hash, 0, None)
        .await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    wait_for_sync(&mut alice).await?;

    let mut other = alice.vault(vault.launcher_id(), vec![key(1).pk]).await?;
    wait_for_sync(&mut other).await?;
    let is_known = async |test: &TestWallet, final_height| {
        let options = test.wallet.db.exercisable_options(final_height).await?;
        anyhow::Ok(options.iter().any(|(id, _)| *id == option_id))
    };
    super::wait_until(async || is_known(&other, None).await).await?;

    let coin_spends = alice.wallet.exercise_options(vec![option_id], 0).await?;
    alice.transact(coin_spends).await?;
    wait_for_sync(&mut alice).await?;

    for test in [&wallet, &other] {
        super::wait_until(async || Ok(!is_known(test, Some(1_000_000)).await?)).await?;
        assert!(is_known(test, None).await?);
        assert!(is_known(test, Some(0)).await?);
    }

    Ok(())
}
