use std::{
    num::NonZeroU64,
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    clvm_utils::tree_hash_from_bytes,
    driver::{
        PARTIAL_OFFER_HINT_PUZZLE_HASH, PartialOffer, PartialOfferAsset, PartialOfferBundle,
        PartialOfferInfo, SpendKind, decode_partial_offer, encode_partial_offer,
    },
    prelude::*,
};
use sage_database::{OfferStatus, PartialOfferRow};

use crate::{ChildKind, PublishedPartialOffer, Wallet, WalletError, WalletPeer};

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

impl PartialOfferSpend {
    /// Checks that a peer's answer has the coin which a fill recreated. That coin holds the
    /// rest of the offer's funds and nothing else leads the wallet to it, so a fill isn't
    /// recorded without it.
    pub fn require_recreated_coin(&self, coin_states: &[CoinState]) -> Result<(), WalletError> {
        if let Self::Fill {
            child: Some(child), ..
        } = self
            && !coin_states
                .iter()
                .any(|coin_state| coin_state.coin == child.coin)
        {
            return Err(WalletError::MissingChild(child.coin.coin_id()));
        }

        Ok(())
    }
}

/// Where a shared partial offer stands on chain, and what was taken from it since the coin in
/// its offer string.
#[derive(Debug, Clone, Copy)]
pub struct PartialOfferResolution {
    pub offer: ResolvedPartialOffer,
    /// The amount of the offered asset that the fills released.
    pub filled_offered_amount: u64,
    /// The amount of the requested asset that the fills paid, which can't be worked out from
    /// what's left, since each fill rounds what it releases down.
    pub filled_requested_amount: u64,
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

/// Reads just the terms for recovery of an independently verified, synced
/// coin. Never use this to quote a new offer or to sign any creation spends.
/// Old backups can include a parent that cannot run under current rules.
pub fn decode_partial_offer_hint(encoded_offer: &str) -> Result<PartialOffer, WalletError> {
    let mut spend_bundle = decode_partial_offer(encoded_offer.trim())?;
    spend_bundle
        .coin_spends
        .retain(|spend| spend.coin.puzzle_hash == PARTIAL_OFFER_HINT_PUZZLE_HASH);
    let mut allocator = Allocator::new();
    let bundle = PartialOfferBundle::from_spend_bundle(&mut allocator, &spend_bundle)?;
    Ok(*bundle.partial_offer())
}

/// Marks a `REMARK` condition which has the terms of a partial offer.
const PUBLISHED_PARTIAL_OFFER: &str = "partial_offer";

/// The condition that publishes the terms of a partial offer, along with the transaction that makes
/// it. Its coin's memos have a fixed format that other wallets rely on, so they can't be there.
fn publish_partial_offer(
    ctx: &mut SpendContext,
    info: &PartialOfferInfo,
) -> Result<Conditions, WalletError> {
    let hint = info.alloc_hint(ctx, None)?;
    let rest = ctx.alloc(&(PUBLISHED_PARTIAL_OFFER, (hint, ())))?;
    Ok(Conditions::new().remark(rest))
}

/// Reads the terms that [`publish_partial_offer`] publishes. Anyone can publish anything, so they
/// only mean something if they produce the coin that they're for.
pub(crate) fn parse_published_partial_offer(
    allocator: &Allocator,
    rest: NodePtr,
) -> Option<PartialOfferInfo> {
    let (tag, (hint, ())) = <(String, (NodePtr, ()))>::from_clvm(allocator, rest).ok()?;

    if tag != PUBLISHED_PARTIAL_OFFER {
        return None;
    }

    let (info, _) = PartialOfferInfo::parse_hint(allocator, hint).ok()?;

    // The database stores timestamps as an i64.
    if info
        .expiration
        .is_some_and(|expiration| i64::try_from(expiration).is_err())
    {
        return None;
    }

    Some(info)
}

/// Parses the spend of a coin of a partial offer that the wallet tracks.
///
/// Only a fill of an offer with the tracked maker and assets (and terms, if they're known)
/// counts as one, so that a coin which merely claimed to be this offer can't record fills.
/// Any other spend of the coin is a claw back.
///
/// A spend that can't be read is an error, not a claw back, so that it's tried again instead
/// of ending the offer. That includes a puzzle which isn't the spent coin's, since a peer can
/// answer with anything.
pub fn parse_partial_offer_spend(
    coin: Coin,
    puzzle_reveal: &Program,
    solution: &Program,
    row: &PartialOfferRow,
) -> Result<PartialOfferSpend, WalletError> {
    if tree_hash_from_bytes(puzzle_reveal).ok() != Some(coin.puzzle_hash.into()) {
        return Err(WalletError::InvalidPartialOffer(
            "the puzzle isn't the one that the offer's coin was spent with",
        ));
    }

    Ok(parse_fill(coin, puzzle_reveal, solution, row)?.unwrap_or(PartialOfferSpend::ClawBack))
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

    // The database can't store a later expiration than this, so it's not a supported offer.
    if info
        .expiration
        .is_some_and(|expiration| i64::try_from(expiration).is_err())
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
) -> Result<PartialOfferResolution, WalletError> {
    let mut filled_offered_amount = 0;
    let mut filled_requested_amount = 0;

    let resolution =
        |offer, filled_offered_amount, filled_requested_amount| PartialOfferResolution {
            offer,
            filled_offered_amount,
            filled_requested_amount,
        };

    for _ in 0..MAX_PARTIAL_OFFER_FILLS {
        let coin_id = partial_offer.coin.coin_id();

        let Some(coin_state) = peer.fetch_optional_coin(coin_id, genesis_challenge).await? else {
            return Ok(resolution(
                ResolvedPartialOffer::Unconfirmed,
                filled_offered_amount,
                filled_requested_amount,
            ));
        };

        // A peer answers for the coin id it was asked about, but the coin itself is checked too.
        if coin_state.coin != partial_offer.coin || coin_state.created_height.is_none() {
            return Ok(resolution(
                ResolvedPartialOffer::Unconfirmed,
                filled_offered_amount,
                filled_requested_amount,
            ));
        }

        let Some(spent_height) = coin_state.spent_height else {
            return Ok(resolution(
                ResolvedPartialOffer::Active(partial_offer),
                filled_offered_amount,
                filled_requested_amount,
            ));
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
            return Ok(resolution(
                ResolvedPartialOffer::Cancelled,
                filled_offered_amount,
                filled_requested_amount,
            ));
        };

        if parsed.info != partial_offer.info {
            return Ok(resolution(
                ResolvedPartialOffer::Cancelled,
                filled_offered_amount,
                filled_requested_amount,
            ));
        }

        filled_offered_amount += parsed.offered_amount(requested_amount)?;
        filled_requested_amount += requested_amount;

        let Some(child) = parsed.child(requested_amount) else {
            return Ok(resolution(
                ResolvedPartialOffer::Completed,
                filled_offered_amount,
                filled_requested_amount,
            ));
        };

        partial_offer = child;
    }

    Err(WalletError::TooManyPartialOfferFills)
}

/// Adds the conditions to every coin of the asset, since any of them can end up making the offer.
fn publish_with_asset(spends: &mut Spends, id: Id, conditions: &Conditions) {
    let kinds: Vec<&mut SpendKind> = match id {
        Id::Xch => spends
            .xch
            .items
            .iter_mut()
            .map(|item| &mut item.kind)
            .collect(),
        _ => spends
            .cats
            .get_mut(&id)
            .into_iter()
            .flat_map(|cats| &mut cats.items)
            .map(|item| &mut item.kind)
            .collect(),
    };

    for kind in kinds {
        if let SpendKind::Conditions(spend) = kind {
            spend.add_conditions(conditions.clone());
        }
    }
}

/// Finds the terms that a vault publishes, the same way as when the offer is found on chain.
fn published_partial_offer(
    coin_spends: &[CoinSpend],
    partial_offer: &PartialOffer,
) -> Result<Option<PublishedPartialOffer>, WalletError> {
    let coin = partial_offer.coin;

    let Some(parent) = coin_spends
        .iter()
        .find(|spend| spend.coin.coin_id() == coin.parent_coin_info)
    else {
        return Ok(None);
    };

    let kind = ChildKind::from_parent(parent.coin, &parent.puzzle_reveal, &parent.solution, coin)?;

    Ok(match kind {
        ChildKind::PartialOffer { published, .. } => {
            published.filter(|published| published.info == partial_offer.info)
        }
        _ => None,
    })
}

impl Wallet {
    /// Builds the transaction that locks the offered asset in a new partial offer coin, with
    /// an address of this wallet as the maker.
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

        // The wallet reads an asset id of all zeroes as XCH, so it would lose track of an
        // offer coin that was made with it as a CAT.
        if request.offered_asset_id == Some(Bytes32::default())
            || matches!(
                request.requested_asset,
                PartialOfferAsset::Cat { asset_id, .. } if asset_id == Bytes32::default()
            )
        {
            return Err(WalletError::InvalidPartialOffer(
                "an asset id of all zeroes can't be a CAT",
            ));
        }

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

        let maker_puzzle_hash = self.partial_offer_maker_puzzle_hash().await?;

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

        let actions = [
            Action::fee(request.fee),
            Action::send(id, info.p2_puzzle_hash(), request.offered_amount, memos),
        ];

        let mut spends = self
            .prepare_spends(&mut ctx, request.selected_coin_ids, &actions)
            .await?;

        // A vault can be recovered from the chain alone, so everything that's needed to take its
        // funds back has to be there. Whichever coin the offer is made from says so.
        let is_published = self.kind.launcher_id().is_some();

        if is_published {
            let published = publish_partial_offer(&mut ctx, &info)?;
            publish_with_asset(&mut spends, id, &published);
        }

        let deltas = spends.apply(&mut ctx, &actions)?;
        self.complete_spends(&mut ctx, &deltas, spends).await?;

        let coin_spends = ctx.take();

        // This also checks that the offer coin is safe to share: it's the only one the
        // transaction creates, and it has the memos it's found by.
        let bundle = PartialOfferBundle::from_maker_spend_bundle(
            &mut ctx,
            SpendBundle::new(coin_spends.clone(), Signature::default()),
            info,
        )?;

        let partial_offer = *bundle.partial_offer();

        if is_published {
            let is_found = match published_partial_offer(&coin_spends, &partial_offer)? {
                Some(published) => {
                    self.db
                        .is_custody_p2_puzzle_hash(published.authorizing_puzzle_hash)
                        .await?
                }
                None => false,
            };

            if !is_found {
                return Err(WalletError::InvalidPartialOffer(
                    "its terms wouldn't be on chain, so a recovered vault couldn't cancel it",
                ));
            }
        }

        Ok(MadePartialOffer {
            coin_spends,
            partial_offer,
        })
    }

    /// The address that a new partial offer pays, and that can claw it back. It's the change
    /// address, unless that was set to one this wallet has no key for, since then the wallet
    /// couldn't get the funds back.
    async fn partial_offer_maker_puzzle_hash(&self) -> Result<Bytes32, WalletError> {
        let change_p2_puzzle_hash = self.change_p2_puzzle_hash().await?;

        if self
            .db
            .is_custody_p2_puzzle_hash(change_p2_puzzle_hash)
            .await?
        {
            return Ok(change_p2_puzzle_hash);
        }

        Ok(self.p2_puzzle_hashes(1, false, true).await?[0])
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
            claw_back_coin_id: None,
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
    use std::{cell::Cell, time::Duration};

    use chia_traits::Streamable;
    use chia_wallet_sdk::chia::protocol::{Message, NewPeakWallet, ProtocolMessageTypes};
    use sage_database::OfferStatus;
    use test_log::test;
    use tokio::{
        sync::mpsc,
        time::{sleep, timeout},
    };

    use crate::{
        SyncCommand, SyncEvent, TakenOffer, TestWallet, incremental_sync, rewind_partial_offer,
    };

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

    /// The database can't store when this one expires.
    #[test(tokio::test)]
    async fn test_partial_offer_with_distant_expiration() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let mut bob = alice.next(2000).await?;
        let requested = issue(&mut bob, TestAsset::Cat).await?;

        let info = PartialOfferInfo::from_amounts(
            PartialOfferAsset::Xch,
            requested,
            alice.puzzle_hash,
            NonZeroU64::new(200).expect("nonzero"),
            NonZeroU64::new(100).expect("nonzero"),
        )
        .with_expiration(u64::MAX);

        let mut ctx = SpendContext::new();
        let memos = info.creation_memos(&mut ctx)?;
        bob.wallet
            .spend(
                &mut ctx,
                Vec::new(),
                &[Action::send(Id::Xch, info.p2_puzzle_hash(), 200, memos)],
            )
            .await?;
        let coin_spends = ctx.take();
        let bundle = PartialOfferBundle::from_maker_spend_bundle(
            &mut ctx,
            SpendBundle::new(coin_spends.clone(), Signature::default()),
            info,
        )?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        fill(&mut bob, bundle.partial_offer(), 50).await?;

        timeout(Duration::from_secs(10), async {
            while alice
                .wallet
                .db
                .cat_balance(asset_id(requested).expect("CAT"))
                .await?
                != 50
                || !alice.wallet.db.unsynced_coins(100).await?.is_empty()
            {
                sleep(Duration::from_millis(50)).await;
            }
            anyhow::Ok(())
        })
        .await?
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
    async fn test_partial_offer_whose_transaction_lands_late() -> anyhow::Result<()> {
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

        // The offer is saved, but the transaction that creates its coin isn't known to the
        // wallet, as if it had been dropped. The offer keeps its terms for as long as the
        // transaction could still be confirmed.
        alice.wallet.save_partial_offer(partial_offer).await?;
        sleep(Duration::from_secs(3)).await;

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.status, OfferStatus::Pending);
        assert_eq!(saved.info, Some(partial_offer.info));

        // Once the coin is created after all, the offer holds funds that can be clawed back.
        alice.transact(made.coin_spends).await?;

        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);
        assert_eq!(row(&alice, offer_id).await?.coin_id, Some(offer_id));
        assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 1000);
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
    async fn test_partial_offer_whose_transaction_can_no_longer_land() -> anyhow::Result<()> {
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

        alice.wallet.save_partial_offer(partial_offer).await?;

        // The coin that the offer would have been made from is spent some other way.
        let coin_spends = alice
            .wallet
            .send_xch(vec![(Bytes32::new([9; 32]), 1000)], 0, Vec::new(), None)
            .await?;
        alice.transact(coin_spends).await?;

        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );
        assert_eq!(row(&alice, offer_id).await?.coin_id, None);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_memos_do_not_decide_revocability() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let asset_id = Bytes32::new([3; 32]);

        // An offer coin that the wallet didn't make claims to request a CAT that the wallet
        // has never seen, as a revocable one.
        let info = PartialOfferInfo::from_amounts(
            PartialOfferAsset::Xch,
            PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash: Some(Bytes32::new([8; 32])),
            },
            alice.puzzle_hash,
            NonZeroU64::new(600).expect("nonzero"),
            NonZeroU64::new(300).expect("nonzero"),
        );

        let mut ctx = SpendContext::new();
        let memos = info.creation_memos(&mut ctx)?;
        bob.wallet
            .spend(
                &mut ctx,
                Vec::new(),
                &[Action::send(Id::Xch, info.p2_puzzle_hash(), 600, memos)],
            )
            .await?;
        bob.transact(ctx.take()).await?;
        bob.wait_for_coins().await;

        alice.wait_for_puzzles().await;

        let offers = alice.wallet.db.partial_offers(None).await?;
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].requested_asset, info.requested_asset);

        // The claim stays with the offer. The offers that the wallet makes for the CAT later
        // look this up when no hidden puzzle hash is given.
        assert_eq!(
            alice
                .wallet
                .fetch_offer_cat_hidden_puzzle_hash(asset_id)
                .await?,
            None
        );
        assert!(alice.wallet.db.asset(asset_id).await?.is_none());

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_maker_is_never_an_external_change_address() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        // The same wallet, with its change address set to one it has no key for.
        let external = Bytes32::new([9; 32]);
        let wallet = Wallet::new(
            alice.wallet.db.clone(),
            alice.wallet.shared_db.clone(),
            alice.wallet.fingerprint,
            alice.wallet.kind.clone(),
            alice.wallet.genesis_challenge,
            alice.wallet.agg_sig_constants,
            Some(external),
        );
        assert_eq!(wallet.change_p2_puzzle_hash().await?, external);

        let maker_puzzle_hash = wallet.partial_offer_maker_puzzle_hash().await?;
        assert_ne!(maker_puzzle_hash, external);
        assert!(
            alice
                .wallet
                .db
                .is_custody_p2_puzzle_hash(maker_puzzle_hash)
                .await?
        );

        // The wallet's own change address is used as it is.
        assert_eq!(
            alice.wallet.partial_offer_maker_puzzle_hash().await?,
            alice.wallet.change_p2_puzzle_hash().await?
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_unreadable_spend_is_not_a_claw_back() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let partial_offer = make(
            &mut alice,
            request(
                PartialOfferAsset::Xch,
                600,
                PartialOfferAsset::Cat {
                    asset_id: Bytes32::new([3; 32]),
                    hidden_puzzle_hash: None,
                },
                300,
            ),
        )
        .await?;
        let saved = row(&alice, partial_offer.coin.coin_id()).await?;

        // A peer can answer with a puzzle that isn't the coin's, or with bytes that aren't a
        // program at all. Neither says that the maker took the funds back.
        let other_puzzle = Program::from(vec![1]);
        let solution = Program::from(vec![0x80]);

        assert!(
            parse_partial_offer_spend(partial_offer.coin, &other_puzzle, &solution, &saved)
                .is_err()
        );
        assert!(
            parse_partial_offer_spend(
                partial_offer.coin,
                &Program::from(vec![0xff]),
                &solution,
                &saved
            )
            .is_err()
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_fills_are_rebuilt_after_a_reorg() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let offered = issue(&mut alice, TestAsset::Cat).await?;

        let first = make(
            &mut alice,
            request(offered, 600, PartialOfferAsset::Xch, 300),
        )
        .await?;
        let offer_id = first.coin.coin_id();

        let second = fill(&mut bob, &first, 100)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        let third = fill(&mut bob, &second, 50)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        assert_eq!(
            alice.wallet.db.partial_offer_fills(offer_id).await?.len(),
            2
        );

        // A reorg leaves the offer's first coin unspent, which undoes both fills. The terms
        // are kept, and the offer string describes the first coin again.
        let mut tx = alice.wallet.db.tx().await?;

        let update =
            rewind_partial_offer(&mut tx, CoinState::new(first.coin, None, Some(1))).await?;
        assert_eq!(update, Some((offer_id, OfferStatus::Active)));

        let rewound = tx.partial_offer(offer_id).await?.expect("offer");
        assert_eq!(rewound.coin_id, Some(offer_id));
        assert_eq!(rewound.info, Some(first.info));
        assert_eq!(encoded_coin(&rewound)?, first.coin);

        tx.commit().await?;

        // The wallet still knows the coin as spent here, as it is once the fills are back on
        // chain, so they're read from the chain again, in order.
        loop {
            next_status(&mut alice, offer_id).await;

            if row(&alice, offer_id).await?.coin_id == Some(third.coin.coin_id()) {
                break;
            }
        }

        let fills = alice.wallet.db.partial_offer_fills(offer_id).await?;
        assert_eq!(
            fills
                .iter()
                .map(|fill| (fill.coin_id, fill.requested_amount, fill.offered_amount))
                .collect::<Vec<_>>(),
            [
                (first.coin.coin_id(), 100, 200),
                (second.coin.coin_id(), 50, 100)
            ]
        );
        assert_eq!(encoded_coin(&row(&alice, offer_id).await?)?, third.coin);

        Ok(())
    }

    #[test]
    fn test_fill_waits_for_the_coin_it_recreated() -> anyhow::Result<()> {
        let info = PartialOfferInfo::from_amounts(
            PartialOfferAsset::Xch,
            PartialOfferAsset::Cat {
                asset_id: Bytes32::new([3; 32]),
                hidden_puzzle_hash: None,
            },
            Bytes32::new([1; 32]),
            NonZeroU64::new(600).expect("nonzero"),
            NonZeroU64::new(300).expect("nonzero"),
        );
        let partial_offer = PartialOffer::new(
            Coin::new(Bytes32::new([2; 32]), info.puzzle_hash(), 600),
            None,
            info,
        );
        let child = partial_offer.child(100).expect("funds are left");

        let spend = PartialOfferSpend::Fill {
            info,
            requested_amount: 100,
            offered_amount: partial_offer.offered_amount(100)?,
            child: Some(child),
            encoded_child: None,
        };

        // A peer's answer that leaves the recreated coin out is tried again, and one that
        // has it is accepted.
        let other = CoinState::new(
            Coin::new(Bytes32::new([4; 32]), Bytes32::default(), 1),
            None,
            Some(1),
        );
        assert!(matches!(
            spend.require_recreated_coin(&[other]),
            Err(WalletError::MissingChild(coin_id)) if coin_id == child.coin.coin_id()
        ));
        assert!(
            spend
                .require_recreated_coin(&[other, CoinState::new(child.coin, None, Some(1))])
                .is_ok()
        );

        // A claw back and a fill that used the offer up recreate nothing.
        assert!(
            PartialOfferSpend::ClawBack
                .require_recreated_coin(&[])
                .is_ok()
        );

        Ok(())
    }

    /// Gives the wallet coin states the way a peer does, such as after a reorg.
    async fn sync_coin_states(
        wallet: &TestWallet,
        coin_states: Vec<CoinState>,
    ) -> anyhow::Result<()> {
        let (sync_sender, _events) = mpsc::channel(32);
        let (command_sender, _commands) = mpsc::channel(32);

        incremental_sync(
            &wallet.wallet,
            coin_states,
            false,
            &sync_sender,
            &command_sender,
        )
        .await?;

        Ok(())
    }

    /// The coin as the wallet has it, with the heights it was created and spent at.
    async fn coin_state(wallet: &TestWallet, coin: Coin) -> anyhow::Result<CoinState> {
        let mut tx = wallet.wallet.db.tx().await?;
        let heights = tx
            .coin_heights(coin.coin_id())
            .await?
            .expect("the coin should be known");
        tx.commit().await?;

        Ok(CoinState::new(
            coin,
            heights.spent_height,
            heights.created_height,
        ))
    }

    // The simulator supports chain snapshots but has no fork announcement. Send only the
    // peak. Coin states and spends must come from the connected peer through normal sync.
    async fn announce_fork(wallet: &TestWallet, fork: u32) -> anyhow::Result<()> {
        let sim = wallet.sim.lock().await;
        let peak = NewPeakWallet::new(sim.header_hash(), sim.height(), 0, fork);
        wallet
            .sender
            .send(SyncCommand::HandleMessage {
                ip: wallet.peer.socket_addr().ip(),
                message: Message {
                    msg_type: ProtocolMessageTypes::NewPeakWallet,
                    id: None,
                    data: peak.to_bytes()?.into(),
                },
            })
            .await?;
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_recreated_coin_fork() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;
        let offered = issue(&mut alice, TestAsset::Cat).await?;
        let first = make(
            &mut alice,
            request(offered, 600, PartialOfferAsset::Xch, 300),
        )
        .await?;
        let id = first.coin.coin_id();
        let before_fill = alice.sim.lock().await.clone();
        let second = fill(&mut bob, &first, 100).await?.unwrap();
        let child_id = second.coin.coin_id();
        assert_eq!(next_status(&mut alice, id).await, OfferStatus::Active);
        let snapshot = alice.sim.lock().await.clone();
        assert!(
            !snapshot
                .hinted_coins(first.info.maker_puzzle_hash)
                .contains(&child_id)
        );

        for reconnect in [false, true] {
            let spends = alice
                .wallet
                .cancel_offers(vec![], vec![child_id], 0, vec![])
                .await?;
            alice.transact(spends).await?;
            alice.consume_until(|event| matches!(event, SyncEvent::OfferUpdated { offer_id, status: OfferStatus::Cancelled } if offer_id == id)).await;
            assert!(
                !alice
                    .wallet
                    .db
                    .subscription_coin_ids()
                    .await?
                    .contains(&child_id)
            );
            *alice.sim.lock().await = snapshot.clone();
            if reconnect {
                // A pre-0012 wallet can also have advanced its sync checkpoint past
                // a cancellation without saving the ID that the claw back spent.
                sqlx::query(
                    "UPDATE partial_offers SET claw_back_coin_hash = NULL, claw_back_height = NULL",
                )
                .execute(&alice.pool)
                .await?;
                sqlx::query("UPDATE rust_migrations SET version = 2")
                    .execute(&alice.pool)
                    .await?;
                let db = &alice.wallet.db;
                let fill_height = db.partial_offer_fills(id).await?[0].height;
                for h in [fill_height - 1, fill_height, fill_height + 1] {
                    db.insert_block(h, snapshot.header_hash_of(h).unwrap(), None, true)
                        .await?;
                }
                db.run_rust_migrations("TXCH".into()).await?;
                assert_eq!(db.latest_peak().await?.unwrap().0, fill_height - 1);
                db.insert_block(
                    fill_height,
                    snapshot.header_hash_of(fill_height).unwrap(),
                    None,
                    true,
                )
                .await?;
                db.run_rust_migrations("TXCH".into()).await?;
                assert_eq!(db.latest_peak().await?.unwrap().0, fill_height);
                assert_eq!(
                    alice
                        .wallet
                        .db
                        .partial_offer_replay_coins(Some(snapshot.height() - 1))
                        .await?,
                    vec![child_id]
                );
                alice
                    .sender
                    .send(SyncCommand::SwitchWallet {
                        wallet: Some(alice.wallet.clone()),
                        delta_sync: true,
                    })
                    .await?;
                alice
                    .consume_until(|event| matches!(event, SyncEvent::Subscribed))
                    .await;
            } else {
                announce_fork(&alice, snapshot.height() - 1).await?;
            }
            while row(&alice, id).await?.coin_id != Some(child_id) {
                assert_eq!(next_status(&mut alice, id).await, OfferStatus::Active);
            }
            let saved = row(&alice, id).await?;
            assert_eq!(saved.status, OfferStatus::Active);
            assert_eq!(encoded_coin(&saved)?, second.coin);
            assert_eq!(balance(&alice, offered).await?, 800);
            assert_eq!(selectable(&alice, offered).await?, 400);
            assert_eq!(alice.wallet.db.partial_offer_fills(id).await?.len(), 1);
        }
        // A later fill must still arrive by subscription after the restoration.
        let third = fill(&mut bob, &second, 50).await?.unwrap();
        while row(&alice, id).await?.coin_id != Some(third.coin.coin_id()) {
            assert_eq!(next_status(&mut alice, id).await, OfferStatus::Active);
        }
        assert_eq!(balance(&alice, offered).await?, 700);
        let height = coin_state(&alice, second.coin).await?.spent_height;
        let old_payout = alice
            .wallet
            .db
            .selectable_xch_coins()
            .await?
            .into_iter()
            .find(|coin| coin.amount == 50)
            .expect("second fill payout");
        // Replace the second fill at exactly the same height. The new taker spends
        // independent funds and the simulator delivers its ordinary filtered updates.
        *alice.sim.lock().await = snapshot.clone();
        let mut carol = bob.next(1000).await?;
        let replacement = fill(&mut carol, &second, 75).await?.unwrap();
        announce_fork(&alice, snapshot.height() - 1).await?;
        while row(&alice, id).await?.coin_id != Some(replacement.coin.coin_id()) {
            assert_eq!(next_status(&mut alice, id).await, OfferStatus::Active);
        }
        assert_eq!(coin_state(&alice, second.coin).await?.spent_height, height);
        assert_eq!(balance(&alice, offered).await?, 650);
        assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 175);
        let fills = alice.wallet.db.partial_offer_fills(id).await?;
        assert_eq!(fills.len(), 2);
        assert_eq!(fills[1].requested_amount, 75);
        // A late or duplicate removal after the peak must not recreate the old payout.
        let removal = CoinState::new(old_payout, None, None);
        sync_coin_states(&alice, vec![removal, removal]).await?;
        assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 175);

        // The original coin is hinted. A full reconnect must remove both orphaned
        // payouts even if syncing its puzzle would already rewind the fill history.
        *alice.sim.lock().await = before_fill;
        alice
            .sender
            .send(SyncCommand::SwitchWallet {
                wallet: Some(alice.wallet.clone()),
                delta_sync: false,
            })
            .await?;
        alice
            .consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;
        assert_eq!(balance(&alice, PartialOfferAsset::Xch).await?, 0);
        assert_eq!(selectable(&alice, PartialOfferAsset::Xch).await?, 0);
        assert_eq!(balance(&alice, offered).await?, 1000);
        assert_eq!(row(&alice, id).await?.coin_id, Some(id));
        // A legacy wallet could receive the original coin's unspent state
        // without clearing Cancelled, even with no fill history left.
        sqlx::query("UPDATE partial_offers SET status = ?, coin_hash = NULL")
            .bind(OfferStatus::Cancelled as u8)
            .execute(&alice.pool)
            .await?;
        sqlx::query("UPDATE rust_migrations SET version = 2")
            .execute(&alice.pool)
            .await?;
        alice.wallet.db.run_rust_migrations("TXCH".into()).await?;
        assert_eq!(row(&alice, id).await?.coin_id, Some(id));
        assert_eq!(row(&alice, id).await?.status, OfferStatus::Active);
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_reorg_that_undoes_fills_restores_the_offer_coin() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let offered = issue(&mut alice, TestAsset::Cat).await?;

        let first = make(
            &mut alice,
            request(offered, 600, PartialOfferAsset::Xch, 300),
        )
        .await?;
        let offer_id = first.coin.coin_id();

        let second = fill(&mut bob, &first, 100)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        let third = fill(&mut bob, &second, 50)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        assert_eq!(balance(&alice, offered).await?, 700);

        let spends = alice
            .wallet
            .cancel_offers(vec![], vec![third.coin.coin_id()], 0, vec![])
            .await?;
        alice.transact(spends).await?;
        assert_eq!(
            next_status(&mut alice, offer_id).await,
            OfferStatus::Cancelled
        );
        let change = alice.sim.lock().await.children(third.coin.coin_id())[0].coin;

        // The peer reports the first coin as unspent again.
        let state = coin_state(&alice, first.coin).await?;
        sync_coin_states(
            &alice,
            vec![CoinState::new(first.coin, None, state.created_height)],
        )
        .await?;

        // The cancelled coin has already been forgotten when its change
        // removal arrives. The balance must exclude that change either way.
        assert_eq!(balance(&alice, offered).await?, 1000);
        sync_coin_states(&alice, vec![CoinState::new(change, None, None)]).await?;

        // The payment removals can arrive separately after both fills are gone.
        let payouts = alice.wallet.db.selectable_xch_coins().await?;
        assert_eq!(payouts.len(), 2);
        sync_coin_states(
            &alice,
            payouts
                .into_iter()
                .map(|coin| CoinState::new(coin, None, None))
                .collect(),
        )
        .await?;
        assert_eq!(alice.wallet.db.xch_balance().await?, 0);

        // Both fills are gone, and so are the coins that they recreated, which would
        // otherwise be counted along with the coin they came from.
        assert!(
            alice
                .wallet
                .db
                .partial_offer_fills(offer_id)
                .await?
                .is_empty()
        );
        assert_eq!(balance(&alice, offered).await?, 1000);
        assert_eq!(selectable(&alice, offered).await?, 400);

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.status, OfferStatus::Active);
        assert_eq!(saved.coin_id, Some(offer_id));
        assert_eq!(saved.info, Some(first.info));
        assert_eq!(encoded_coin(&saved)?, first.coin);

        // The whole amount can be clawed back from the first coin.
        let coin_spends = alice
            .wallet
            .cancel_offers(Vec::new(), vec![offer_id], 0, Vec::new())
            .await?;
        assert!(
            coin_spends
                .iter()
                .any(|coin_spend| coin_spend.coin == first.coin)
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_reorg_that_replaces_a_fill_at_the_same_height() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        let offered = issue(&mut alice, TestAsset::Cat).await?;

        let first = make(
            &mut alice,
            request(offered, 600, PartialOfferAsset::Xch, 300),
        )
        .await?;
        let offer_id = first.coin.coin_id();

        let second = fill(&mut bob, &first, 100)
            .await?
            .expect("the offer should have funds left");
        assert_eq!(next_status(&mut alice, offer_id).await, OfferStatus::Active);

        // What the wallet recorded is a fill that a reorg replaced with the one that's on
        // chain now, in a block at the same height.
        sqlx::query("UPDATE partial_offer_fills SET requested_amount = ?, offered_amount = ?")
            .bind(40u64.to_be_bytes().to_vec())
            .bind(80u64.to_be_bytes().to_vec())
            .execute(&alice.pool)
            .await?;

        // The peer reports the coin again, spent at the same height as before.
        let state = coin_state(&alice, first.coin).await?;
        assert!(state.spent_height.is_some());
        sync_coin_states(&alice, vec![state]).await?;

        // So the spend is read again, and the fill is the one on chain.
        loop {
            next_status(&mut alice, offer_id).await;

            let fills = alice.wallet.db.partial_offer_fills(offer_id).await?;

            if fills
                .iter()
                .map(|fill| (fill.coin_id, fill.requested_amount, fill.offered_amount))
                .eq([(first.coin.coin_id(), 100, 200)])
            {
                break;
            }
        }

        let saved = row(&alice, offer_id).await?;
        assert_eq!(saved.status, OfferStatus::Active);
        assert_eq!(saved.coin_id, Some(second.coin.coin_id()));
        assert_eq!(encoded_coin(&saved)?, second.coin);
        assert_eq!(balance(&alice, offered).await?, 800);

        let coin_spends = alice
            .wallet
            .cancel_offers(Vec::new(), vec![second.coin.coin_id()], 0, Vec::new())
            .await?;
        assert!(
            coin_spends
                .iter()
                .any(|coin_spend| coin_spend.coin == second.coin)
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_reorg_that_undoes_a_claw_back_restores_the_offer() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;

        let partial_offer = make(
            &mut alice,
            request(
                PartialOfferAsset::Xch,
                600,
                PartialOfferAsset::Cat {
                    asset_id: Bytes32::new([3; 32]),
                    hidden_puzzle_hash: None,
                },
                300,
            ),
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
        assert_eq!(row(&alice, offer_id).await?.coin_id, None);

        // The peer reports the offer's coin as unspent again, so the offer holds its funds,
        // and the terms are needed to get them back.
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
        assert_eq!(saved.status, OfferStatus::Active);
        assert_eq!(saved.coin_id, Some(offer_id));
        assert_eq!(saved.info, Some(partial_offer.info));
        assert_eq!(encoded_coin(&saved)?, partial_offer.coin);

        let coin_spends = alice
            .wallet
            .cancel_offers(Vec::new(), vec![offer_id], 0, Vec::new())
            .await?;
        assert!(
            coin_spends
                .iter()
                .any(|coin_spend| coin_spend.coin == partial_offer.coin)
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_partial_offer_rejects_the_reserved_asset_id() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        // An asset id of all zeroes is how the wallet stores XCH, so it can't be a CAT on
        // either side of an offer.
        let zero = PartialOfferAsset::Cat {
            asset_id: Bytes32::default(),
            hidden_puzzle_hash: None,
        };
        let cat = PartialOfferAsset::Cat {
            asset_id: Bytes32::new([3; 32]),
            hidden_puzzle_hash: None,
        };

        for (offered, requested) in [(PartialOfferAsset::Xch, zero), (zero, cat)] {
            let mut request = request(PartialOfferAsset::Xch, 600, requested, 300);
            request.offered_asset_id = match offered {
                PartialOfferAsset::Xch => None,
                PartialOfferAsset::Cat { asset_id, .. } => Some(asset_id),
            };

            assert!(matches!(
                alice.wallet.make_partial_offer(request).await,
                Err(WalletError::InvalidPartialOffer(..))
            ));
        }

        Ok(())
    }
}
