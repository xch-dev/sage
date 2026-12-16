use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    chia::puzzle_types::offer::SettlementPaymentsSolution,
    driver::{
        Clawback as ClawbackV1, ClawbackV2, P2DelegatedConditionsLayer, P2OneOfManyLayer,
        SpendKind, SpendableAsset, coin_amount,
    },
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    types::{
        MerkleTree,
        puzzles::{P2DelegatedConditionsSolution, P2OneOfManySolution},
    },
};
use indexmap::IndexMap;
use sage_database::{
    AssetKind, CoinKind, Database, DeserializePrimitive, P2Puzzle, SharedDatabase,
};
use tokio::sync::{Mutex, MutexGuard};

mod cats;
mod coin_management;
mod derivations;
mod dids;
mod memos;
mod multi_send;
mod nfts;
mod offer;
mod options;
mod partial_offer;
mod signing;
mod wallet_kind;
mod xch;

pub use coin_management::*;
pub use memos::*;
pub use multi_send::*;
pub use nfts::*;
pub use offer::*;
pub use options::*;
pub use partial_offer::*;
pub use signing::*;
pub use wallet_kind::*;

use crate::{CoinSelectionAsset, WalletError};

/// Shows that a wallet's spend lock is held, until it's dropped. See [`Wallet::lock_spends`].
#[derive(Debug)]
pub struct SpendGuard<'a> {
    reclaim_allowed: &'a AtomicBool,
    _guard: MutexGuard<'a, ()>,
}

impl Drop for SpendGuard<'_> {
    fn drop(&mut self) {
        // This runs before the lock is released, so the next holder starts from the default.
        self.reclaim_allowed.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub struct Wallet {
    pub db: Database,
    /// The database shared by every wallet on this wallet's network, for the address book
    /// and verified handle mappings.
    pub shared_db: SharedDatabase,
    pub fingerprint: u32,
    pub kind: WalletKind,
    pub genesis_challenge: Bytes32,
    pub agg_sig_constants: AggSigConstants,
    pub change_p2_puzzle_hash: Option<Bytes32>,
    /// How many seconds a transaction can be confirmed for after it's created, or 0 for no
    /// limit. It's atomic so that changing the setting doesn't need the wallet to be reloaded.
    transaction_expiration: AtomicU64,
    /// Invalidates puzzle lookups started on the old branch, including replacements
    /// where even the spend height is unchanged.
    pub(crate) offer_replay_generation: AtomicU64,
    /// Held from when coins are selected for a transaction or offer until it's recorded, so
    /// that coin selection never picks a coin another request is about to spend or lock.
    spend_lock: Mutex<()>,
    /// Whether automatic coin selection may pick the coins of expired partial offers, which
    /// reclaims them. It's only set while the holder of the spend lock allows it. See
    /// [`Wallet::lock_spends_allowing_reclaim`].
    reclaim_allowed: AtomicBool,
}

impl Wallet {
    pub fn new(
        db: Database,
        shared_db: SharedDatabase,
        fingerprint: u32,
        kind: WalletKind,
        genesis_challenge: Bytes32,
        agg_sig_constants: AggSigConstants,
        change_p2_puzzle_hash: Option<Bytes32>,
    ) -> Self {
        Self {
            db,
            shared_db,
            fingerprint,
            kind,
            genesis_challenge,
            agg_sig_constants,
            change_p2_puzzle_hash,
            transaction_expiration: AtomicU64::new(0),
            offer_replay_generation: AtomicU64::new(0),
            spend_lock: Mutex::new(()),
            reclaim_allowed: AtomicBool::new(false),
        }
    }

    /// Waits until no other request is creating a transaction or offer for this wallet, and
    /// keeps others waiting until the guard is dropped.
    ///
    /// Coins are only marked as spent or locked once a transaction is submitted or an offer
    /// is saved, so the guard has to be held from coin selection until then. Otherwise two
    /// requests could select the same coin, or a transaction could spend a coin that an offer
    /// created at the same time locks.
    ///
    /// The helpers that record a transaction or offer take a [`SpendGuard`], so an endpoint
    /// that forgets the lock doesn't compile. Take it before selecting any coins, not just
    /// before recording, or the selection isn't covered.
    ///
    /// While this guard is held, automatic coin selection never picks the coin of an expired
    /// partial offer. See [`Wallet::lock_spends_for_request`] for requests that may.
    pub async fn lock_spends(&self) -> SpendGuard<'_> {
        self.lock_spends_allowing_reclaim(false).await
    }

    /// Like [`Wallet::lock_spends`], for a request that builds a transaction and says whether
    /// to submit it automatically.
    ///
    /// Spending the coin of an expired partial offer reclaims the offer's funds, which ends
    /// the offer. So automatic coin selection may only pick such a coin, when the other coins
    /// don't cover the transaction, if the user is shown the transaction's inputs, and that it
    /// reclaims an offer, before it's submitted. That's only the case when it isn't submitted
    /// automatically, so the summary can be reviewed first. Coins chosen explicitly by id may
    /// be such coins either way, and offers never select them automatically.
    pub async fn lock_spends_for_request(&self, auto_submit: bool) -> SpendGuard<'_> {
        self.lock_spends_allowing_reclaim(!auto_submit).await
    }

    /// Takes the spend lock, letting automatic coin selection pick the coins of expired
    /// partial offers while it's held if `reclaim` is set.
    async fn lock_spends_allowing_reclaim(&self, reclaim: bool) -> SpendGuard<'_> {
        let guard = self.spend_lock.lock().await;
        self.reclaim_allowed.store(reclaim, Ordering::SeqCst);

        SpendGuard {
            reclaim_allowed: &self.reclaim_allowed,
            _guard: guard,
        }
    }

    /// Which coins automatic coin selection may pick now, given the spend lock's holder.
    fn coin_pool(&self) -> CoinPool {
        if self.reclaim_allowed.load(Ordering::SeqCst) {
            CoinPool::ReclaimIfNeeded
        } else {
            CoinPool::Ordinary
        }
    }

    /// Sets how many seconds the transactions this wallet creates can be confirmed for, or 0
    /// for no limit. Offers aren't affected, since they have their own expiration.
    pub fn set_transaction_expiration(&self, seconds: u64) {
        self.transaction_expiration
            .store(seconds, Ordering::Relaxed);
    }

    pub fn transaction_expiration(&self) -> u64 {
        self.transaction_expiration.load(Ordering::Relaxed)
    }

    /// The timestamp a transaction created now must be confirmed before, if the wallet's
    /// transactions expire.
    fn transaction_expires_at(&self) -> Result<Option<u64>, WalletError> {
        let expiration = self.transaction_expiration();

        if expiration == 0 {
            return Ok(None);
        }

        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        Ok(Some(now.saturating_add(expiration)))
    }

    /// Watch wallets don't know the puzzle reveals of their coins, so they can't spend them.
    fn ensure_spendable(&self) -> Result<(), WalletError> {
        match self.kind {
            WalletKind::Bls { .. } => Ok(()),
            WalletKind::Watch => Err(WalletError::WatchOnly),
        }
    }

    async fn select_xch_coins(
        &self,
        amount: u64,
        selected_coin_ids: &HashSet<Bytes32>,
        pool: CoinPool,
    ) -> Result<Vec<Coin>, WalletError> {
        let mut selectable_coins = self.db.selectable_xch_coins().await?;
        selectable_coins.retain(|coin| !selected_coin_ids.contains(&coin.coin_id()));

        let reclaimable_coin_ids = self.db.reclaimable_coin_ids(Bytes32::default()).await?;

        select_coins_from_pool(
            CoinSelectionAsset::Xch,
            selectable_coins,
            &reclaimable_coin_ids,
            amount,
            pool,
        )
    }

    async fn select_cat_coins(
        &self,
        asset_id: Bytes32,
        amount: u64,
        selected_coin_ids: &HashSet<Bytes32>,
        pool: CoinPool,
    ) -> Result<Vec<Cat>, WalletError> {
        let mut cat_coins = self.db.selectable_cat_coins(asset_id).await?;
        cat_coins.retain(|cat| !selected_coin_ids.contains(&cat.coin.coin_id()));

        let reclaimable_coin_ids = self.db.reclaimable_coin_ids(asset_id).await?;

        let mut cats = HashMap::new();
        let mut selectable_coins = Vec::new();

        for cat in cat_coins {
            cats.insert(cat.coin, cat);
            selectable_coins.push(cat.coin);
        }

        Ok(select_coins_from_pool(
            CoinSelectionAsset::Cat(asset_id),
            selectable_coins,
            &reclaimable_coin_ids,
            amount,
            pool,
        )?
        .into_iter()
        .map(|coin| cats[&coin])
        .collect())
    }

    pub async fn spend(
        &self,
        ctx: &mut SpendContext,
        selected_coin_ids: Vec<Bytes32>,
        actions: &[Action],
    ) -> Result<Outputs, WalletError> {
        self.spend_from_pool(ctx, selected_coin_ids, actions, self.coin_pool())
            .await
    }

    /// Spends the selected coins and whatever else automatic coin selection picks from the
    /// pool. Offers pass [`CoinPool::Ordinary`], so that they never reclaim an expired partial
    /// offer by selecting its coin, whatever the spend lock allows, since their inputs aren't
    /// shown to the user before they're shared.
    async fn spend_from_pool(
        &self,
        ctx: &mut SpendContext,
        selected_coin_ids: Vec<Bytes32>,
        actions: &[Action],
        pool: CoinPool,
    ) -> Result<Outputs, WalletError> {
        let mut spends = self
            .prepare_spends_for_selection(ctx, &selected_coin_ids)
            .await?;
        self.select_spends_for_deltas(ctx, &mut spends, Deltas::from_actions(actions), &[], pool)
            .await?;
        let deltas = spends.apply(ctx, actions)?;
        self.complete_spends(ctx, &deltas, spends).await
    }

    pub async fn prepare_spends_for_selection(
        &self,
        ctx: &mut SpendContext,
        selected_coin_ids: &[Bytes32],
    ) -> Result<Spends, WalletError> {
        self.ensure_spendable()?;

        let change_p2_puzzle_hash = self.change_p2_puzzle_hash().await?;

        let mut spends = Spends::new(change_p2_puzzle_hash);

        for &coin_id in selected_coin_ids {
            match self.db.coin_kind(coin_id).await? {
                Some(CoinKind::Xch) => {
                    let coin = self
                        .db
                        .xch_coin(coin_id)
                        .await?
                        .ok_or(WalletError::MissingXchCoin(coin_id))?;

                    spends.add(coin);
                }
                Some(CoinKind::Cat) => {
                    let cat = self
                        .db
                        .cat_coin(coin_id)
                        .await?
                        .ok_or(WalletError::MissingCatCoin(coin_id))?;

                    spends.add(cat);
                }
                Some(CoinKind::Did) => {
                    let did = self
                        .db
                        .did_coin(coin_id)
                        .await?
                        .ok_or(WalletError::MissingDidCoin(coin_id))?;

                    spends.add(did.deserialize(ctx)?);
                }
                Some(CoinKind::Nft) => {
                    let nft = self
                        .db
                        .nft_coin(coin_id)
                        .await?
                        .ok_or(WalletError::MissingNftCoin(coin_id))?;

                    spends.add(nft.deserialize(ctx)?);
                }
                Some(CoinKind::Option) => {
                    let option = self
                        .db
                        .option_coin(coin_id)
                        .await?
                        .ok_or(WalletError::MissingOptionCoin(coin_id))?;

                    spends.add(option);
                }
                None => return Err(WalletError::MissingCoin(coin_id)),
            }
        }

        Ok(spends)
    }

    pub async fn prepare_spends(
        &self,
        ctx: &mut SpendContext,
        selected_coin_ids: Vec<Bytes32>,
        actions: &[Action],
    ) -> Result<Spends, WalletError> {
        let mut spends = self
            .prepare_spends_for_selection(ctx, &selected_coin_ids)
            .await?;

        self.select_spends(ctx, &mut spends, actions).await?;

        Ok(spends)
    }

    pub async fn select_spends(
        &self,
        ctx: &mut SpendContext,
        spends: &mut Spends,
        actions: &[Action],
    ) -> Result<(), WalletError> {
        self.select_spends_excluding(ctx, spends, actions, &[])
            .await
    }

    pub async fn select_spends_excluding(
        &self,
        ctx: &mut SpendContext,
        spends: &mut Spends,
        actions: &[Action],
        excluded_coin_ids: &[Bytes32],
    ) -> Result<(), WalletError> {
        self.select_spends_for_deltas(
            ctx,
            spends,
            Deltas::from_actions(actions),
            excluded_coin_ids,
            self.coin_pool(),
        )
        .await
    }

    async fn select_spends_for_deltas(
        &self,
        ctx: &mut SpendContext,
        spends: &mut Spends,
        mut deltas: Deltas,
        excluded_coin_ids: &[Bytes32],
        pool: CoinPool,
    ) -> Result<(), WalletError> {
        self.ensure_spendable()?;

        deltas.update(Id::Xch).input += spends.xch.selected_amount();

        for (&id, cat) in &spends.cats {
            deltas.update(id).input += cat.selected_amount();
        }

        let mut selected_coin_ids: HashSet<Bytes32> =
            spends.non_settlement_coin_ids().into_iter().collect();
        selected_coin_ids.extend(excluded_coin_ids);

        for &id in deltas.ids() {
            let delta = deltas.get(&id).copied().unwrap_or_default();
            let required_amount = delta.output.saturating_sub(delta.input);

            match id {
                Id::New(_) => {}
                Id::Xch => {
                    if required_amount == 0
                        && (!deltas.is_needed(&id) || spends.xch.selected_amount() > 0)
                    {
                        continue;
                    }

                    let coins = self
                        .select_xch_coins(coin_amount(required_amount)?, &selected_coin_ids, pool)
                        .await?;

                    for coin in coins {
                        spends.add(coin);
                    }
                }
                Id::Existing(asset_id) => match self.db.asset_kind(asset_id).await? {
                    Some(AssetKind::Token) => {
                        if required_amount == 0
                            && (!deltas.is_needed(&id)
                                || spends
                                    .cats
                                    .get(&id)
                                    .is_some_and(|c| c.selected_amount() > 0))
                        {
                            continue;
                        }

                        let coins = self
                            .select_cat_coins(
                                asset_id,
                                coin_amount(required_amount)?,
                                &selected_coin_ids,
                                pool,
                            )
                            .await?;

                        for coin in coins {
                            spends.add(coin);
                        }
                    }
                    Some(AssetKind::Did) => {
                        if required_amount == 0 && !deltas.is_needed(&id) && delta.output == 0 {
                            continue;
                        }

                        let did = self
                            .db
                            .did(asset_id)
                            .await?
                            .ok_or(WalletError::MissingDid(asset_id))?;

                        spends.add(did.deserialize(ctx)?);
                    }
                    Some(AssetKind::Nft) => {
                        if required_amount == 0 && !deltas.is_needed(&id) && delta.output == 0 {
                            continue;
                        }

                        let nft = self
                            .db
                            .nft(asset_id)
                            .await?
                            .ok_or(WalletError::MissingNft(asset_id))?;

                        spends.add(nft.deserialize(ctx)?);
                    }
                    Some(AssetKind::Option) => {
                        if required_amount == 0 && !deltas.is_needed(&id) && delta.output == 0 {
                            continue;
                        }

                        let option = self
                            .db
                            .option(asset_id)
                            .await?
                            .ok_or(WalletError::MissingOption(asset_id))?;

                        spends.add(option);
                    }
                    None => {
                        if required_amount == 0 && !deltas.is_needed(&id) {
                            continue;
                        }

                        return Err(WalletError::MissingAsset(asset_id));
                    }
                },
            }
        }

        Ok(())
    }

    /// Finishes a transaction, which can only be confirmed until the wallet's transaction
    /// expiration has passed.
    pub async fn complete_spends(
        &self,
        ctx: &mut SpendContext,
        deltas: &Deltas,
        mut spends: Spends,
    ) -> Result<Outputs, WalletError> {
        if let Some(expires_at) = self.transaction_expires_at()? {
            spends.conditions.required = spends
                .conditions
                .required
                .assert_before_seconds_absolute(expires_at);
        }

        self.complete_spends_without_expiration(ctx, deltas, spends)
            .await
    }

    /// Finishes the spends without the wallet's transaction expiration, for offers, which can
    /// be taken until their own expiration instead.
    pub async fn complete_spends_without_expiration(
        &self,
        ctx: &mut SpendContext,
        deltas: &Deltas,
        spends: Spends,
    ) -> Result<Outputs, WalletError> {
        self.ensure_spendable()?;

        let mut p2_puzzles = IndexMap::new();

        for p2_puzzle_hash in spends.p2_puzzle_hashes() {
            if p2_puzzle_hash == SETTLEMENT_PAYMENT_HASH.into() {
                continue;
            }

            let p2_puzzle = self.db.p2_puzzle(p2_puzzle_hash).await?;

            p2_puzzles.insert(p2_puzzle_hash, p2_puzzle);
        }

        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        let spends = spends.prepare(ctx, deltas, Relation::AssertConcurrent)?;
        let mut coin_spends = HashMap::new();

        for (asset, kind) in spends.unspent() {
            let spend = match kind {
                SpendKind::Conditions(spend) => {
                    let Some(p2_puzzle) = p2_puzzles.get(&asset.p2_puzzle_hash()) else {
                        return Err(DriverError::MissingKey.into());
                    };

                    match p2_puzzle {
                        P2Puzzle::PublicKey(public_key) => StandardLayer::new(*public_key)
                            .spend_with_conditions(ctx, spend.finish())?,
                        P2Puzzle::Clawback(clawback) if clawback.version == 1 => {
                            // The V1 key lookup only resolves the sender key, since the sender can
                            // claw back at any time. Receivers must go through claim_clawback.
                            let Some(public_key) = clawback.public_key else {
                                if self
                                    .db
                                    .public_key(clawback.receiver_puzzle_hash)
                                    .await?
                                    .is_some()
                                {
                                    return Err(WalletError::ClawbackClaimRequired);
                                }

                                return Err(DriverError::MissingKey.into());
                            };

                            let spend = StandardLayer::new(public_key)
                                .spend_with_conditions(ctx, spend.finish())?;

                            ClawbackV1::new(
                                clawback.seconds,
                                clawback.sender_puzzle_hash,
                                clawback.receiver_puzzle_hash,
                            )
                            .sender_spend(ctx, spend)?
                        }
                        P2Puzzle::Clawback(clawback) => {
                            let Some(public_key) = clawback.public_key else {
                                return Err(DriverError::MissingKey.into());
                            };

                            let custody = StandardLayer::new(public_key);
                            let spend = custody.spend_with_conditions(ctx, spend.finish())?;
                            let is_receiver =
                                custody.tree_hash() == clawback.receiver_puzzle_hash.into();
                            let is_sender =
                                custody.tree_hash() == clawback.sender_puzzle_hash.into();

                            let v2 = ClawbackV2::new(
                                clawback.sender_puzzle_hash,
                                clawback.receiver_puzzle_hash,
                                clawback.seconds,
                                asset.coin().amount,
                                !matches!(asset, SpendableAsset::Xch(..)),
                            );

                            if is_sender && timestamp < clawback.seconds {
                                v2.sender_spend(ctx, spend)?
                            } else if is_receiver && timestamp >= clawback.seconds {
                                v2.receiver_spend(ctx, spend)?
                            } else if is_sender || is_receiver {
                                return Err(WalletError::ClawbackSpendNotAllowed);
                            } else {
                                return Err(DriverError::MissingKey.into());
                            }
                        }
                        P2Puzzle::Option(underlying) => {
                            let custody = StandardLayer::new(underlying.public_key);
                            let spend = custody.spend_with_conditions(ctx, spend.finish())?;

                            let underlying = OptionUnderlying::new(
                                underlying.launcher_id,
                                custody.tree_hash().into(),
                                underlying.seconds,
                                underlying.amount,
                                underlying.strike_type,
                            );

                            if asset.p2_puzzle_hash() != underlying.tree_hash().into() {
                                return Err(DriverError::MissingKey.into());
                            }

                            underlying.clawback_spend(ctx, spend)?
                        }
                        P2Puzzle::Arbor(key) => P2DelegatedConditionsLayer::new(*key)
                            .construct_spend(
                                ctx,
                                P2DelegatedConditionsSolution::new(
                                    spend.finish().into_iter().collect(),
                                ),
                            )?,
                        P2Puzzle::External => return Err(WalletError::WatchOnly),
                        P2Puzzle::PartialOffer(partial_offer) => {
                            // The maker's own puzzle is one of the two leaves of a partial
                            // offer coin, which is how what's left of it is clawed back.
                            let Some(public_key) = partial_offer.public_key else {
                                return Err(DriverError::MissingKey.into());
                            };

                            let spend = StandardLayer::new(public_key)
                                .spend_with_conditions(ctx, spend.finish())?;

                            let merkle_tree = MerkleTree::new(&[
                                partial_offer.partial_puzzle_hash,
                                partial_offer.maker_puzzle_hash,
                            ]);

                            let merkle_proof = merkle_tree
                                .proof(partial_offer.maker_puzzle_hash)
                                .ok_or(DriverError::InvalidMerkleProof)?;

                            P2OneOfManyLayer::new(merkle_tree.root()).construct_spend(
                                ctx,
                                P2OneOfManySolution::new(
                                    merkle_proof,
                                    spend.puzzle,
                                    spend.solution,
                                ),
                            )?
                        }
                    }
                }
                SpendKind::Settlement(spend) => SettlementLayer
                    .construct_spend(ctx, SettlementPaymentsSolution::new(spend.finish()))?,
            };

            coin_spends.insert(asset.coin().coin_id(), spend);
        }

        Ok(spends.spend(ctx, coin_spends)?)
    }
}

/// Which coins automatic coin selection may pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoinPool {
    /// Only coins that aren't held by expired partial offers.
    Ordinary,
    /// Every selectable coin, using those of expired partial offers only if the others can't
    /// cover the amount.
    ReclaimIfNeeded,
}

/// Selects coins of `asset` covering `amount` from the pool.
///
/// Spending the coin of an expired partial offer reclaims it, which ends its offer and costs
/// more than an ordinary spend. So the ordinary coins are tried first. If they fail for any
/// reason, such as needing too many coins, and the pool allows it, every coin is tried, and
/// that error is the one returned, so that it says how much was available in all.
fn select_coins_from_pool(
    asset: CoinSelectionAsset,
    selectable_coins: Vec<Coin>,
    reclaimable_coin_ids: &HashSet<Bytes32>,
    amount: u64,
    pool: CoinPool,
) -> Result<Vec<Coin>, WalletError> {
    let ordinary_coins = selectable_coins
        .iter()
        .copied()
        .filter(|coin| !reclaimable_coin_ids.contains(&coin.coin_id()))
        .collect::<Vec<_>>();

    // With nothing to reclaim, or nothing allowed to be, only the ordinary coins are tried.
    if pool == CoinPool::Ordinary || ordinary_coins.len() == selectable_coins.len() {
        return select_coins_of(asset, ordinary_coins, amount);
    }

    select_coins_of(asset, ordinary_coins, amount)
        .or_else(|_| select_coins_of(asset, selectable_coins, amount))
}

/// Selects coins of `asset` covering `amount`, saying what was short if they can't.
fn select_coins_of(
    asset: CoinSelectionAsset,
    selectable_coins: Vec<Coin>,
    amount: u64,
) -> Result<Vec<Coin>, WalletError> {
    let available = selectable_coins
        .iter()
        .fold(0u64, |total, coin| total.saturating_add(coin.amount));

    select_coins(selectable_coins, amount).map_err(|error| WalletError::InsufficientCoins {
        asset,
        needed: amount,
        available,
        error,
    })
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::utils::CoinSelectionError;

    use super::*;

    fn coin(id: u32, amount: u64) -> Coin {
        let mut puzzle_hash = [0; 32];
        puzzle_hash[..4].copy_from_slice(&id.to_be_bytes());
        Coin::new(Bytes32::default(), puzzle_hash.into(), amount)
    }

    fn select(
        coins: &[Coin],
        reclaimable: &[Coin],
        amount: u64,
        pool: CoinPool,
    ) -> Result<Vec<Coin>, WalletError> {
        let mut selectable_coins = coins.to_vec();
        selectable_coins.extend_from_slice(reclaimable);

        select_coins_from_pool(
            CoinSelectionAsset::Xch,
            selectable_coins,
            &reclaimable.iter().map(Coin::coin_id).collect(),
            amount,
            pool,
        )
    }

    #[test]
    fn ordinary_coins_are_preferred_over_a_closer_reclaimable_fit() -> anyhow::Result<()> {
        let ordinary = coin(1, 700);
        let reclaimable = coin(2, 300);

        // Selecting from every coin would pick the closer fit.
        assert_eq!(
            select_coins(vec![ordinary, reclaimable], 250)?,
            vec![reclaimable]
        );

        for pool in [CoinPool::Ordinary, CoinPool::ReclaimIfNeeded] {
            assert_eq!(
                select(&[ordinary], &[reclaimable], 250, pool)?,
                vec![ordinary]
            );
        }

        Ok(())
    }

    #[test]
    fn reclaimable_coins_are_only_used_when_needed_and_allowed() -> anyhow::Result<()> {
        let ordinary = coin(1, 700);
        let reclaimable = coin(2, 300);

        let mut selected = select(&[ordinary], &[reclaimable], 900, CoinPool::ReclaimIfNeeded)?;
        selected.sort_by_key(|coin| coin.amount);
        assert_eq!(selected, vec![reclaimable, ordinary]);

        // Without them, the error says how much was available to select from.
        assert!(matches!(
            select(&[ordinary], &[reclaimable], 900, CoinPool::Ordinary),
            Err(WalletError::InsufficientCoins {
                needed: 900,
                available: 700,
                error: CoinSelectionError::InsufficientBalance(_),
                ..
            })
        ));

        assert!(matches!(
            select(&[], &[reclaimable], 100, CoinPool::Ordinary),
            Err(WalletError::InsufficientCoins {
                available: 0,
                error: CoinSelectionError::NoSpendableCoins,
                ..
            })
        ));

        Ok(())
    }

    #[test]
    fn when_no_coins_cover_the_amount_the_error_counts_every_coin() {
        let ordinary = coin(1, 700);
        let reclaimable = coin(2, 300);

        assert!(matches!(
            select(&[ordinary], &[reclaimable], 1500, CoinPool::ReclaimIfNeeded),
            Err(WalletError::InsufficientCoins {
                needed: 1500,
                available: 1000,
                error: CoinSelectionError::InsufficientBalance(_),
                ..
            })
        ));
    }

    #[test]
    fn reclaimable_coins_are_used_when_ordinary_coins_fail_for_another_reason() -> anyhow::Result<()>
    {
        // The ordinary coins cover the amount, but only with more coins than a transaction may
        // spend.
        let ordinary = (0..600).map(|id| coin(id, 1)).collect::<Vec<_>>();
        let reclaimable = coin(1000, 1000);

        assert!(matches!(
            select(&ordinary, &[reclaimable], 550, CoinPool::Ordinary),
            Err(WalletError::InsufficientCoins {
                available: 600,
                error: CoinSelectionError::ExceededMaxCoins,
                ..
            })
        ));

        assert_eq!(
            select(&ordinary, &[reclaimable], 550, CoinPool::ReclaimIfNeeded)?,
            vec![reclaimable]
        );

        Ok(())
    }
}
