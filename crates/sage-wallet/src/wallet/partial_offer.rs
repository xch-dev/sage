use std::{
    num::NonZeroU64,
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    driver::{
        PartialOffer, PartialOfferAsset, PartialOfferBundle, PartialOfferInfo, encode_partial_offer,
    },
    prelude::*,
};
use sage_database::{OfferStatus, PartialOfferRow};

use crate::{Wallet, WalletError, WalletPeer};

/// The most fills that are followed when looking for the latest coin of a partial offer.
const MAX_PARTIAL_OFFER_FILLS: usize = 10_000;

/// What the wallet offers in a new partial offer, and on which terms.
#[derive(Debug, Clone)]
pub struct PartialOfferRequest {
    /// The CAT to offer, or [`None`] for XCH.
    pub offered_asset_id: Option<Bytes32>,
    /// The amount to lock in the offer coin.
    pub offered_amount: u64,
    pub requested_asset: PartialOfferAsset,
    /// The amount of the requested asset that fills the whole offer, which sets the price.
    pub requested_amount: u64,
    /// The least of the requested asset that each fill must pay.
    pub min_requested_amount: Option<u64>,
    pub expires_at: Option<u64>,
    /// The blockchain fee that each fill must pay.
    pub required_fee: Option<u64>,
    /// The fee of the transaction that creates the offer coin.
    pub fee: u64,
    pub selected_coin_ids: Vec<Bytes32>,
}

/// The unsigned transaction which creates a partial offer coin.
#[derive(Debug, Clone)]
pub struct MadePartialOffer {
    pub coin_spends: Vec<CoinSpend>,
    pub partial_offer: PartialOffer,
}

/// How a spend of a partial offer coin changed the offer.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum PartialOfferSpend {
    /// Someone took part or all of what the coin held.
    Fill {
        info: PartialOfferInfo,
        /// The amount of the requested asset that was paid to the maker.
        requested_amount: u64,
        /// The amount of the offered asset that was released.
        offered_amount: u64,
        /// The coin that was recreated with what remains, unless the offer was used up.
        child: Option<PartialOffer>,
        /// The offer string for the recreated coin.
        encoded_child: Option<String>,
    },
    /// The coin was spent some other way, which only the maker can do, so the offer is over.
    ClawBack,
}

/// Where a shared partial offer stands on chain.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::large_enum_variant)]
pub enum ResolvedPartialOffer {
    /// The coin that the offer string describes isn't on chain (yet).
    Unconfirmed,
    /// The latest coin of the offer, which is unspent.
    Active(PartialOffer),
    /// The offer was used up.
    Completed,
    /// The maker clawed the offer back.
    Cancelled,
}

/// Encodes the `partial1...` string of a partial offer coin that's already on chain.
pub fn encode_partial_offer_coin(partial_offer: PartialOffer) -> Result<String, WalletError> {
    let mut ctx = SpendContext::new();
    let spend_bundle = PartialOfferBundle::from_coin(partial_offer).to_spend_bundle(&mut ctx)?;
    Ok(encode_partial_offer(&spend_bundle)?)
}

/// Parses the spend of a coin of a partial offer that the wallet tracks.
///
/// Only a fill of an offer with the tracked maker and assets (and terms, if they're known)
/// counts as one, so that a coin which merely claimed to be this offer can't record fills.
pub fn parse_partial_offer_spend(
    coin: Coin,
    puzzle_reveal: &Program,
    solution: &Program,
    row: &PartialOfferRow,
) -> PartialOfferSpend {
    parse_fill(coin, puzzle_reveal, solution, row)
        .ok()
        .flatten()
        .unwrap_or(PartialOfferSpend::ClawBack)
}

fn parse_fill(
    coin: Coin,
    puzzle_reveal: &Program,
    solution: &Program,
    row: &PartialOfferRow,
) -> Result<Option<PartialOfferSpend>, WalletError> {
    let mut allocator = Allocator::new();

    let puzzle = puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);
    let solution = solution.to_clvm(&mut allocator)?;

    let Some((partial_offer, requested_amount)) = PartialOffer::parse(
        &allocator,
        coin,
        puzzle,
        solution,
        Some(row.requested_asset),
    )?
    else {
        return Ok(None);
    };

    let info = partial_offer.info;

    if info.maker_puzzle_hash != row.maker_puzzle_hash
        || info.offered_asset != row.offered_asset
        || info.requested_asset != row.requested_asset
        || row.info.is_some_and(|known| known != info)
    {
        return Ok(None);
    }

    let offered_amount = partial_offer.offered_amount(requested_amount)?;
    let child = partial_offer.child(requested_amount);

    Ok(Some(PartialOfferSpend::Fill {
        info,
        requested_amount,
        offered_amount,
        child,
        encoded_child: child.map(encode_partial_offer_coin).transpose()?,
    }))
}

/// Follows a partial offer from the coin in its offer string to the coin that holds what's
/// left of it now, since the string is only rewritten by the maker's wallet.
pub async fn resolve_partial_offer(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    mut partial_offer: PartialOffer,
) -> Result<ResolvedPartialOffer, WalletError> {
    for _ in 0..MAX_PARTIAL_OFFER_FILLS {
        let coin_id = partial_offer.coin.coin_id();

        let Some(coin_state) = peer.fetch_optional_coin(coin_id, genesis_challenge).await? else {
            return Ok(ResolvedPartialOffer::Unconfirmed);
        };

        // A peer answers for the coin id it was asked about, but the coin itself is checked too.
        if coin_state.coin != partial_offer.coin || coin_state.created_height.is_none() {
            return Ok(ResolvedPartialOffer::Unconfirmed);
        }

        let Some(spent_height) = coin_state.spent_height else {
            return Ok(ResolvedPartialOffer::Active(partial_offer));
        };

        let (puzzle_reveal, solution) = peer.fetch_puzzle_solution(coin_id, spent_height).await?;

        let mut allocator = Allocator::new();
        let puzzle = puzzle_reveal.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle);
        let solution = solution.to_clvm(&mut allocator)?;

        let Ok(Some((parsed, requested_amount))) = PartialOffer::parse(
            &allocator,
            partial_offer.coin,
            puzzle,
            solution,
            Some(partial_offer.info.requested_asset),
        ) else {
            return Ok(ResolvedPartialOffer::Cancelled);
        };

        if parsed.info != partial_offer.info {
            return Ok(ResolvedPartialOffer::Cancelled);
        }

        let Some(child) = parsed.child(requested_amount) else {
            return Ok(ResolvedPartialOffer::Completed);
        };

        partial_offer = child;
    }

    Err(WalletError::TooManyPartialOfferFills)
}

impl Wallet {
    /// Builds the transaction that locks the offered asset in a new partial offer coin, with
    /// the wallet's change address as the maker.
    pub async fn make_partial_offer(
        &self,
        request: PartialOfferRequest,
    ) -> Result<MadePartialOffer, WalletError> {
        let (Some(offered_amount), Some(requested_amount)) = (
            NonZeroU64::new(request.offered_amount),
            NonZeroU64::new(request.requested_amount),
        ) else {
            return Err(WalletError::InvalidPartialOffer(
                "the offered and requested amounts can't be zero",
            ));
        };

        let offered_asset = if let Some(asset_id) = request.offered_asset_id {
            let Some(asset) = self.db.asset(asset_id).await? else {
                return Err(WalletError::MissingAsset(asset_id));
            };

            PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash: asset.hidden_puzzle_hash,
            }
        } else {
            PartialOfferAsset::Xch
        };

        if offered_asset == request.requested_asset {
            return Err(WalletError::InvalidPartialOffer(
                "the offered and requested assets must be different",
            ));
        }

        let maker_puzzle_hash = self.change_p2_puzzle_hash().await?;

        let mut info = PartialOfferInfo::from_amounts(
            offered_asset,
            request.requested_asset,
            maker_puzzle_hash,
            offered_amount,
            requested_amount,
        );

        if let Some(min_requested_amount) = request.min_requested_amount {
            let Some(min_requested_amount) = NonZeroU64::new(min_requested_amount) else {
                return Err(WalletError::InvalidPartialOffer(
                    "the minimum fill can't be zero",
                ));
            };

            if min_requested_amount > requested_amount {
                return Err(WalletError::InvalidPartialOffer(
                    "the minimum fill is more than the requested amount",
                ));
            }

            info = info.with_min_requested_amount(min_requested_amount);
        }

        if let Some(expires_at) = request.expires_at {
            // The database stores timestamps as an i64.
            if i64::try_from(expires_at).is_err() {
                return Err(WalletError::InvalidPartialOffer(
                    "the expiration is too far away",
                ));
            }

            info = info.with_expiration(expires_at);
        }

        if let Some(required_fee) = request.required_fee.filter(|fee| *fee > 0) {
            info = info.with_required_fee(required_fee);
        }

        let mut ctx = SpendContext::new();

        let memos = info.creation_memos(&mut ctx)?;
        let id = request.offered_asset_id.map_or(Id::Xch, Id::Existing);

        self.spend(
            &mut ctx,
            request.selected_coin_ids,
            &[
                Action::fee(request.fee),
                Action::send(id, info.p2_puzzle_hash(), request.offered_amount, memos),
            ],
        )
        .await?;

        let coin_spends = ctx.take();

        // This also checks that the offer coin is safe to share: it's the only one the
        // transaction creates, and it has the memos it's found by.
        let bundle = PartialOfferBundle::from_maker_spend_bundle(
            &mut ctx,
            SpendBundle::new(coin_spends.clone(), Signature::default()),
            info,
        )?;

        Ok(MadePartialOffer {
            coin_spends,
            partial_offer: *bundle.partial_offer(),
        })
    }

    /// Saves a partial offer that this wallet made, with the terms that only this wallet knows,
    /// and returns its offer string.
    ///
    /// This comes before the transaction which creates its coin is submitted, so that the terms
    /// can't be lost once the coin exists. The coin is then matched to the offer as it's
    /// inserted, the same way as when it's found on chain.
    pub async fn save_partial_offer(
        &self,
        partial_offer: PartialOffer,
    ) -> Result<String, WalletError> {
        let info = partial_offer.info;
        let offer_id = partial_offer.coin.coin_id();
        let encoded_offer = encode_partial_offer_coin(partial_offer)?;

        let mut tx = self.db.tx().await?;

        tx.insert_partial_offer(&PartialOfferRow {
            offer_id,
            coin_id: Some(offer_id),
            offered_asset: info.offered_asset,
            requested_asset: info.requested_asset,
            maker_puzzle_hash: info.maker_puzzle_hash,
            initial_amount: partial_offer.coin.amount,
            info: Some(info),
            status: OfferStatus::Pending,
            encoded_offer: Some(encoded_offer.clone()),
            inserted_timestamp: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        })
        .await?;
        tx.insert_partial_offer_p2_puzzle(&info).await?;

        tx.commit().await?;

        Ok(encoded_offer)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chia_wallet_sdk::driver::decode_partial_offer;
    use sage_database::OfferStatus;
    use test_log::test;

    use crate::{SyncEvent, TakenOffer, TestWallet};

    use super::*;

    /// One side of a partial offer in a test: XCH, a CAT, or a revocable CAT.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum TestAsset {
        Xch,
        Cat,
        RevocableCat,
    }

    /// Issues 1000 of the asset to the wallet, unless it's XCH, which the wallet starts with.
    async fn issue(wallet: &mut TestWallet, asset: TestAsset) -> anyhow::Result<PartialOfferAsset> {
        let hidden_puzzle_hash = match asset {
            TestAsset::Xch => return Ok(PartialOfferAsset::Xch),
            TestAsset::Cat => None,
            TestAsset::RevocableCat => Some(Bytes32::new([7; 32])),
        };

        let (coin_spends, asset_id) = wallet
            .wallet
            .issue_cat_with_hidden_puzzle_hash(1000, 0, None, hidden_puzzle_hash)
            .await?;
        wallet.transact(coin_spends).await?;
        wallet.wait_for_coins().await;

        Ok(PartialOfferAsset::Cat {
            asset_id,
            hidden_puzzle_hash,
        })
    }

    fn asset_id(asset: PartialOfferAsset) -> Option<Bytes32> {
        match asset {
            PartialOfferAsset::Xch => None,
            PartialOfferAsset::Cat { asset_id, .. } => Some(asset_id),
        }
    }

    async fn balance(wallet: &TestWallet, asset: PartialOfferAsset) -> anyhow::Result<u128> {
        Ok(match asset_id(asset) {
            None => wallet.wallet.db.xch_balance().await?,
            Some(asset_id) => wallet.wallet.db.cat_balance(asset_id).await?,
        })
    }

    async fn selectable(wallet: &TestWallet, asset: PartialOfferAsset) -> anyhow::Result<u64> {
        let coins = match asset_id(asset) {
            None => wallet.wallet.db.selectable_xch_coins().await?,
            Some(asset_id) => wallet
                .wallet
                .db
                .selectable_cat_coins(asset_id)
                .await?
                .into_iter()
                .map(|cat| cat.coin)
                .collect(),
        };

        Ok(coins.into_iter().map(|coin| coin.amount).sum())
    }

    fn request(
        offered: PartialOfferAsset,
        offered_amount: u64,
        requested: PartialOfferAsset,
        requested_amount: u64,
    ) -> PartialOfferRequest {
        PartialOfferRequest {
            offered_asset_id: asset_id(offered),
            offered_amount,
            requested_asset: requested,
            requested_amount,
            min_requested_amount: None,
            expires_at: None,
            required_fee: None,
            fee: 0,
            selected_coin_ids: Vec::new(),
        }
    }

    /// Submits the transaction that creates a partial offer, without saving its terms, as if
    /// it was made for this wallet by something else.
    async fn create(
        wallet: &mut TestWallet,
        request: PartialOfferRequest,
    ) -> anyhow::Result<PartialOffer> {
        let made = wallet.wallet.make_partial_offer(request).await?;
        wallet.transact(made.coin_spends).await?;
        Ok(made.partial_offer)
    }

    /// Makes a partial offer the way the wallet does, and waits for it to become active.
    async fn make(
        wallet: &mut TestWallet,
        request: PartialOfferRequest,
    ) -> anyhow::Result<PartialOffer> {
        let made = wallet.wallet.make_partial_offer(request).await?;
        let partial_offer = made.partial_offer;

        wallet.wallet.save_partial_offer(partial_offer).await?;
        wallet.transact(made.coin_spends).await?;

        assert_eq!(
            next_status(wallet, partial_offer.coin.coin_id()).await,
            OfferStatus::Active
        );

        Ok(partial_offer)
    }

    /// Fills the partial offer from its current coin, and returns the coin that's left.
    async fn fill(
        taker: &mut TestWallet,
        partial_offer: &PartialOffer,
        requested_amount: u64,
    ) -> anyhow::Result<Option<PartialOffer>> {
        let TakenOffer {
            offer,
            spend_bundle,
        } = taker
            .wallet
            .take_partial_offer(
                &PartialOfferBundle::from_coin(*partial_offer),
                requested_amount,
                0,
            )
            .await?;

        let spend_bundle = taker
            .wallet
            .sign_transaction(spend_bundle, &taker.agg_sig, taker.master_sk.clone(), false)
            .await?;

        taker.push_bundle(offer.take(spend_bundle)).await?;
        taker.wait_for_coins().await;

        Ok(partial_offer.child(requested_amount))
    }

    /// Waits for the offer's status to be reported, and returns it.
    async fn next_status(wallet: &mut TestWallet, offer_id: Bytes32) -> OfferStatus {
        let status = Cell::new(None);

        wallet
            .consume_until(|event| {
                if let SyncEvent::OfferUpdated {
                    offer_id: updated_id,
                    status: updated_status,
                } = event
                    && updated_id == offer_id
                {
                    status.set(Some(updated_status));
                    return true;
                }

                false
            })
            .await;

        status.get().expect("status should be set")
    }

    async fn row(wallet: &TestWallet, offer_id: Bytes32) -> anyhow::Result<PartialOfferRow> {
        Ok(wallet
            .wallet
            .db
            .partial_offer(offer_id)
            .await?
            .expect("the partial offer should be saved"))
    }

    /// The coin that the offer's saved string describes.
    fn encoded_coin(row: &PartialOfferRow) -> anyhow::Result<Coin> {
        let spend_bundle = decode_partial_offer(
            row.encoded_offer
                .as_deref()
                .expect("the offer should have a string"),
        )?;

        let mut allocator = Allocator::new();
        let bundle = PartialOfferBundle::from_spend_bundle(&mut allocator, &spend_bundle)?;

        assert!(bundle.spend_bundle().coin_spends.is_empty());

        Ok(bundle.partial_offer().coin)
    }

    /// Makes an offer of 600 for 300, fills it in three parts, and checks every step.
    async fn fill_in_parts(offered: TestAsset, requested: TestAsset) -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let offered = issue(&mut alice, offered).await?;
        let requested = issue(&mut bob, requested).await?;

        let alice_requested = balance(&alice, requested).await?;
        let bob_offered = balance(&bob, offered).await?;

        let partial_offer = make(&mut alice, request(offered, 600, requested, 300)).await?;
        let offer_id = partial_offer.coin.coin_id();

        // The funds are locked in the offer, so they can't be spent on anything else.
        assert_eq!(selectable(&alice, offered).await?, 400);
        assert_eq!(balance(&alice, offered).await?, 1000);

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.coin_id, Some(offer_id));
        assert_eq!(saved.info, Some(partial_offer.info));
        assert_eq!(saved.initial_amount, 600);
        assert_eq!(encoded_coin(&saved)?, partial_offer.coin);

        // A first fill of a third of the offer.
        let partial_offer = fill(&mut bob, &partial_offer, 100)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        assert_eq!(balance(&alice, requested).await?, alice_requested + 100);
        assert_eq!(balance(&bob, offered).await?, bob_offered + 200);
        assert_eq!(balance(&alice, offered).await?, 800);
        assert_eq!(selectable(&alice, offered).await?, 400);

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.coin_id, Some(partial_offer.coin.coin_id()));
        assert_eq!(saved.status, OfferStatus::Active);
        assert_eq!(encoded_coin(&saved)?, partial_offer.coin);

        // A second fill.
        let partial_offer = fill(&mut bob, &partial_offer, 50)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.coin_id, Some(partial_offer.coin.coin_id()));
        assert_eq!(encoded_coin(&saved)?, partial_offer.coin);

        // The last fill takes everything that's left.
        assert_eq!(partial_offer.max_requested_amount(), Some(150));
        assert!(fill(&mut bob, &partial_offer, 150).await?.is_none());
        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Completed
        );

        assert_eq!(balance(&alice, requested).await?, alice_requested + 300);
        assert_eq!(balance(&bob, offered).await?, bob_offered + 600);
        assert_eq!(balance(&alice, offered).await?, 400);
        assert_eq!(selectable(&alice, offered).await?, 400);

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.coin_id, None);
        assert_eq!(saved.status, OfferStatus::Completed);

        let fills = alice.wallet.db.partial_offer_fills(offer_id).await?;
        assert_eq!(
            fills
                .iter()
                .map(|fill| (fill.requested_amount, fill.offered_amount))
                .collect::<Vec<_>>(),
            [(100, 200), (50, 100), (150, 300)]
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_xch_for_cat() -> anyhow::Result<()> {
        Box::pin(fill_in_parts(TestAsset::Xch, TestAsset::Cat)).await
    }

    #[test(tokio::test)]
    async fn test_partial_offer_cat_for_xch() -> anyhow::Result<()> {
        Box::pin(fill_in_parts(TestAsset::Cat, TestAsset::Xch)).await
    }

    #[test(tokio::test)]
    async fn test_partial_offer_cat_for_cat() -> anyhow::Result<()> {
        Box::pin(fill_in_parts(TestAsset::Cat, TestAsset::Cat)).await
    }

    #[test(tokio::test)]
    async fn test_partial_offer_revocable_cat_for_xch() -> anyhow::Result<()> {
        Box::pin(fill_in_parts(TestAsset::RevocableCat, TestAsset::Xch)).await
    }

    #[test(tokio::test)]
    async fn test_partial_offer_xch_for_revocable_cat() -> anyhow::Result<()> {
        Box::pin(fill_in_parts(TestAsset::Xch, TestAsset::RevocableCat)).await
    }

    #[test(tokio::test)]
    async fn test_partial_offer_claw_back() -> anyhow::Result<()> {
        for offered in [TestAsset::Xch, TestAsset::Cat] {
            let mut alice = TestWallet::new(1000).await?;
            let mut bob = alice.next(1000).await?;

            let offered = issue(&mut alice, offered).await?;
            let requested = if offered == PartialOfferAsset::Xch {
                issue(&mut bob, TestAsset::Cat).await?
            } else {
                PartialOfferAsset::Xch
            };

            let partial_offer = make(&mut alice, request(offered, 600, requested, 300)).await?;
            let offer_id = partial_offer.coin.coin_id();

            let partial_offer = fill(&mut bob, &partial_offer, 100)
                .await?
                .expect("the offer should have funds left");
            assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

            // What's left is clawed back from the coin that the fill recreated.
            let coin_spends = alice
                .wallet
                .cancel_offers(
                    Vec::new(),
                    vec![partial_offer.coin.coin_id()],
                    0,
                    Vec::new(),
                )
                .await?;
            alice.transact(coin_spends).await?;

            assert_eq!(
                next_status(&mut alice, offer_id).await,
                OfferStatus::Cancelled
            );

            let saved = row(&alice, offer_id).await?;
            assert_eq!(saved.coin_id, None);
            assert_eq!(saved.status, OfferStatus::Cancelled);

            assert_eq!(balance(&alice, offered).await?, 800);
            assert_eq!(selectable(&alice, offered).await?, 800);
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_expires() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let requested = issue(&mut bob, TestAsset::Cat).await?;

        let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 3;

        let partial_offer = make(
            &mut alice,
            PartialOfferRequest {
                expires_at: Some(expires_at),
                ..request(PartialOfferAsset::Xch, 600, requested, 300)
            },
        )
        .await?;
        let offer_id = partial_offer.coin.coin_id();

        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Expired
        );

        // The funds stay locked in the expired offer until it's clawed back.
        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.coin_id, Some(offer_id));
        assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 400);

        let coin_spends = alice
            .wallet
            .cancel_offers(Vec::new(), vec![offer_id], 0, Vec::new())
            .await?;
        alice.transact(coin_spends).await?;

        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );
        assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 1000);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_minimum_fill_and_required_fee() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let requested = issue(&mut bob, TestAsset::Cat).await?;

        let partial_offer = make(
            &mut alice,
            PartialOfferRequest {
                min_requested_amount: Some(50),
                required_fee: Some(10),
                ..request(PartialOfferAsset::Xch, 600, requested, 300)
            },
        )
        .await?;
        let offer_id = partial_offer.coin.coin_id();

        assert!(fill(&mut bob, &partial_offer, 49).await.is_err());

        // The fee that the offer requires is paid by the taker, on top of what's taken.
        fill(&mut bob, &partial_offer, 50).await?;
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        // Issuing the CAT used up all of the XCH that the taker had.
        assert_eq!(bob.wallet.db.xch_balance().await?, 100 - 10);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_found_on_chain() -> anyhow::Result<()> {
        for offered in [TestAsset::Xch, TestAsset::Cat] {
            let mut alice = TestWallet::new(1000).await?;
            let mut bob = alice.next(1000).await?;

            let offered = issue(&mut alice, offered).await?;
            let requested = if offered == PartialOfferAsset::Xch {
                issue(&mut bob, TestAsset::Cat).await?
            } else {
                PartialOfferAsset::Xch
            };

            // The offer is created without the wallet being told its terms.
            let partial_offer = create(&mut alice, request(offered, 600, requested, 300)).await?;
            let offer_id = partial_offer.coin.coin_id();

            assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

            // It's listed from its memos, but they don't prove anything about the coin, so
            // it isn't counted or spendable.
            let saved = row(&alice, offer_id).await?;
            assert_eq!(saved.info, None);
            assert_eq!(saved.encoded_offer, None);
            assert_eq!(saved.offered_asset, offered);
            assert_eq!(saved.requested_asset, requested);
            assert_eq!(saved.initial_amount, 600);
            assert_eq!(balance(&alice, offered).await?, 400);

            // The first fill reveals the terms.
            let partial_offer = fill(&mut bob, &partial_offer, 100)
                .await?
                .expect("the offer should have funds left");
            assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

            let saved = row(&alice, offer_id).await?;
            assert_eq!(saved.info, Some(partial_offer.info));
            assert_eq!(saved.coin_id, Some(partial_offer.coin.coin_id()));
            assert_eq!(encoded_coin(&saved)?, partial_offer.coin);
            assert_eq!(balance(&alice, offered).await?, 800);

            // Now that the terms are known, what's left can be clawed back.
            let coin_spends = alice
                .wallet
                .cancel_offers(
                    Vec::new(),
                    vec![partial_offer.coin.coin_id()],
                    0,
                    Vec::new(),
                )
                .await?;
            alice.transact(coin_spends).await?;

            assert_eq!(
                next_status(&mut alice, offer_id).await,
                OfferStatus::Cancelled
            );
            assert_eq!(selectable(&alice, offered).await?, 800);
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_restored_after_resync() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        // The offer is of a CAT, so that the XCH which the wallet finds when it first syncs
        // doesn't depend on how far it has followed the offer.
        let offered = issue(&mut alice, TestAsset::Cat).await?;

        let partial_offer = make(
            &mut alice,
            request(offered, 600, PartialOfferAsset::Xch, 300),
        )
        .await?;
        let offer_id = partial_offer.coin.coin_id();

        let partial_offer = fill(&mut bob, &partial_offer, 100)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        let partial_offer = fill(&mut bob, &partial_offer, 50)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        // A wallet with an empty database finds the offer and follows its fills.
        alice.resync().await?;

        loop {
            assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

            if row(&alice, offer_id).await?.coin_id == Some(partial_offer.coin.coin_id()) {
                break;
            }
        }

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.info, Some(partial_offer.info));
        assert_eq!(saved.initial_amount, 600);
        assert_eq!(encoded_coin(&saved)?, partial_offer.coin);

        let fills = alice.wallet.db.partial_offer_fills(offer_id).await?;
        assert_eq!(
            fills
                .iter()
                .map(|fill| (fill.requested_amount, fill.offered_amount))
                .collect::<Vec<_>>(),
            [(100, 200), (50, 100)]
        );

        assert_eq!(balance(&alice, offered).await?, 700);
        assert_eq!(selectable(&alice, offered).await?, 400);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_fake_partial_offer_is_not_verified() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let info = PartialOfferInfo::from_amounts(
            PartialOfferAsset::Xch,
            PartialOfferAsset::Cat {
                asset_id: Bytes32::new([3; 32]),
                hidden_puzzle_hash: None,
            },
            alice.puzzle_hash,
            NonZeroU64::new(600).expect("nonzero"),
            NonZeroU64::new(300).expect("nonzero"),
        );

        // Anyone can send a coin with the memos of a partial offer made by the wallet, to a
        // puzzle hash that isn't a partial offer at all.
        let mut ctx = SpendContext::new();
        let memos = info.creation_memos(&mut ctx)?;
        bob.wallet
            .spend(
                &mut ctx,
                Vec::new(),
                &[Action::send(Id::Xch, Bytes32::new([9; 32]), 600, memos)],
            )
            .await?;
        bob.transact(ctx.take()).await?;
        bob.wait_for_coins().await;

        alice.wait_for_puzzles().await;

        let offers = alice.wallet.db.partial_offers(None).await?;
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].info, None);
        assert_eq!(offers[0].encoded_offer, None);

        // The coin isn't the wallet's, whatever its memos say.
        assert_eq!(alice.wallet.db.xch_balance().await?, 1000);
        assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 1000);

        // Without terms that produce the coin's puzzle hash, it can't be clawed back.
        assert!(
            alice
                .wallet
                .cancel_offers(Vec::new(), vec![offers[0].offer_id], 0, Vec::new())
                .await
                .is_err()
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_own_cat_with_partial_offer_memos_stays_spendable() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let PartialOfferAsset::Cat { asset_id, .. } = issue(&mut bob, TestAsset::Cat).await? else {
            unreachable!("a CAT was issued");
        };

        let info = PartialOfferInfo::from_amounts(
            PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash: None,
            },
            PartialOfferAsset::Xch,
            alice.hardened_puzzle_hash,
            NonZeroU64::new(600).expect("nonzero"),
            NonZeroU64::new(300).expect("nonzero"),
        );

        // A CAT sent to one of the wallet's addresses, with the memos of a partial offer made
        // from another, is still just a CAT that the wallet can spend.
        let mut ctx = SpendContext::new();
        let memos = info.creation_memos(&mut ctx)?;
        bob.wallet
            .spend(
                &mut ctx,
                Vec::new(),
                &[Action::send(
                    Id::Existing(asset_id),
                    alice.puzzle_hash,
                    600,
                    memos,
                )],
            )
            .await?;
        bob.transact(ctx.take()).await?;
        bob.wait_for_coins().await;

        alice.wait_for_puzzles().await;

        assert!(alice.wallet.db.partial_offers(None).await?.is_empty());
        assert_eq!(balance(&alice, info.offered_asset).await?, 600);
        assert_eq!(selectable(&alice, info.offered_asset).await?, 600);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_whose_transaction_never_lands() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let made = alice
            .wallet
            .make_partial_offer(request(
                PartialOfferAsset::Xch,
                600,
                PartialOfferAsset::Cat {
                    asset_id: Bytes32::new([3; 32]),
                    hidden_puzzle_hash: None,
                },
                300,
            ))
            .await?;
        let partial_offer = made.partial_offer;
        let offer_id = partial_offer.coin.coin_id();

        // The offer was saved long ago, and the transaction that creates its coin isn't known.
        let mut tx = alice.wallet.db.tx().await?;
        tx.insert_partial_offer(&PartialOfferRow {
            offer_id,
            coin_id: Some(offer_id),
            offered_asset: partial_offer.info.offered_asset,
            requested_asset: partial_offer.info.requested_asset,
            maker_puzzle_hash: partial_offer.info.maker_puzzle_hash,
            initial_amount: partial_offer.coin.amount,
            info: Some(partial_offer.info),
            status: OfferStatus::Pending,
            encoded_offer: None,
            inserted_timestamp: 0,
        })
        .await?;
        tx.insert_partial_offer_p2_puzzle(&partial_offer.info)
            .await?;
        tx.commit().await?;

        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );
        assert_eq!(row(&alice, offer_id).await?.coin_id, None);

        // If the coin is created after all, the offer holds funds again.
        alice.transact(made.coin_spends).await?;

        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);
        assert_eq!(row(&alice, offer_id).await?.coin_id, Some(offer_id));
        assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 1000);
        assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 400);

        Ok(())
    }
}
