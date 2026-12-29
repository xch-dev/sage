#[cfg(test)]
mod aggregate_royalty_tests;
mod cancel_offer;
mod combine_offers;
mod make_offer;
mod offer_assets;
mod reserved_offer;
mod take_offer;

pub use combine_offers::*;
pub use make_offer::*;
pub use take_offer::*;

use std::collections::HashSet;

use chia_wallet_sdk::{clvm_utils::tree_hash_from_bytes, prelude::*};

use crate::is_placeholder_spend;

/// Tracking and cancelling a saved offer only depend on the maker's spends. Older versions
/// accepted some requests for singleton payments that the SDK now rejects.
pub(crate) fn parse_maker_spends(
    ctx: &mut Allocator,
    bundle: SpendBundle,
) -> Result<Offer, DriverError> {
    let bundle = saved_maker_bundle(bundle)?;
    if let Ok(offer) = Offer::from_spend_bundle(ctx, &bundle) {
        return Ok(offer);
    }

    // Older versions stored maker spends whose assets the SDK now rejects.
    // Tracking must match every maker solution in the same block. Never pass
    // this result to a trade or a quote.
    Ok(Offer::new(
        bundle,
        OfferCoins::new(),
        RequestedPayments::new(),
        AssetInfo::new(),
    ))
}

/// Cancellation only needs verified input reveals, never a replay of every
/// maker puzzle under today's rules.
fn saved_maker_bundle(mut bundle: SpendBundle) -> Result<SpendBundle, DriverError> {
    bundle
        .coin_spends
        .retain(|spend| !is_placeholder_spend(spend));
    for spend in &bundle.coin_spends {
        if tree_hash_from_bytes(&spend.puzzle_reveal).ok() != Some(spend.coin.puzzle_hash.into()) {
            return Err(DriverError::WrongPuzzleHash);
        }
    }
    Ok(bundle)
}

/// An input whose parent is also spent in the offer is ephemeral. For saved
/// offers, use the coin lineage directly. Executing old puzzles again under
/// today's rules could prevent tracking or cancelling an existing offer.
pub(crate) fn saved_offer_inputs(bundle: &SpendBundle) -> impl Iterator<Item = Coin> + '_ {
    let spends = &bundle.coin_spends;
    let spent = spends
        .iter()
        .map(|cs| cs.coin.coin_id())
        .collect::<HashSet<_>>();
    spends
        .iter()
        .map(|cs| cs.coin)
        .filter(move |coin| !spent.contains(&coin.parent_coin_info))
}

/// Only parse offers whose assets Sage can show on both sides of the trade.
pub fn parse_offer(ctx: &mut Allocator, bundle: &SpendBundle) -> Result<Offer, DriverError> {
    let offer = Offer::from_spend_bundle(ctx, bundle)?;
    check_offer_assets(&offer)?;
    Ok(offer)
}

pub(super) fn check_offer_assets(offer: &Offer) -> Result<(), DriverError> {
    if !offer.offered_coins().metadata_singletons.is_empty()
        || !offer.requested_payments().metadata_singletons.is_empty()
    {
        return Err(DriverError::Custom(
            "Sage does not support offers with metadata singletons".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, slice};

    use chia_wallet_sdk::{
        chia::puzzle_types::nft::NftMetadata,
        driver::OptionType,
        prelude::*,
        puzzles::SETTLEMENT_PAYMENT_HASH,
        test::{Simulator, SimulatorError},
    };
    use indexmap::indexmap;
    use sage_database::{NftOfferInfo, SerializedNft};
    use test_log::test;

    use crate::{
        CoinSelectionAsset, Offered, PreSplitOffer, Requested, RequestedCat, TakenOffer,
        TestWallet, WalletError, WalletNftMint, WalletOptionMint, assert_before_seconds,
        combine_offers, is_placeholder_spend, run_conditions,
    };

    /// Asserts that an offer is in the canonical form, which other wallets expect: it encodes the
    /// same after being parsed. Parsing merges the payments requested for each asset into one
    /// placeholder spend, and puts the placeholders before the maker's spends.
    fn assert_canonical_offer(offer: &SpendBundle) -> anyhow::Result<()> {
        let mut ctx = SpendContext::new();
        let parsed = Offer::from_spend_bundle(&mut ctx, offer)?;
        assert_eq!(&parsed.to_spend_bundle(&mut ctx)?, offer);
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_ignores_transaction_expiration() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;
        alice.wallet.set_transaction_expiration(3600);

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 1000,
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        assert!(assert_before_seconds(&offer.coin_spends)?.is_empty());

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 1000,
                    ..Default::default()
                },
                Requested::default(),
                Some(100),
            )
            .await?;
        assert_eq!(assert_before_seconds(&offer.coin_spends)?, [100]);

        Ok(())
    }

    pub(super) async fn sign_taken_offer(
        wallet: &TestWallet,
        taken: TakenOffer,
    ) -> anyhow::Result<SpendBundle> {
        let TakenOffer {
            offer,
            spend_bundle,
        } = taken;
        let spend_bundle = wallet
            .wallet
            .sign_transaction(
                spend_bundle,
                &wallet.agg_sig,
                wallet.master_sk.clone(),
                false,
            )
            .await?;

        Ok(offer.take(spend_bundle))
    }

    async fn mint_nft(
        wallet: &mut TestWallet,
        royalty_basis_points: u16,
    ) -> anyhow::Result<SerializedNft> {
        mint_nft_with_royalty(wallet, Bytes32::default(), royalty_basis_points).await
    }

    pub(super) async fn mint_nft_with_royalty(
        wallet: &mut TestWallet,
        royalty_puzzle_hash: Bytes32,
        royalty_basis_points: u16,
    ) -> anyhow::Result<SerializedNft> {
        let (coin_spends, did) = wallet.wallet.create_did(0).await?;
        wallet.transact(coin_spends).await?;
        wallet.wait_for_coins().await;

        let (coin_spends, mut nfts) = wallet
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(royalty_puzzle_hash),
                    royalty_basis_points,
                }],
            )
            .await?;
        wallet.transact(coin_spends).await?;
        wallet.wait_for_coins().await;

        Ok(nfts.remove(0))
    }

    pub(super) fn nft_offer_info(nft: &SerializedNft) -> NftOfferInfo {
        NftOfferInfo {
            metadata: nft.info.metadata.clone(),
            metadata_updater_puzzle_hash: nft.info.metadata_updater_puzzle_hash,
            royalty_puzzle_hash: nft.info.royalty_puzzle_hash,
            royalty_basis_points: nft.info.royalty_basis_points,
        }
    }

    #[test(tokio::test)]
    async fn test_offer_xch_for_cat() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        // Issue CAT
        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 750,
                    fee: 250,
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Taking an offer is an ordinary transaction, so it expires, unlike the offer.
        bob.wallet.set_transaction_expiration(3600);
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        assert_eq!(
            assert_before_seconds(&offer.spend_bundle.coin_spends)?.len(),
            1
        );
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // Check balances
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 750);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_xch_for_nft() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1030).await?;
        let mut bob = alice.next(2).await?;

        let (coin_spends, did) = bob.wallet.create_did(0).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let (coin_spends, mut nfts) = bob
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(Bytes32::default()),
                    royalty_basis_points: 300,
                }],
            )
            .await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let nft = nfts.remove(0);

        let mut allocator = Allocator::new();
        let metadata = nft.info.metadata.to_clvm(&mut allocator)?;
        let metadata = Program::from_clvm(&allocator, metadata)?;

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 1000,
                    ..Default::default()
                },
                Requested {
                    nfts: indexmap! {
                        nft.info.launcher_id => NftOfferInfo {
                            metadata,
                            metadata_updater_puzzle_hash: nft.info.metadata_updater_puzzle_hash,
                            royalty_puzzle_hash: nft.info.royalty_puzzle_hash,
                            royalty_basis_points: nft.info.royalty_basis_points,
                        },
                    },
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // Check balances
        assert_ne!(alice.wallet.db.nft(nft.info.launcher_id).await?, None);
        assert_eq!(alice.wallet.db.xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.xch_balance().await?, 1000);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_take_offer_skips_trade_price_with_zero_royalty() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1063).await?;
        let mut bob = alice.next(2).await?;

        let (coin_spends, asset_id) = alice.wallet.issue_cat(1030, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, did) = bob.wallet.create_did(0).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let (coin_spends, mut nfts) = bob
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(Bytes32::default()),
                    royalty_basis_points: 300,
                }],
            )
            .await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let nft = nfts.remove(0);

        let mut allocator = Allocator::new();
        let metadata = nft.info.metadata.to_clvm(&mut allocator)?;
        let metadata = Program::from_clvm(&allocator, metadata)?;

        // A 3% royalty on 33 mojos rounds down to zero, so the NFT can't reveal that trade price.
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 33,
                    cats: indexmap! { asset_id => 1000 },
                    ..Default::default()
                },
                Requested {
                    nfts: indexmap! {
                        nft.info.launcher_id => NftOfferInfo {
                            metadata,
                            metadata_updater_puzzle_hash: nft.info.metadata_updater_puzzle_hash,
                            royalty_puzzle_hash: nft.info.royalty_puzzle_hash,
                            royalty_basis_points: nft.info.royalty_basis_points,
                        },
                    },
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        assert_ne!(alice.wallet.db.nft(nft.info.launcher_id).await?, None);
        assert_eq!(alice.wallet.db.xch_balance().await?, 0);
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 0);
        assert_eq!(bob.wallet.db.xch_balance().await?, 33);
        assert_eq!(bob.wallet.db.cat_balance(asset_id).await?, 1000);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_for_xch() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2).await?;
        let mut bob = alice.next(1030).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(Bytes32::default()),
                    royalty_basis_points: 300,
                }],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft = nfts.remove(0);

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![nft.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    xch: 1000,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        alice.wait_for_coins().await;
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);
        assert_ne!(bob.wallet.db.nft(nft.info.launcher_id).await?, None);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_skips_trade_price_with_zero_royalty() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2).await?;
        let mut bob = alice.next(1063).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(Bytes32::default()),
                    royalty_basis_points: 300,
                }],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft = nfts.remove(0);

        let (coin_spends, asset_id) = bob.wallet.issue_cat(1030, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // A 3% royalty on 33 mojos rounds down to zero, so the NFT can't reveal that trade price.
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![nft.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    xch: 33,
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
            )
            .await?;

        let mut allocator = Allocator::new();
        let parsed = Offer::from_spend_bundle(&mut allocator, &offer)?;
        let royalties = parsed.requested_royalty_amounts()?;
        assert_eq!(royalties.xch, 0);
        assert_eq!(royalties.cats.get(&asset_id).copied(), Some(30));

        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        alice.wait_for_puzzles().await;
        bob.wait_for_coins().await;

        assert_eq!(alice.wallet.db.xch_balance().await?, 33);
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.cat_balance(asset_id).await?, 0);
        assert_ne!(bob.wallet.db.nft(nft.info.launcher_id).await?, None);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_same_royalties_for_xch() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(3).await?;
        let mut bob = alice.next(1030).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                ],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft_id_first = nfts.remove(0);
        let nft_id_second = nfts.remove(0);

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![
                        nft_id_first.info.launcher_id,
                        nft_id_second.info.launcher_id,
                    ],
                    ..Default::default()
                },
                Requested {
                    xch: 1000,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        alice.wait_for_coins().await;
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_ne!(
            bob.wallet.db.nft(nft_id_first.info.launcher_id).await?,
            None
        );
        assert_ne!(
            bob.wallet.db.nft(nft_id_second.info.launcher_id).await?,
            None
        );
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_same_royalties_for_cat() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(3).await?;
        let mut bob = alice.next(1030).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                ],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft_id_first = nfts.remove(0);
        let nft_id_second = nfts.remove(0);

        // Issue CAT
        let (coin_spends, asset_id) = bob.wallet.issue_cat(1030, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![
                        nft_id_first.info.launcher_id,
                        nft_id_second.info.launcher_id,
                    ],
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        alice.wait_for_puzzles().await;
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(bob.wallet.db.cat_balance(asset_id).await?, 0);
        assert_ne!(
            bob.wallet.db.nft(nft_id_first.info.launcher_id).await?,
            None
        );
        assert_ne!(
            bob.wallet.db.nft(nft_id_second.info.launcher_id).await?,
            None
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_mixed_royalties_for_xch() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(3).await?;
        let mut bob = alice.next(1030).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 0,
                    },
                ],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft_id_first = nfts.remove(0);
        let nft_id_second = nfts.remove(0);

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![
                        nft_id_first.info.launcher_id,
                        nft_id_second.info.launcher_id,
                    ],
                    ..Default::default()
                },
                Requested {
                    xch: 1000,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        alice.wait_for_coins().await;
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_ne!(
            bob.wallet.db.nft(nft_id_first.info.launcher_id).await?,
            None
        );
        assert_ne!(
            bob.wallet.db.nft(nft_id_second.info.launcher_id).await?,
            None
        );
        // Royalty-free NFTs don't share the trade price, so the royalty is on the full 1000
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_for_xch_aggregate() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(3).await?;
        let mut bob = alice.next(1030).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                    WalletNftMint {
                        metadata: NftMetadata::default(),
                        p2_puzzle_hash: None,
                        royalty_puzzle_hash: Some(Bytes32::default()),
                        royalty_basis_points: 300,
                    },
                ],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft_first = nfts.remove(0);
        let nft_second = nfts.remove(0);

        // Create first offer
        let first_offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![nft_first.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let first_offer = alice
            .wallet
            .sign_transaction(first_offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Create second offer
        let second_offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![nft_second.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let second_offer = alice
            .wallet
            .sign_transaction(second_offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Combine offers
        let offer = combine_offers(&[first_offer, second_offer])?;

        // Both offers request XCH, so their payments share one placeholder
        let placeholders = offer
            .coin_spends
            .iter()
            .filter(|cs| is_placeholder_spend(cs))
            .collect::<Vec<_>>();
        assert_eq!(placeholders.len(), 1);
        assert_eq!(
            placeholders[0].coin.puzzle_hash,
            SETTLEMENT_PAYMENT_HASH.into()
        );

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        alice.wait_for_coins().await;
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);
        assert_ne!(bob.wallet.db.nft(nft_first.info.launcher_id).await?, None);
        assert_ne!(bob.wallet.db.nft(nft_second.info.launcher_id).await?, None);

        Ok(())
    }

    #[test]
    fn test_combine_no_offers() {
        assert!(matches!(
            combine_offers(&[]),
            Err(WalletError::NoOffersToCombine)
        ));
    }

    #[test(tokio::test)]
    async fn test_combine_offer_with_itself() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 1000,
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // A single offer is already canonical, so combining it alone doesn't change it
        assert_eq!(combine_offers(slice::from_ref(&offer))?, offer);

        // Both copies spend the same coin, so they can't both be taken
        assert!(matches!(
            combine_offers(&[offer.clone(), offer]),
            Err(WalletError::Driver(DriverError::ConflictingOfferInputs))
        ));

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_combine_offers_spending_the_same_coin() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        // Alice has one coin, so both offers spend it, but they create different settlement coins
        let mut offers = Vec::new();

        for xch in [400, 600] {
            let offer = alice
                .wallet
                .make_offer(
                    Offered {
                        xch,
                        ..Default::default()
                    },
                    Requested {
                        xch: 500,
                        ..Default::default()
                    },
                    None,
                )
                .await?;
            let offer = alice
                .wallet
                .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
                .await?;
            offers.push(offer);
        }

        assert!(matches!(
            combine_offers(&offers),
            Err(WalletError::Driver(DriverError::ConflictingOfferInputs))
        ));

        Ok(())
    }

    /// An offer from each wallet, offering 500 mojos for 1000 of a CAT with the given hidden
    /// puzzle hash.
    async fn offers_requesting_cat(
        hidden_puzzle_hashes: [Option<Bytes32>; 2],
    ) -> anyhow::Result<(Bytes32, Vec<SpendBundle>)> {
        let alice = TestWallet::new(1000).await?;
        let bob = alice.next(1000).await?;
        let asset_id = Bytes32::new([1; 32]);
        let mut offers = Vec::new();

        for (wallet, hidden_puzzle_hash) in [&alice, &bob].into_iter().zip(hidden_puzzle_hashes) {
            let offer = wallet
                .wallet
                .make_offer(
                    Offered {
                        xch: 500,
                        ..Default::default()
                    },
                    Requested {
                        cats: indexmap! {
                            asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash },
                        },
                        ..Default::default()
                    },
                    None,
                )
                .await?;
            let offer = wallet
                .wallet
                .sign_transaction(offer, &wallet.agg_sig, wallet.master_sk.clone(), true)
                .await?;
            offers.push(offer);
        }

        Ok((asset_id, offers))
    }

    #[test(tokio::test)]
    async fn test_combine_offers_requesting_the_same_cat() -> anyhow::Result<()> {
        let (asset_id, offers) = offers_requesting_cat([None, None]).await?;

        let offer = combine_offers(&offers)?;
        assert_canonical_offer(&offer)?;

        // Both payments are in the CAT's one placeholder
        assert_eq!(
            offer
                .coin_spends
                .iter()
                .filter(|cs| is_placeholder_spend(cs))
                .count(),
            1
        );

        let mut ctx = SpendContext::new();
        let parsed = Offer::from_spend_bundle(&mut ctx, &offer)?;
        assert_eq!(parsed.requested_payments().cats[&asset_id].len(), 2);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_combine_offers_disagreeing_about_a_cat() -> anyhow::Result<()> {
        // A revocable and a non-revocable CAT with the same asset id are different assets
        let (_, offers) = offers_requesting_cat([None, Some(Bytes32::new([2; 32]))]).await?;

        assert!(matches!(
            combine_offers(&offers),
            Err(WalletError::Driver(DriverError::IncompatibleAssetInfo))
        ));

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_for_nft_with_royalties() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2).await?;
        let mut bob = alice.next(2).await?;

        let alice_nft = mint_nft(&mut alice, 300).await?;
        let bob_nft = mint_nft(&mut bob, 300).await?;

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![alice_nft.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    nfts: indexmap! { bob_nft.info.launcher_id => nft_offer_info(&bob_nft) },
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // No fungible trade price, so no royalties are owed on either side
        assert_ne!(alice.wallet.db.nft(bob_nft.info.launcher_id).await?, None);
        assert_ne!(bob.wallet.db.nft(alice_nft.info.launcher_id).await?, None);
        assert_eq!(alice.wallet.db.xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_for_xch_and_cat() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2).await?;
        let mut bob = alice.next(2060).await?;

        let nft = mint_nft(&mut alice, 300).await?;

        let (coin_spends, asset_id) = bob.wallet.issue_cat(1030, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![nft.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    xch: 1000,
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // Bob pays a 3% royalty in each requested asset
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.cat_balance(asset_id).await?, 0);
        assert_ne!(bob.wallet.db.nft(nft.info.launcher_id).await?, None);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_and_xch_for_xch() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(102).await?;
        let mut bob = alice.next(930).await?;

        let nft = mint_nft(&mut alice, 300).await?;

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 100,
                    nfts: vec![nft.info.launcher_id],
                    ..Default::default()
                },
                Requested {
                    xch: 1000,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        alice.wait_for_coins().await;
        bob.wait_for_coins().await;

        // Alice's NFT commits to a 1000 trade price, so the royalty is 30 even though
        // Bob only adds 900 on top of Alice's offered 100
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 0);
        assert_ne!(bob.wallet.db.nft(nft.info.launcher_id).await?, None);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_xch_for_cat_with_selected_coins() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        // Split Alice's XCH into multiple coins
        let coins = alice.wallet.db.selectable_xch_coins().await?;
        let coin_spends = alice
            .wallet
            .split(coins.iter().map(Coin::coin_id).collect(), 3, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let coins = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(coins.len(), 3);

        // Issue CAT for Bob
        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Select only the first coin for the offer
        let selected_coin = coins[0];
        let selected_amount = selected_coin.amount;

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: selected_amount,
                    selected_coin_ids: vec![selected_coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
            )
            .await?;

        // Assert the selected coin is actually used in the offer
        assert!(
            unsigned_offer
                .coin_spends
                .iter()
                .any(|cs| cs.coin.coin_id() == selected_coin.coin_id()),
            "Selected coin should be included in the offer's coin spends"
        );

        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // Check balances
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, selected_amount as u128);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_cat_with_selected_coins() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2000).await?;
        let mut bob = alice.next(1000).await?;

        // Issue CAT for Alice
        let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        // Split Alice's CAT into multiple coins
        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 1);
        let coin_spends = alice
            .wallet
            .split(vec![cats[0].coin.coin_id()], 3, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 3);

        // Select only the first CAT coin for the offer
        let selected_cat = &cats[0];
        let selected_amount = selected_cat.coin.amount;

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    cats: indexmap! { asset_id => selected_amount },
                    selected_coin_ids: vec![selected_cat.coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;

        // Assert the selected CAT coin is actually used in the offer
        assert!(
            unsigned_offer
                .coin_spends
                .iter()
                .any(|cs| cs.coin.coin_id() == selected_cat.coin.coin_id()),
            "Selected CAT coin should be included in the offer's coin spends"
        );

        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // Check balances: Alice started with 2000, spent 1000 on CAT issuance, received 500 from offer
        assert_eq!(alice.wallet.db.xch_balance().await?, 1500);
        assert_eq!(
            bob.wallet.db.cat_balance(asset_id).await?,
            selected_amount as u128
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_xch_with_fee_and_selected_coins() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        // Issue CAT for Bob
        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Select Alice's single coin explicitly for the offer with fee
        let coins = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(coins.len(), 1);

        let selected_coin_id = coins[0].coin_id();
        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 750,
                    fee: 250,
                    selected_coin_ids: vec![selected_coin_id],
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
            )
            .await?;

        // Assert the selected coin is actually used in the offer
        assert!(
            unsigned_offer
                .coin_spends
                .iter()
                .any(|cs| cs.coin.coin_id() == selected_coin_id),
            "Selected coin should be included in the offer's coin spends"
        );

        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        // Check balances
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(bob.wallet.db.xch_balance().await?, 750);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_xch_single_sided() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 1000,
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(bob.wallet.db.xch_balance().await?, 1000);

        Ok(())
    }

    /// Whether the transaction is valid by itself.
    fn validate(spend_bundle: SpendBundle) -> Result<(), SimulatorError> {
        let mut sim = Simulator::new();
        let coin_ids: HashSet<Bytes32> = spend_bundle
            .coin_spends
            .iter()
            .map(|coin_spend| coin_spend.coin.coin_id())
            .collect();

        for coin_spend in &spend_bundle.coin_spends {
            if !coin_ids.contains(&coin_spend.coin.parent_coin_info) {
                sim.insert_coin(coin_spend.coin);
            }
        }

        sim.new_transaction(spend_bundle).map(|_| ())
    }

    fn payment_assertions(coin_spends: &[CoinSpend]) -> anyhow::Result<HashSet<Bytes32>> {
        let mut assertions = HashSet::new();

        for coin_spend in coin_spends {
            // What the offer asks for isn't always a valid spend.
            if is_placeholder_spend(coin_spend) {
                continue;
            }

            for condition in run_conditions(&coin_spend.puzzle_reveal, &coin_spend.solution)? {
                if let Condition::AssertPuzzleAnnouncement(condition) = condition {
                    assertions.insert(condition.announcement_id);
                }
            }
        }

        Ok(assertions)
    }

    /// Takes an offer twice with different coins, and returns the payments that each one insists on,
    /// other than what the offer asks for.
    /// Everything that's received has to be shown as well.
    async fn take_twice(
        maker: &TestWallet,
        taker: &TestWallet,
        offered: Offered,
        requested: Requested,
        fee: u64,
    ) -> anyhow::Result<[HashSet<Bytes32>; 2]> {
        let received = offered.cats.len()
            + offered.nfts.len()
            + offered.options.len()
            + usize::from(offered.xch > 0);
        let offer = maker.wallet.make_offer(offered, requested, None).await?;
        let offer = maker
            .wallet
            .sign_transaction(offer, &maker.agg_sig, maker.master_sk.clone(), true)
            .await?;
        let requested = payment_assertions(&offer.coin_spends)?;
        let mut payments = [HashSet::new(), HashSet::new()];

        for payments in &mut payments {
            let taken = taker.wallet.take_offer(offer.clone(), fee).await?;
            let mut tx = taker.wallet.db.tx().await?;
            for coin_spend in &taken.spend_bundle.coin_spends {
                tx.delete_coin(coin_spend.coin.coin_id()).await?;
            }
            tx.commit().await?;
            *payments = payment_assertions(&taken.spend_bundle.coin_spends)?;
            payments.retain(|payment| !requested.contains(payment));

            let spend_bundle = sign_taken_offer(taker, taken).await?;
            validate(spend_bundle.clone())?;

            let signed = taker
                .wallet
                .find_signed_coins(&spend_bundle.coin_spends, &taker.agg_sig, None)
                .await?;
            let requested = taker
                .wallet
                .requested_transaction(spend_bundle.coin_spends, &signed)
                .await?;
            assert!(requested.unguaranteed.is_empty());
            let transaction = requested.certain;
            assert_eq!(transaction.actual_fee, Some(fee));
            let shown = transaction
                .inputs
                .iter()
                .filter(|input| !signed.contains(&input.coin_spend.coin.coin_id()))
                .flat_map(|input| &input.outputs)
                .filter(|output| {
                    let puzzle_hash = output.kind.p2_puzzle_hash();
                    puzzle_hash.unwrap_or(output.coin.puzzle_hash) == taker.puzzle_hash
                })
                .count();
            assert_eq!(shown, received);
        }

        Ok(payments)
    }

    /// Every transaction that takes an offer needs payments of its own.
    #[test(tokio::test)]
    async fn test_take_offer_twice() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(5000).await?;
        let bob = alice.next(0).await?;

        let mut tx = bob.wallet.db.tx().await?;
        tx.insert_height(1).await?;
        for _ in 0..6 {
            let coin = bob.sim.lock().await.new_coin(bob.puzzle_hash, 1000);
            tx.insert_coin(CoinState::new(coin, None, Some(1))).await?;
            tx.update_coin(coin.coin_id(), Bytes32::default(), bob.puzzle_hash)
                .await?;
        }
        tx.commit().await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        let (coin_spends, nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: None,
                    royalty_basis_points: 0,
                }],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        let (coin_spends, first_cat) = alice.wallet.issue_cat(900, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        let (coin_spends, second_cat) = alice.wallet.issue_cat(10, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, option) = alice
            .wallet
            .mint_option(
                WalletOptionMint {
                    expiration_seconds: 1 << 40,
                    underlying_type: OptionType::Xch { amount: 100 },
                    strike_type: OptionType::Xch { amount: 200 },
                },
                0,
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let option = Offered {
            options: vec![option.info.launcher_id],
            ..Default::default()
        };
        let tokens = Offered {
            cats: indexmap! { first_cat => 900, second_cat => 10 },
            ..Default::default()
        };
        let nft_and_token = Offered {
            nfts: vec![nfts[0].info.launcher_id],
            cats: indexmap! { first_cat => 900 },
            ..Default::default()
        };

        for (offered, received) in [(tokens, 2), (nft_and_token, 2), (option, 1)] {
            let requested = Requested {
                xch: 1000,
                ..Default::default()
            };
            let [first, second] = take_twice(&alice, &bob, offered, requested, 0).await?;
            assert_eq!(first.len(), received);
            assert!(first.is_disjoint(&second), "{first:?} {second:?}");
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_take_xch_offer_twice() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1010).await?;
        let mut bob = alice.next(1000).await?;

        let (coin_spends, offered_cat) = alice.wallet.issue_cat(10, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;
        let coin_spends = bob
            .wallet
            .send_cat(
                asset_id,
                vec![(bob.puzzle_hash, 500)],
                0,
                true,
                Vec::new(),
                None,
            )
            .await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let offered = Offered {
            xch: 1000,
            cats: indexmap! { offered_cat => 10 },
            ..Default::default()
        };
        let requested = Requested {
            cats: indexmap! { asset_id => RequestedCat {
                amount: 400,
                hidden_puzzle_hash: None,
            } },
            ..Default::default()
        };
        // The fee comes out of the XCH that's received.
        let [first, second] = take_twice(&alice, &bob, offered, requested, 20).await?;
        assert_eq!(first.len(), 2);
        assert!(first.is_disjoint(&second), "{first:?} {second:?}");

        Ok(())
    }

    /// Whoever has several versions of an offer can only take one of them as it is.
    #[test(tokio::test)]
    async fn test_offer_versions() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1500).await?;
        let (coin_spends, asset_id) = alice.wallet.issue_cat(500, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        alice.wallet.set_transaction_expiration(0);

        for (cat, xch) in [(100, 100), (200, 100), (100, 200), (200, 200), (100, 100)] {
            let offered = Offered {
                xch,
                cats: indexmap! { asset_id => cat },
                ..Default::default()
            };
            let requested = Requested {
                cats: indexmap! { Bytes32::default() => RequestedCat {
                    amount: 400,
                    hidden_puzzle_hash: None,
                } },
                ..Default::default()
            };
            let offer = alice.wallet.make_offer(offered, requested, None).await?;
            let sent = alice
                .wallet
                .send_cat(
                    asset_id,
                    vec![(alice.puzzle_hash, cat)],
                    xch,
                    true,
                    vec![],
                    None,
                )
                .await?;

            for coin_spends in [offer.coin_spends, sent] {
                alice
                    .wallet
                    .sign_transaction(
                        SpendBundle::new(coin_spends, Signature::default()),
                        &alice.agg_sig,
                        alice.master_sk.clone(),
                        false,
                    )
                    .await?;
            }
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_take_offer_excludes_inputs() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        // Simulate taking our own deleted offer.
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 100,
                    ..Default::default()
                },
                Requested {
                    xch: 1000,
                    ..Default::default()
                },
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        assert_canonical_offer(&offer)?;
        let result = alice.wallet.take_offer(offer, 0).await;
        assert!(
            matches!(result, Err(WalletError::InsufficientCoins { .. })),
            "taking the offer should not reuse the offer input coin"
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_take_offer_skips_injected_spend() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1001).await?;

        // Keep the injected spend distinct from the offer.
        let coins = bob.wallet.db.selectable_xch_coins().await?;
        let coin_spends = bob
            .wallet
            .split(coins.iter().map(Coin::coin_id).collect(), 2, 0)
            .await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let mut coins = bob.wallet.db.selectable_xch_coins().await?;
        coins.sort_by_key(|coin| coin.amount);
        let malicious_coin = coins[1];

        // Attacker-supplied unsigned spend hidden in the offer.
        let mut ctx = SpendContext::new();
        bob.wallet
            .spend(
                &mut ctx,
                vec![malicious_coin.coin_id()],
                &[Action::send(
                    Id::Xch,
                    alice.puzzle_hash,
                    malicious_coin.amount,
                    Memos::None,
                )],
            )
            .await?;
        let malicious_spends = ctx.take();
        assert_eq!(malicious_spends.len(), 1);

        // Bob needs no XCH input to take this offer.
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: 100,
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        let mut offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        offer.coin_spends.extend(malicious_spends);

        let taken = bob.wallet.take_offer(offer, 0).await?;
        assert!(
            !taken
                .spend_bundle
                .coin_spends
                .iter()
                .any(|coin_spend| coin_spend.coin.coin_id() == malicious_coin.coin_id()),
            "the injected spend must not be signed"
        );

        let spend_bundle = sign_taken_offer(&bob, taken).await?;
        let result = bob.sim.lock().await.new_transaction(spend_bundle);
        assert!(result.is_err());

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_cancel_offers_share_one_fee_coin() -> anyhow::Result<()> {
        // 1000 mojos back the CAT; 3 are left as a single XCH coin for fees.
        let mut alice = TestWallet::new(1003).await?;

        let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        let coin_spends = alice
            .wallet
            .split(vec![cats[0].coin.coin_id()], 2, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 2);
        let fee_coins = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(fee_coins.len(), 1);
        let fee_coin_id = fee_coins[0].coin_id();

        // Two offers of CAT only: neither holds XCH, so each cancel needs an XCH fee coin,
        // and the wallet has just one.
        let mut offers = Vec::new();

        for cat in &cats {
            let offer = alice
                .wallet
                .make_offer(
                    Offered {
                        cats: indexmap! { asset_id => cat.coin.amount },
                        selected_coin_ids: vec![cat.coin.coin_id()],
                        ..Default::default()
                    },
                    Requested {
                        xch: 1,
                        ..Default::default()
                    },
                    None,
                )
                .await?;
            offers.push(
                alice
                    .wallet
                    .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
                    .await?,
            );
        }

        // Built one by one (as cancel_offers used to), both cancels pick the same fee coin,
        // and the joined bundle spends it twice.
        let mut one_by_one = Vec::new();
        for offer in &offers {
            one_by_one.extend(alice.wallet.cancel_offer(offer.clone(), 1).await?);
        }
        assert_eq!(
            one_by_one
                .iter()
                .filter(|cs| cs.coin.coin_id() == fee_coin_id)
                .count(),
            2
        );

        // Cancelled together, the fee coin is selected once.
        let coin_spends = alice
            .wallet
            .cancel_offers(offers, Vec::new(), 2, Vec::new())
            .await?;
        let fee_coin_spends = coin_spends
            .iter()
            .filter(|cs| cs.coin.coin_id() == fee_coin_id)
            .count();
        assert_eq!(fee_coin_spends, 1);

        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        assert_eq!(alice.wallet.db.xch_balance().await?, 1);
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert!(
            alice
                .wallet
                .db
                .selectable_cat_coins(asset_id)
                .await?
                .iter()
                .all(|cat| cats
                    .iter()
                    .all(|old| old.coin.coin_id() != cat.coin.coin_id()))
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_cat_single_sided() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    cats: indexmap! { asset_id => 1000 },
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        bob.wait_for_coins().await;

        // Check balances
        assert_eq!(bob.wallet.db.cat_balance(asset_id).await?, 1000);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_take_cat_offer_without_xch_for_the_fee() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let bob = alice.next(0).await?;

        let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    cats: indexmap! { asset_id => 1000 },
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Bob gets the CAT for free, but the network fee is paid in XCH, which he doesn't have
        let error = bob
            .wallet
            .take_offer(offer, 1)
            .await
            .expect_err("the fee needs XCH");

        assert!(matches!(
            error,
            WalletError::InsufficientCoins {
                asset: CoinSelectionAsset::Xch,
                needed: 1,
                available: 0,
                ..
            }
        ));
        assert!(
            error
                .to_string()
                .contains("network fee is always paid in XCH")
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_offer_nft_single_sided() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2).await?;
        let mut bob = alice.next(0).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(Bytes32::default()),
                    royalty_basis_points: 300,
                }],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft = nfts.remove(0);

        // Create offer
        let offer = alice
            .wallet
            .make_offer(
                Offered {
                    nfts: vec![nft.info.launcher_id],
                    ..Default::default()
                },
                Requested::default(),
                None,
            )
            .await?;
        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        // Take offer
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        assert_eq!(spend_bundle.coin_spends.len(), 3);
        bob.push_bundle(spend_bundle).await?;

        // We need to wait for both wallets to sync in this case
        bob.wait_for_coins().await;

        let nft = bob
            .wallet
            .db
            .spendable_nft(nft.info.launcher_id)
            .await?
            .expect("NFT should be spendable");

        let is_spent = bob
            .sim
            .lock()
            .await
            .coin_state(nft.coin.coin_id())
            .expect("coin should exist")
            .spent_height
            .is_some();

        assert!(!is_spent);

        // Resync to make sure the NFT is spendable even if it wasn't pending previously
        bob.resync().await?;
        bob.wait_for_puzzles().await;

        // Check balances
        let nft = bob
            .wallet
            .db
            .spendable_nft(nft.info.launcher_id)
            .await?
            .expect("NFT should be spendable");

        let is_spent = bob
            .sim
            .lock()
            .await
            .coin_state(nft.coin.coin_id())
            .expect("coin should exist")
            .spent_height
            .is_some();

        assert!(!is_spent);

        Ok(())
    }

    /// When the selected coin covers the full offer amount + fee, no
    /// additional coins should be auto-selected.
    #[test(tokio::test)]
    async fn test_offer_selected_coin_covers_amount_plus_fee_no_extra() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2000).await?;
        let mut bob = alice.next(1000).await?;

        // Split into 4 coins (~500 each) so auto-selector has candidates
        let coins = alice.wallet.db.selectable_xch_coins().await?;
        let coin_spends = alice
            .wallet
            .split(coins.iter().map(Coin::coin_id).collect(), 4, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let coins = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(coins.len(), 4);

        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Pick the largest coin. Offer 300 + fee 100 = 400 total.
        // Coin (~500) has headroom above amount + fee.
        let selected_coin = coins.iter().max_by_key(|c| c.amount).copied().unwrap();
        let offer_amount = 300u64;
        let fee_amount = 100u64;
        assert!(
            selected_coin.amount >= offer_amount + fee_amount,
            "Selected coin ({}) must cover offer + fee ({})",
            selected_coin.amount,
            offer_amount + fee_amount
        );

        let all_xch_coin_ids: std::collections::HashSet<Bytes32> =
            coins.iter().map(Coin::coin_id).collect();

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: offer_amount,
                    fee: fee_amount,
                    selected_coin_ids: vec![selected_coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! {
                        asset_id => RequestedCat {
                            amount: 1000,
                            hidden_puzzle_hash: None,
                        }
                    },
                    ..Default::default()
                },
                None,
            )
            .await?;

        let xch_spends_in_offer: Vec<_> = unsigned_offer
            .coin_spends
            .iter()
            .filter(|cs| all_xch_coin_ids.contains(&cs.coin.coin_id()))
            .collect();

        assert_eq!(
            xch_spends_in_offer.len(),
            1,
            "When selected coin covers amount + fee, no extra coins should be added. \
             Found {} XCH spends: {:?}",
            xch_spends_in_offer.len(),
            xch_spends_in_offer
                .iter()
                .map(|cs| (cs.coin.coin_id(), cs.coin.amount))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            xch_spends_in_offer[0].coin.coin_id(),
            selected_coin.coin_id(),
        );

        // Verify end-to-end: offer can be taken successfully
        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);

        Ok(())
    }

    /// When the selected coin does NOT cover the offer amount + fee,
    /// it is ok for the wallet to auto-select additional coins to
    /// make up the difference.
    #[test(tokio::test)]
    #[allow(clippy::cast_precision_loss)]
    async fn test_offer_selected_coin_insufficient_allows_extra() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(5000).await?;
        let mut bob = alice.next(1000).await?;

        // Split into 5 coins (~1000 each)
        let coins = alice.wallet.db.selectable_xch_coins().await?;
        let coin_spends = alice
            .wallet
            .split(coins.iter().map(Coin::coin_id).collect(), 5, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let coins = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(coins.len(), 5);

        let (coin_spends, asset_id) = bob.wallet.issue_cat(500, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Pick one coin (~1000). Offer 900 + fee 200 = 1100 total.
        // The coin has headroom above the offer amount but NOT above amount + fee.
        let selected_coin = coins.iter().max_by_key(|c| c.amount).copied().unwrap();
        let offer_amount = (selected_coin.amount as f64 * 0.9) as u64;
        let fee_amount = (selected_coin.amount as f64 * 0.2) as u64;
        assert!(
            selected_coin.amount >= offer_amount,
            "Coin should cover the offer amount alone"
        );
        assert!(
            selected_coin.amount < offer_amount + fee_amount,
            "Coin should NOT cover offer + fee"
        );

        let all_xch_coin_ids: std::collections::HashSet<Bytes32> =
            coins.iter().map(Coin::coin_id).collect();

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: offer_amount,
                    fee: fee_amount,
                    selected_coin_ids: vec![selected_coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! {
                        asset_id => RequestedCat {
                            amount: 500,
                            hidden_puzzle_hash: None,
                        }
                    },
                    ..Default::default()
                },
                None,
            )
            .await?;

        let xch_spends_in_offer: Vec<_> = unsigned_offer
            .coin_spends
            .iter()
            .filter(|cs| all_xch_coin_ids.contains(&cs.coin.coin_id()))
            .collect();

        // Extra coins are expected when the selected coin is insufficient
        assert!(
            xch_spends_in_offer.len() > 1,
            "When selected coin doesn't cover amount + fee, additional coins \
             should be auto-selected. Found only {} XCH spend(s).",
            xch_spends_in_offer.len()
        );

        // The originally selected coin must still be among them
        assert!(
            xch_spends_in_offer
                .iter()
                .any(|cs| cs.coin.coin_id() == selected_coin.coin_id()),
            "The selected coin must be included in the offer"
        );

        // Verify end-to-end: offer can be taken successfully
        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 500);

        Ok(())
    }

    /// When the selected CAT coin covers the full offered CAT amount,
    /// no additional CAT coins should be auto-selected.
    #[test(tokio::test)]
    async fn test_offer_selected_cat_covers_amount_no_extra() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2000).await?;
        let mut bob = alice.next(1000).await?;

        // Issue CAT for Alice and split into multiple coins
        let (coin_spends, asset_id) = alice.wallet.issue_cat(2000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 1);
        let coin_spends = alice
            .wallet
            .split(vec![cats[0].coin.coin_id()], 4, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 4);
        // Each CAT coin is ~500

        // Pick the largest CAT coin. Offer 300 CATs — coin (~500) has headroom.
        let selected_cat = cats.iter().max_by_key(|c| c.coin.amount).unwrap();
        let offer_amount = 300u64;
        assert!(
            selected_cat.coin.amount >= offer_amount,
            "Selected CAT coin ({}) must cover the offered amount ({})",
            selected_cat.coin.amount,
            offer_amount
        );

        let all_cat_coin_ids: std::collections::HashSet<Bytes32> =
            cats.iter().map(|c| c.coin.coin_id()).collect();

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    cats: indexmap! { asset_id => offer_amount },
                    selected_coin_ids: vec![selected_cat.coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;

        let cat_spends_in_offer: Vec<_> = unsigned_offer
            .coin_spends
            .iter()
            .filter(|cs| all_cat_coin_ids.contains(&cs.coin.coin_id()))
            .collect();

        assert_eq!(
            cat_spends_in_offer.len(),
            1,
            "When selected CAT coin covers the offered amount, no extra CAT coins \
             should be added. Found {} CAT spends: {:?}",
            cat_spends_in_offer.len(),
            cat_spends_in_offer
                .iter()
                .map(|cs| (cs.coin.coin_id(), cs.coin.amount))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            cat_spends_in_offer[0].coin.coin_id(),
            selected_cat.coin.coin_id(),
        );

        // Verify end-to-end
        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
        assert_eq!(
            bob.wallet.db.cat_balance(asset_id).await?,
            offer_amount as u128
        );

        Ok(())
    }

    /// When the selected CAT coin does NOT cover the full offered CAT amount,
    /// it is ok for the wallet to auto-select additional CAT coins.
    #[test(tokio::test)]
    async fn test_offer_selected_cat_insufficient_allows_extra() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2000).await?;
        let mut bob = alice.next(1000).await?;

        // Issue CAT for Alice and split into multiple coins
        let (coin_spends, asset_id) = alice.wallet.issue_cat(2000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 1);
        let coin_spends = alice
            .wallet
            .split(vec![cats[0].coin.coin_id()], 4, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 4);
        // Each CAT coin is ~500

        // Pick one CAT coin (~500). Offer 800 CATs — coin is insufficient.
        let selected_cat = cats.iter().max_by_key(|c| c.coin.amount).unwrap();
        let offer_amount = 800u64;
        assert!(
            selected_cat.coin.amount < offer_amount,
            "Selected CAT coin ({}) should NOT cover the offered amount ({})",
            selected_cat.coin.amount,
            offer_amount
        );

        let all_cat_coin_ids: std::collections::HashSet<Bytes32> =
            cats.iter().map(|c| c.coin.coin_id()).collect();

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    cats: indexmap! { asset_id => offer_amount },
                    selected_coin_ids: vec![selected_cat.coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;

        let cat_spends_in_offer: Vec<_> = unsigned_offer
            .coin_spends
            .iter()
            .filter(|cs| all_cat_coin_ids.contains(&cs.coin.coin_id()))
            .collect();

        // Extra CAT coins are expected when the selected coin is insufficient
        assert!(
            cat_spends_in_offer.len() > 1,
            "When selected CAT coin doesn't cover the offered amount, additional \
             CAT coins should be auto-selected. Found only {} CAT spend(s).",
            cat_spends_in_offer.len()
        );

        // The originally selected coin must still be among them
        assert!(
            cat_spends_in_offer
                .iter()
                .any(|cs| cs.coin.coin_id() == selected_cat.coin.coin_id()),
            "The selected CAT coin must be included in the offer"
        );

        // Verify end-to-end
        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
        assert_eq!(
            bob.wallet.db.cat_balance(asset_id).await?,
            offer_amount as u128
        );

        Ok(())
    }

    /// When multiple pre-selected XCH coins together cover amount + fee (but
    /// neither alone does), no additional coins should be auto-selected.
    #[test(tokio::test)]
    async fn test_offer_multiple_selected_xch_coins_cover_amount_plus_fee_no_extra()
    -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2000).await?;
        let mut bob = alice.next(1000).await?;

        // Split into 4 coins (~500 each)
        let coins = alice.wallet.db.selectable_xch_coins().await?;
        let coin_spends = alice
            .wallet
            .split(coins.iter().map(Coin::coin_id).collect(), 4, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let coins = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(coins.len(), 4);

        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        // Pick two smallest coins. Each is ~500; together ~1000.
        // Offer 700 + fee 200 = 900. Neither coin alone covers 900, but together they do.
        let mut sorted = coins.clone();
        sorted.sort_by_key(|c| c.amount);
        let coin_a = sorted[0];
        let coin_b = sorted[1];
        let offer_amount = 700u64;
        let fee_amount = 200u64;
        let required = offer_amount + fee_amount;
        assert!(
            coin_a.amount < required,
            "coin_a ({}) should not cover amount + fee ({}) alone",
            coin_a.amount,
            required
        );
        assert!(
            coin_b.amount < required,
            "coin_b ({}) should not cover amount + fee ({}) alone",
            coin_b.amount,
            required
        );
        assert!(
            coin_a.amount + coin_b.amount >= required,
            "coin_a + coin_b ({}) must cover amount + fee ({})",
            coin_a.amount + coin_b.amount,
            required
        );

        let all_xch_coin_ids: std::collections::HashSet<Bytes32> =
            coins.iter().map(Coin::coin_id).collect();

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    xch: offer_amount,
                    fee: fee_amount,
                    selected_coin_ids: vec![coin_a.coin_id(), coin_b.coin_id()],
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! {
                        asset_id => RequestedCat {
                            amount: 1000,
                            hidden_puzzle_hash: None,
                        }
                    },
                    ..Default::default()
                },
                None,
            )
            .await?;

        let xch_spends_in_offer: Vec<_> = unsigned_offer
            .coin_spends
            .iter()
            .filter(|cs| all_xch_coin_ids.contains(&cs.coin.coin_id()))
            .collect();

        assert_eq!(
            xch_spends_in_offer.len(),
            2,
            "Only the two pre-selected XCH coins should be spent, found {}: {:?}",
            xch_spends_in_offer.len(),
            xch_spends_in_offer
                .iter()
                .map(|cs| (cs.coin.coin_id(), cs.coin.amount))
                .collect::<Vec<_>>()
        );

        let spent_ids: std::collections::HashSet<Bytes32> = xch_spends_in_offer
            .iter()
            .map(|cs| cs.coin.coin_id())
            .collect();
        assert!(spent_ids.contains(&coin_a.coin_id()));
        assert!(spent_ids.contains(&coin_b.coin_id()));

        // Verify end-to-end
        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);

        Ok(())
    }

    /// When multiple pre-selected CAT coins together cover the offered CAT amount
    /// (but neither alone does), no additional CAT coins should be auto-selected.
    #[test(tokio::test)]
    async fn test_offer_multiple_selected_cat_coins_cover_amount_no_extra() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(2000).await?;
        let mut bob = alice.next(1000).await?;

        // Issue CAT for Alice and split into 4 coins (~500 each)
        let (coin_spends, asset_id) = alice.wallet.issue_cat(2000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 1);
        let coin_spends = alice
            .wallet
            .split(vec![cats[0].coin.coin_id()], 4, 0)
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let cats = alice.wallet.db.selectable_cat_coins(asset_id).await?;
        assert_eq!(cats.len(), 4);

        // Pick two smallest CAT coins. Each is ~500; together ~1000.
        // Offer 700 CATs — neither coin alone covers 700, but together they do.
        let mut sorted = cats.clone();
        sorted.sort_by_key(|c| c.coin.amount);
        let cat_a = sorted[0];
        let cat_b = sorted[1];
        let offer_amount = 700u64;
        assert!(
            cat_a.coin.amount < offer_amount,
            "cat_a ({}) should not cover the offered amount ({}) alone",
            cat_a.coin.amount,
            offer_amount
        );
        assert!(
            cat_b.coin.amount < offer_amount,
            "cat_b ({}) should not cover the offered amount ({}) alone",
            cat_b.coin.amount,
            offer_amount
        );
        assert!(
            cat_a.coin.amount + cat_b.coin.amount >= offer_amount,
            "cat_a + cat_b ({}) must cover the offered amount ({})",
            cat_a.coin.amount + cat_b.coin.amount,
            offer_amount
        );

        let all_cat_coin_ids: std::collections::HashSet<Bytes32> =
            cats.iter().map(|c| c.coin.coin_id()).collect();

        let unsigned_offer = alice
            .wallet
            .make_offer(
                Offered {
                    cats: indexmap! { asset_id => offer_amount },
                    selected_coin_ids: vec![cat_a.coin.coin_id(), cat_b.coin.coin_id()],
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
            )
            .await?;

        let cat_spends_in_offer: Vec<_> = unsigned_offer
            .coin_spends
            .iter()
            .filter(|cs| all_cat_coin_ids.contains(&cs.coin.coin_id()))
            .collect();

        assert_eq!(
            cat_spends_in_offer.len(),
            2,
            "Only the two pre-selected CAT coins should be spent, found {}: {:?}",
            cat_spends_in_offer.len(),
            cat_spends_in_offer
                .iter()
                .map(|cs| (cs.coin.coin_id(), cs.coin.amount))
                .collect::<Vec<_>>()
        );

        let spent_ids: std::collections::HashSet<Bytes32> = cat_spends_in_offer
            .iter()
            .map(|cs| cs.coin.coin_id())
            .collect();
        assert!(spent_ids.contains(&cat_a.coin.coin_id()));
        assert!(spent_ids.contains(&cat_b.coin.coin_id()));

        // Verify end-to-end
        let offer = alice
            .wallet
            .sign_transaction(
                unsigned_offer,
                &alice.agg_sig,
                alice.master_sk.clone(),
                true,
            )
            .await?;
        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;
        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;
        assert_eq!(
            bob.wallet.db.cat_balance(asset_id).await?,
            offer_amount as u128
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pre_split_offer_xch_for_cat() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let (coin_spends, asset_id) = bob.wallet.issue_cat(1000, 0, None).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        let PreSplitOffer {
            offer,
            split_coin_spends,
        } = alice
            .wallet
            .make_pre_split_offer(
                Offered {
                    xch: 300,
                    fee: 50,
                    ..Default::default()
                },
                Requested {
                    cats: indexmap! { asset_id => RequestedCat { amount: 1000, hidden_puzzle_hash: None } },
                    ..Default::default()
                },
                None,
                10,
            )
            .await?;

        let split_coin_spends = split_coin_spends.expect("the 1000 coin should be split");

        // The offer only spends a coin of the amount it offers plus its fee.
        let mut allocator = Allocator::new();
        let parsed = Offer::from_spend_bundle(&mut allocator, &offer)?;
        let offered_coins = parsed
            .cancellable_coin_spends()?
            .into_iter()
            .map(|coin_spend| coin_spend.coin)
            .collect::<Vec<_>>();
        assert_eq!(offered_coins.len(), 1);
        assert_eq!(offered_coins[0].amount, 350);
        assert_eq!(
            offered_coins[0].parent_coin_info,
            split_coin_spends[0].coin.coin_id()
        );

        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        alice.transact(split_coin_spends).await?;
        alice.wait_for_coins().await;

        // Everything but the offered coin and the split fee is change.
        assert_eq!(alice.wallet.db.xch_balance().await?, 990);

        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 1000);
        assert_eq!(alice.wallet.db.xch_balance().await?, 640);
        assert_eq!(bob.wallet.db.xch_balance().await?, 300);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pre_split_offer_cat_for_xch() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1010).await?;
        let mut bob = alice.next(500).await?;

        let (coin_spends, asset_id) = alice.wallet.issue_cat(1000, 0, None).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let PreSplitOffer {
            offer,
            split_coin_spends,
        } = alice
            .wallet
            .make_pre_split_offer(
                Offered {
                    cats: indexmap! { asset_id => 400 },
                    ..Default::default()
                },
                Requested {
                    xch: 500,
                    ..Default::default()
                },
                None,
                10,
            )
            .await?;

        let split_coin_spends = split_coin_spends.expect("the 1000 CAT coin should be split");

        let mut allocator = Allocator::new();
        let parsed = Offer::from_spend_bundle(&mut allocator, &offer)?;
        let offered_amounts = parsed
            .cancellable_coin_spends()?
            .into_iter()
            .map(|coin_spend| coin_spend.coin.amount)
            .collect::<Vec<_>>();
        assert_eq!(offered_amounts, vec![400]);

        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        alice.transact(split_coin_spends).await?;
        alice.wait_for_coins().await;

        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        assert_eq!(bob.wallet.db.cat_balance(asset_id).await?, 400);
        assert_eq!(alice.wallet.db.cat_balance(asset_id).await?, 600);
        assert_eq!(alice.wallet.db.xch_balance().await?, 500);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pre_split_offer_nft_keeps_nft_and_splits_fee() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1001).await?;
        let mut bob = alice.next(0).await?;

        let (coin_spends, did) = alice.wallet.create_did(0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let (coin_spends, mut nfts) = alice
            .wallet
            .bulk_mint_nfts(
                0,
                did.info.launcher_id,
                vec![WalletNftMint {
                    metadata: NftMetadata::default(),
                    p2_puzzle_hash: None,
                    royalty_puzzle_hash: Some(Bytes32::default()),
                    royalty_basis_points: 0,
                }],
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        let nft = nfts.remove(0);

        let PreSplitOffer {
            offer,
            split_coin_spends,
        } = alice
            .wallet
            .make_pre_split_offer(
                Offered {
                    nfts: vec![nft.info.launcher_id],
                    fee: 100,
                    ..Default::default()
                },
                Requested::default(),
                None,
                0,
            )
            .await?;

        let split_coin_spends = split_coin_spends.expect("the fee coin should be split");

        // The NFT isn't part of the split, only the coin paying the offer's fee.
        assert!(
            split_coin_spends
                .iter()
                .all(|coin_spend| coin_spend.coin != nft.coin)
        );

        let mut allocator = Allocator::new();
        let parsed = Offer::from_spend_bundle(&mut allocator, &offer)?;
        let mut offered_amounts = parsed
            .cancellable_coin_spends()?
            .into_iter()
            .map(|coin_spend| coin_spend.coin.amount)
            .collect::<Vec<_>>();
        offered_amounts.sort_unstable();
        assert_eq!(offered_amounts, vec![1, 100]);

        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        alice.transact(split_coin_spends).await?;
        alice.wait_for_coins().await;

        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;

        assert!(
            bob.wallet
                .db
                .spendable_nft(nft.info.launcher_id)
                .await?
                .is_some()
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_pre_split_offer_exact_coins_skip_split() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        let PreSplitOffer {
            split_coin_spends, ..
        } = alice
            .wallet
            .make_pre_split_offer(
                Offered {
                    xch: 900,
                    fee: 100,
                    ..Default::default()
                },
                Requested {
                    xch: 1,
                    ..Default::default()
                },
                None,
                10,
            )
            .await?;

        assert!(split_coin_spends.is_none());

        Ok(())
    }
    #[test(tokio::test)]
    async fn test_pre_split_offer_change_matches_offered_amount() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1).await?;

        // Splitting 500 from the 1000 coin leaves 500 of change, which would be an identical
        // coin to the split coin if they were made from the same coin.
        let PreSplitOffer {
            offer,
            split_coin_spends,
        } = alice
            .wallet
            .make_pre_split_offer(
                Offered {
                    xch: 500,
                    ..Default::default()
                },
                Requested {
                    xch: 1,
                    ..Default::default()
                },
                None,
                0,
            )
            .await?;

        let split_coin_spends = split_coin_spends.expect("the 1000 coin should be split");

        // The action system makes one of them from an intermediate coin instead.
        assert_eq!(split_coin_spends.len(), 2);

        let mut allocator = Allocator::new();
        let parsed = Offer::from_spend_bundle(&mut allocator, &offer)?;
        let offered_amounts = parsed
            .cancellable_coin_spends()?
            .into_iter()
            .map(|coin_spend| coin_spend.coin.amount)
            .collect::<Vec<_>>();
        assert_eq!(offered_amounts, vec![500]);

        let offer = alice
            .wallet
            .sign_transaction(offer, &alice.agg_sig, alice.master_sk.clone(), true)
            .await?;

        alice.transact(split_coin_spends).await?;
        alice.wait_for_coins().await;

        assert_canonical_offer(&offer)?;
        let offer = bob.wallet.take_offer(offer, 0).await?;
        let spend_bundle = sign_taken_offer(&bob, offer).await?;
        bob.push_bundle(spend_bundle).await?;

        bob.wait_for_coins().await;
        alice.wait_for_puzzles().await;

        assert_eq!(alice.wallet.db.xch_balance().await?, 501);
        assert_eq!(bob.wallet.db.xch_balance().await?, 500);

        Ok(())
    }
}
