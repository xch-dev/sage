use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::atomic::{AtomicU64, Ordering},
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
    AssetKind, CoinKind, Custody, Database, DeserializePrimitive, P2Puzzle, SharedDatabase,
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
#[cfg(test)]
mod selected_singleton_tests;
mod signed_coins;
mod signing;
mod wallet_kind;
mod xch;

pub use coin_management::*;
pub use derivations::*;
pub use memos::*;
pub use multi_send::*;
pub use nfts::*;
pub use offer::*;
pub use options::*;
pub use partial_offer::*;
pub use signing::*;
pub use wallet_kind::*;

use crate::{CoinSelectionAsset, VaultMarker, VaultSpender, WalletError, missing_vault_markers};

/// How many seconds a vault's transactions can be confirmed for if there's no limit in general. What
/// a vault signs could be used for as long as its keys stay the same, so it always has to expire.
const DEFAULT_VAULT_EXPIRATION: u64 = 3600;

/// Shows that a wallet's spend lock is held, until it's dropped. See [`Wallet::lock_spends`].
#[derive(Debug)]
pub struct SpendGuard<'a> {
    _guard: MutexGuard<'a, ()>,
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
    /// Held while the vault's own coin is followed on chain, so that it's only done once at a time.
    pub(crate) vault_follow_lock: Mutex<()>,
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
            vault_follow_lock: Mutex::new(()),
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
    pub async fn lock_spends(&self) -> SpendGuard<'_> {
        SpendGuard {
            _guard: self.spend_lock.lock().await,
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
    pub fn transaction_expires_at(&self) -> Result<Option<u64>, WalletError> {
        let expiration = match (self.transaction_expiration(), &self.kind) {
            (0, WalletKind::Vault { .. }) => DEFAULT_VAULT_EXPIRATION,
            (0, _) => return Ok(None),
            (expiration, _) => expiration,
        };

        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        Ok(Some(now.saturating_add(expiration)))
    }

    /// The vault that this wallet is.
    pub fn launcher_id(&self) -> Result<Bytes32, WalletError> {
        self.kind.launcher_id().ok_or(WalletError::NotVault)
    }

    /// Watch wallets don't know the puzzle reveals of their coins, so they can't spend them. Whether
    /// a vault has enough of its keys depends on how it's set up, which is checked later.
    fn ensure_spendable(&self) -> Result<(), WalletError> {
        match self.kind {
            WalletKind::Watch => Err(WalletError::WatchOnly),
            WalletKind::Vault { ref keys, .. } if keys.is_empty() => {
                Err(WalletError::ViewOnlyVault)
            }
            WalletKind::Bls { .. } | WalletKind::Vault { .. } => Ok(()),
        }
    }

    async fn select_xch_coins(
        &self,
        amount: u64,
        selected_coin_ids: &HashSet<Bytes32>,
    ) -> Result<Vec<Coin>, WalletError> {
        let mut selectable_coins = self.db.selectable_xch_coins().await?;
        selectable_coins.retain(|coin| !selected_coin_ids.contains(&coin.coin_id()));

        select_coins_of(CoinSelectionAsset::Xch, selectable_coins, amount)
    }

    async fn select_cat_coins(
        &self,
        asset_id: Bytes32,
        amount: u64,
        selected_coin_ids: &HashSet<Bytes32>,
    ) -> Result<Vec<Cat>, WalletError> {
        let mut cat_coins = self.db.selectable_cat_coins(asset_id).await?;
        cat_coins.retain(|cat| !selected_coin_ids.contains(&cat.coin.coin_id()));

        let mut cats = HashMap::new();
        let mut selectable_coins = Vec::new();

        for cat in cat_coins {
            cats.insert(cat.coin, cat);
            selectable_coins.push(cat.coin);
        }

        Ok(
            select_coins_of(CoinSelectionAsset::Cat(asset_id), selectable_coins, amount)?
                .into_iter()
                .map(|coin| cats[&coin])
                .collect(),
        )
    }

    pub async fn spend(
        &self,
        ctx: &mut SpendContext,
        selected_coin_ids: Vec<Bytes32>,
        actions: &[Action],
    ) -> Result<Outputs, WalletError> {
        let mut spends = self.prepare_spends(ctx, selected_coin_ids, actions).await?;
        let deltas = spends.apply(ctx, actions)?;
        self.complete_spends(ctx, &deltas, spends).await
    }

    pub async fn prepare_spends_for_selection(
        &self,
        ctx: &mut SpendContext,
        selected_coin_ids: &[Bytes32],
    ) -> Result<Spends, WalletError> {
        for &coin_id in selected_coin_ids {
            if self.db.is_held_coin(coin_id).await? {
                return Err(WalletError::HeldCoin(coin_id));
            }
        }

        self.prepare_spends_with_held_coins(ctx, selected_coin_ids)
            .await
    }

    /// Coins that are held for a vault can only be spent by what creates the vault, or what gives
    /// up on that.
    pub(crate) async fn prepare_spends_with_held_coins(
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
        )
        .await
    }

    async fn select_spends_for_deltas(
        &self,
        ctx: &mut SpendContext,
        spends: &mut Spends,
        mut deltas: Deltas,
        excluded_coin_ids: &[Bytes32],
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
            // A pass-through NFT comes from the offer. Wallet-selected NFTs still need
            // the current unspent coin lookup, even if a caller supplied a coin ID.
            if let Some(nft) = spends.nfts.get(&id)
                && nft.last()?.kind.is_settlement()
            {
                continue;
            }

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
                        .select_xch_coins(coin_amount(required_amount)?, &selected_coin_ids)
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
        let expires_at = self.transaction_expires_at()?;

        // A vault says when all of it expires, so its coins don't have to.
        if let Some(expires_at) = expires_at
            && self.kind.launcher_id().is_none()
        {
            spends.conditions.required = spends
                .conditions
                .required
                .assert_before_seconds_absolute(expires_at);
        }

        let markers = self.place_vault_markers(ctx, &mut spends).await?;

        self.complete_all_spends(ctx, deltas, spends, expires_at, &markers)
            .await
    }

    /// Leaves the markers that the vault's recovery keys don't have yet. The coin that creates one
    /// has to be XCH, since a token's puzzle would put it somewhere else. If there isn't any, the
    /// markers are returned, for the vault to create them itself.
    async fn place_vault_markers(
        &self,
        ctx: &mut SpendContext,
        spends: &mut Spends,
    ) -> Result<Vec<VaultMarker>, WalletError> {
        let Some(launcher_id) = self.kind.launcher_id() else {
            return Ok(Vec::new());
        };
        let Some(config) = self.vault_status().await?.config else {
            return Ok(Vec::new());
        };
        let markers =
            missing_vault_markers(&self.db, launcher_id, config.recovery.bls_keys()).await?;

        // The conditions go to the first XCH coin that can have any.
        if spends
            .xch
            .items
            .iter()
            .any(|item| item.kind.is_conditions())
        {
            for marker in markers {
                let marker = marker.create_coin(ctx)?;
                spends.conditions.required =
                    mem::take(&mut spends.conditions.required).with(marker);
            }

            return Ok(Vec::new());
        }

        // This would only work for the vault's current coin, which something else is about to spend.
        if self.db.is_vault_transaction_pending().await? {
            return Ok(Vec::new());
        }

        Ok(markers)
    }

    /// Finishes the spends without the wallet's transaction expiration, for offers, which can
    /// be taken until their own expiration instead. That has to be in the spends already, but a
    /// vault needs to know it as well.
    pub async fn complete_spends_with_vault_expiration(
        &self,
        ctx: &mut SpendContext,
        deltas: &Deltas,
        spends: Spends,
        vault_expires_at: Option<u64>,
    ) -> Result<Outputs, WalletError> {
        self.complete_all_spends(ctx, deltas, spends, vault_expires_at, &[])
            .await
    }

    async fn complete_all_spends(
        &self,
        ctx: &mut SpendContext,
        deltas: &Deltas,
        spends: Spends,
        vault_expires_at: Option<u64>,
        vault_markers: &[VaultMarker],
    ) -> Result<Outputs, WalletError> {
        self.ensure_spendable()?;

        let mut vault = self.vault_spender().await?;
        let outputs = self
            .complete_coin_spends(ctx, deltas, spends, vault.as_mut())
            .await?;

        if let Some(vault) = vault {
            vault.finish(ctx, vault_expires_at, vault_markers)?;
        }

        Ok(outputs)
    }

    /// The vault that approves what this wallet spends, if it's for one.
    async fn vault_spender(&self) -> Result<Option<VaultSpender>, WalletError> {
        Ok(match &self.kind {
            WalletKind::Vault { launcher_id, keys } => {
                // Once its keys change, what they've signed isn't valid anymore.
                if self.db.is_vault_changing().await? {
                    return Err(WalletError::VaultIsChanging);
                }

                Some(VaultSpender::new(
                    *launcher_id,
                    &self.vault_status().await?,
                    keys,
                )?)
            }
            WalletKind::Bls { .. } | WalletKind::Watch => None,
        })
    }

    /// Spends every coin except for the vault, which has to be finished after this.
    pub(crate) async fn complete_coin_spends(
        &self,
        ctx: &mut SpendContext,
        deltas: &Deltas,
        spends: Spends,
        mut vault: Option<&mut VaultSpender>,
    ) -> Result<Outputs, WalletError> {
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
                    let coin_id = asset.coin().coin_id();

                    let Some(p2_puzzle) = p2_puzzles.get(&asset.p2_puzzle_hash()) else {
                        return Err(DriverError::MissingKey.into());
                    };

                    match p2_puzzle {
                        P2Puzzle::PublicKey(public_key) => spend_custody(
                            ctx,
                            None,
                            Custody::PublicKey(*public_key),
                            coin_id,
                            spend.finish(),
                        )?,
                        P2Puzzle::Clawback(clawback) if clawback.version == 1 => {
                            // The V1 key lookup only resolves the sender key, since the sender can
                            // claw back at any time. Receivers must go through claim_clawback.
                            let Some(custody) = clawback.custody else {
                                if self
                                    .db
                                    .custody(clawback.receiver_puzzle_hash)
                                    .await?
                                    .is_some()
                                {
                                    return Err(WalletError::ClawbackClaimRequired);
                                }

                                return Err(DriverError::MissingKey.into());
                            };

                            let spend = spend_custody(
                                ctx,
                                vault.as_deref_mut(),
                                custody,
                                coin_id,
                                spend.finish(),
                            )?;

                            ClawbackV1::new(
                                clawback.seconds,
                                clawback.sender_puzzle_hash,
                                clawback.receiver_puzzle_hash,
                            )
                            .sender_spend(ctx, spend)?
                        }
                        P2Puzzle::Clawback(clawback) => {
                            let Some(custody) = clawback.custody else {
                                return Err(DriverError::MissingKey.into());
                            };

                            let spend = spend_custody(
                                ctx,
                                vault.as_deref_mut(),
                                custody,
                                coin_id,
                                spend.finish(),
                            )?;
                            let owner = ctx.tree_hash(spend.puzzle);
                            let is_receiver = owner == clawback.receiver_puzzle_hash.into();
                            let is_sender = owner == clawback.sender_puzzle_hash.into();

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
                            let spend = spend_custody(
                                ctx,
                                vault.as_deref_mut(),
                                underlying.custody,
                                coin_id,
                                spend.finish(),
                            )?;

                            let underlying = OptionUnderlying::new(
                                underlying.launcher_id,
                                ctx.tree_hash(spend.puzzle).into(),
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
                        P2Puzzle::Vault { nonce } => spend_custody(
                            ctx,
                            vault.as_deref_mut(),
                            Custody::Vault { nonce: *nonce },
                            coin_id,
                            spend.finish(),
                        )?,
                        P2Puzzle::VaultReserved(reserved) => vault
                            .as_deref_mut()
                            .ok_or(DriverError::MissingKey)?
                            .spend_reserved_coin(ctx, coin_id, *reserved, spend.finish())?,
                        P2Puzzle::PartialOffer(partial_offer) => {
                            // The maker's own puzzle is one of the two leaves of a partial
                            // offer coin, which is how what's left of it is clawed back.
                            let Some(custody) = partial_offer.custody else {
                                return Err(DriverError::MissingKey.into());
                            };

                            let spend = spend_custody(
                                ctx,
                                vault.as_deref_mut(),
                                custody,
                                coin_id,
                                spend.finish(),
                            )?;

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

/// Spends a coin at one of the wallet's own addresses, or the wallet's side of a coin that has more
/// than one.
fn spend_custody(
    ctx: &mut SpendContext,
    vault: Option<&mut VaultSpender>,
    custody: Custody,
    coin_id: Bytes32,
    conditions: Conditions,
) -> Result<Spend, WalletError> {
    match custody {
        Custody::PublicKey(public_key) => {
            Ok(StandardLayer::new(public_key).spend_with_conditions(ctx, conditions)?)
        }
        Custody::Vault { nonce } => vault
            .ok_or(WalletError::NotVault)?
            .spend_coin(ctx, coin_id, nonce, conditions),
    }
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
