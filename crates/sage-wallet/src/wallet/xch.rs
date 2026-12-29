use std::time::{SystemTime, UNIX_EPOCH};

use chia_wallet_sdk::{
    driver::{Clawback as ClawbackV1, ClawbackV2},
    prelude::*,
};
use indexmap::IndexSet;
use sage_database::{Clawback, CoinKind, CoinRow, Database, P2Puzzle};

use crate::{
    VaultSpender, WalletError,
    wallet::memos::{Hint, calculate_memos},
};

use super::{Wallet, spend_custody, version_remark};

/// Loads a confirmed, unspent clawback coin and its clawback info, checking that it has the expected version.
async fn unspent_clawback(
    db: &Database,
    coin_id: Bytes32,
    version: u8,
) -> Result<(CoinKind, CoinRow, Clawback), WalletError> {
    // CoinRow::kind is always Xch, so the kind has to be looked up separately
    let Some(kind) = db.coin_kind(coin_id).await? else {
        return Err(WalletError::MissingCoin(coin_id));
    };

    let Some(row) = db.coins_by_ids(&[coin_id]).await?.into_iter().next() else {
        return Err(WalletError::MissingCoin(coin_id));
    };

    if row.spent_height.is_some() || row.mempool_item_hash.is_some() || row.offer_hash.is_some() {
        return Err(WalletError::ClawbackAlreadySpentOrPending(coin_id));
    }

    if row.created_height.is_none() {
        return Err(WalletError::ClawbackUnconfirmed(coin_id));
    }

    let P2Puzzle::Clawback(clawback) = db.p2_puzzle(row.p2_puzzle_hash).await? else {
        return Err(WalletError::MissingClawbackInfo(coin_id));
    };

    if clawback.version != version {
        return Err(WalletError::ClawbackVersionMismatch {
            coin_id,
            expected: version,
            actual: clawback.version,
        });
    }

    Ok((kind, row, clawback))
}

/// Removes duplicate coin ids, which would otherwise result in the same coin being spent twice.
fn dedup_coin_ids(coin_ids: Vec<Bytes32>) -> Vec<Bytes32> {
    coin_ids
        .into_iter()
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect()
}

impl Wallet {
    /// Sends the given amount of XCH to the given puzzle hash, minus the fee.
    pub async fn send_xch(
        &self,
        amounts: Vec<(Bytes32, u64)>,
        fee: u64,
        memos: Vec<Bytes>,
        clawback: Option<u64>,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        self.send_xch_with_coins(amounts, fee, memos, clawback, Vec::new())
            .await
    }

    /// As [`Self::send_xch`], spending `selected_coin_ids` first; coin selection only adds
    /// what they do not cover.
    pub async fn send_xch_with_coins(
        &self,
        amounts: Vec<(Bytes32, u64)>,
        fee: u64,
        memos: Vec<Bytes>,
        clawback: Option<u64>,
        selected_coin_ids: Vec<Bytes32>,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        let sender_puzzle_hash = self.change_p2_puzzle_hash().await?;

        let mut ctx = SpendContext::new();
        let mut actions = vec![Action::fee(fee)];

        for (puzzle_hash, amount) in amounts {
            let clawback = clawback.map(|seconds| {
                ClawbackV2::new(sender_puzzle_hash, puzzle_hash, seconds, amount, false)
            });

            let memos = calculate_memos(
                &mut ctx,
                if let Some(clawback) = clawback {
                    Hint::Clawback(clawback)
                } else {
                    Hint::None
                },
                memos.clone(),
            )?;

            let p2_puzzle_hash = if let Some(clawback) = clawback {
                clawback.tree_hash().into()
            } else {
                puzzle_hash
            };

            actions.push(Action::send(Id::Xch, p2_puzzle_hash, amount, memos));
        }

        self.spend(&mut ctx, selected_coin_ids, &actions).await?;

        Ok(ctx.take())
    }

    pub async fn finalize_clawback(
        &self,
        coin_ids: Vec<Bytes32>,
        fee: u64,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        // Without a fee, this doesn't go through the usual spend path, so it's checked here.
        self.ensure_spendable()?;

        let coin_ids = dedup_coin_ids(coin_ids);
        let mut ctx = SpendContext::new();

        // Anyone can push a clawback through to its receiver, and the spend can't carry any
        // conditions, so it can't expire unless a fee spend is added below. Confirming late
        // only sends the coin where it was always going.
        for &coin_id in &coin_ids {
            let (kind, row, clawback) = unspent_clawback(&self.db, coin_id, 2).await?;

            match kind {
                CoinKind::Xch => {
                    ClawbackV2::new(
                        clawback.sender_puzzle_hash,
                        clawback.receiver_puzzle_hash,
                        clawback.seconds,
                        row.coin.amount,
                        false,
                    )
                    .push_through_coin_spend(&mut ctx, row.coin)?;
                }
                CoinKind::Cat => {
                    let Some(cat) = self.db.cat_coin(coin_id).await? else {
                        return Err(WalletError::MissingCatCoin(coin_id));
                    };

                    let spend = ClawbackV2::new(
                        clawback.sender_puzzle_hash,
                        clawback.receiver_puzzle_hash,
                        clawback.seconds,
                        cat.coin.amount,
                        true,
                    )
                    .push_through_spend(&mut ctx)?;

                    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;
                }
                kind => {
                    return Err(WalletError::UnsupportedClawbackCoinKind(kind));
                }
            }
        }

        if fee > 0 {
            let vault = self.vault_spender().await?;
            self.finish_clawbacks(&mut ctx, &coin_ids, fee, vault)
                .await?;
        }

        Ok(ctx.take())
    }

    pub async fn claim_clawback(
        &self,
        coin_ids: Vec<Bytes32>,
        fee: u64,
    ) -> Result<Vec<CoinSpend>, WalletError> {
        let coin_ids = dedup_coin_ids(coin_ids);
        let mut ctx = SpendContext::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut vault = self.vault_spender().await?;

        // Without a fee, the claim is the whole transaction, so it carries the expiration. A vault
        // says when all of it expires.
        let mut conditions = Conditions::new();

        if vault.is_none() {
            conditions = conditions.with(version_remark(&mut ctx)?);
        }

        if let Some(expires_at) = self.transaction_expires_at()?
            && vault.is_none()
        {
            conditions = conditions.assert_before_seconds_absolute(expires_at);
        }

        for &coin_id in &coin_ids {
            let (kind, row, clawback) = unspent_clawback(&self.db, coin_id, 1).await?;

            if kind != CoinKind::Xch {
                return Err(WalletError::UnsupportedClawbackCoinKind(kind));
            }

            // Preflight relative lock when created_timestamp is known; otherwise defer to chain.
            if let Some(created_timestamp) = row.created_timestamp
                && now < created_timestamp.saturating_add(clawback.seconds)
            {
                return Err(WalletError::ClawbackNotYetClaimable(coin_id));
            }

            // Receiver path only — sender claws via combine / complete_spends.
            let Some(custody) = self.db.custody(clawback.receiver_puzzle_hash).await? else {
                return Err(WalletError::UnknownPublicKey);
            };

            let hint = ctx.hint(clawback.receiver_puzzle_hash)?;
            let conditions = conditions.clone().create_coin(
                clawback.receiver_puzzle_hash,
                row.coin.amount,
                hint,
            );
            let spend = spend_custody(&mut ctx, vault.as_mut(), custody, coin_id, conditions)?;
            let spend = ClawbackV1::new(
                clawback.seconds,
                clawback.sender_puzzle_hash,
                clawback.receiver_puzzle_hash,
            )
            .receiver_spend(&mut ctx, spend)?;

            ctx.spend(row.coin, spend)?;
        }

        self.finish_clawbacks(&mut ctx, &coin_ids, fee, vault)
            .await?;

        Ok(ctx.take())
    }

    /// Pays the fee, and has the vault approve everything if there is one.
    async fn finish_clawbacks(
        &self,
        ctx: &mut SpendContext,
        coin_ids: &[Bytes32],
        fee: u64,
        mut vault: Option<VaultSpender>,
    ) -> Result<(), WalletError> {
        let expires_at = self.transaction_expires_at()?;

        if fee > 0 {
            self.add_clawback_fee(ctx, coin_ids, fee, expires_at, vault.as_mut())
                .await?;
        }

        if let Some(vault) = vault {
            vault.finish(ctx, expires_at, &[])?;
        }

        Ok(())
    }

    /// Pays the fee with other coins, which are tied to the clawback spends so that the fee
    /// can't be separated from them.
    async fn add_clawback_fee(
        &self,
        ctx: &mut SpendContext,
        coin_ids: &[Bytes32],
        fee: u64,
        expires_at: Option<u64>,
        vault: Option<&mut VaultSpender>,
    ) -> Result<(), WalletError> {
        let actions = [Action::fee(fee)];

        let mut spends = self.prepare_spends_for_selection(ctx, &[]).await?;
        self.select_spends_excluding(ctx, &mut spends, &actions, coin_ids)
            .await?;

        for &coin_id in coin_ids {
            spends
                .conditions
                .required
                .push(AssertConcurrentSpend::new(coin_id));
        }

        if let Some(expires_at) = expires_at
            && vault.is_none()
        {
            spends
                .conditions
                .required
                .push(AssertBeforeSecondsAbsolute::new(expires_at));
        }

        let deltas = spends.apply(ctx, &actions)?;
        self.complete_coin_spends(ctx, &deltas, spends, vault)
            .await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use chia_wallet_sdk::{
        chia::{
            bls::{DerivableKey, master_to_wallet_unhardened_intermediate},
            puzzle_types::DeriveSynthetic,
        },
        driver::{Clawback as ClawbackV1, SpendContext, StandardLayer},
        prelude::*,
    };
    use sage_database::{AssetFilter, CoinFilterMode, CoinSortMode, P2Puzzle};
    use test_log::test;
    use tokio::time::sleep;

    use crate::{CoinSelectionAsset, SyncEvent, TestWallet, WalletError, assert_before_seconds};

    // Test-only: Sage never creates V1. Emits REMARK metadata + receiver discovery hint.
    // Returns (coin_id, info, inclusion_block_timestamp).
    async fn create_v1_clawback(
        sender: &TestWallet,
        receiver_puzzle_hash: Bytes32,
        amount: u64,
        timelock: u64,
    ) -> anyhow::Result<(Bytes32, ClawbackV1, u64)> {
        let coins = sender.wallet.db.selectable_xch_coins().await?;
        let coin = coins
            .into_iter()
            .find(|c| c.amount >= amount)
            .expect("sender needs a selectable coin");

        let intermediate = master_to_wallet_unhardened_intermediate(&sender.master_sk);
        let synthetic = intermediate.derive_unhardened(0).derive_synthetic();
        let sender_p2 = StandardLayer::new(synthetic.public_key());

        let clawback = ClawbackV1::new(timelock, sender.puzzle_hash, receiver_puzzle_hash);
        let clawback_ph: Bytes32 = clawback.tree_hash().into();

        let mut ctx = SpendContext::new();
        let hint = ctx.hint(receiver_puzzle_hash)?;
        let mut conditions = Conditions::new().create_coin(clawback_ph, amount, hint);
        conditions = conditions.with(clawback.get_remark_condition(&mut ctx)?);

        if coin.amount > amount {
            let change_hint = ctx.hint(sender.puzzle_hash)?;
            conditions =
                conditions.create_coin(sender.puzzle_hash, coin.amount - amount, change_hint);
        }

        sender_p2.spend(&mut ctx, coin, conditions)?;
        let coin_spends = ctx.take();
        sender.transact(coin_spends).await?;
        // Inclusion block with wall-clock time (BlockTimeQueue is off in testing mode).
        let inclusion_timestamp = sender.new_block_with_current_time().await?;

        let parent_id = coin.coin_id();
        let clawback_coin_id = Coin::new(parent_id, clawback_ph, amount).coin_id();
        Ok((clawback_coin_id, clawback, inclusion_timestamp))
    }

    async fn wait_for_clawback_coin(
        wallet: &TestWallet,
        coin_id: Bytes32,
        filter: CoinFilterMode,
    ) -> anyhow::Result<()> {
        for _ in 0..50 {
            let (rows, _) = wallet
                .wallet
                .db
                .coin_records(
                    AssetFilter::Id(Bytes32::default()),
                    100,
                    0,
                    CoinSortMode::CreatedHeight,
                    false,
                    filter,
                )
                .await?;
            if rows.iter().any(|r| r.coin.coin_id() == coin_id) {
                return Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::bail!(
            "timed out waiting for clawback coin {}",
            hex::encode(coin_id)
        );
    }

    /// Seed `blocks.timestamp` for the coin's created height.
    /// Test mode disables `BlockTimeQueue`, so relative-lock preflight never sees a timestamp otherwise.
    async fn seed_created_timestamp(
        wallet: &TestWallet,
        coin_id: Bytes32,
        timestamp: u64,
    ) -> anyhow::Result<()> {
        for _ in 0..50 {
            let rows = wallet.wallet.db.coins_by_ids(&[coin_id]).await?;
            if let Some(row) = rows.first()
                && let Some(height) = row.created_height
            {
                let header_hash =
                    wallet
                        .wallet
                        .db
                        .latest_peak()
                        .await?
                        .map_or_default(|(peak_height, hash)| {
                            if peak_height == height {
                                hash
                            } else {
                                Bytes32::default()
                            }
                        });
                wallet
                    .wallet
                    .db
                    .insert_block(height, header_hash, Some(timestamp.try_into()?), false)
                    .await?;
                let rows = wallet.wallet.db.coins_by_ids(&[coin_id]).await?;
                if rows.first().and_then(|r| r.created_timestamp) == Some(timestamp) {
                    return Ok(());
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::bail!(
            "timed out seeding created_timestamp on {}",
            hex::encode(coin_id)
        );
    }

    #[test(tokio::test)]
    async fn test_send_xch() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;

        let coin_spends = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 1000)], 0, vec![], None)
            .await?;

        assert_eq!(coin_spends.len(), 1);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_send_xch_short_of_the_fee() -> anyhow::Result<()> {
        let test = TestWallet::new(1000).await?;

        let error = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 1000)], 1, vec![], None)
            .await
            .expect_err("the fee doesn't fit");

        assert!(matches!(
            error,
            WalletError::InsufficientCoins {
                asset: CoinSelectionAsset::Xch,
                needed: 1001,
                available: 1000,
                ..
            }
        ));

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_send_xch_transaction_expiration() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;

        // Without an expiration, nothing is asserted.
        let coin_spends = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 1000)], 0, vec![], None)
            .await?;
        assert!(assert_before_seconds(&coin_spends)?.is_empty());

        test.wallet.set_transaction_expiration(3600);

        let before = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let coin_spends = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 1000)], 0, vec![], None)
            .await?;
        let after = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        let timestamps = assert_before_seconds(&coin_spends)?;
        assert_eq!(timestamps.len(), 1);
        assert!((before + 3600..=after + 3600).contains(&timestamps[0]));

        // It can still be confirmed before it expires.
        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.xch_balance().await?, 1000);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_expired_transaction_is_dropped() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;
        test.wallet.set_transaction_expiration(3600);

        let coin_spends = test
            .wallet
            .send_xch(vec![(Bytes32::new([1; 32]), 1000)], 0, vec![], None)
            .await?;
        let expires_at = assert_before_seconds(&coin_spends)?[0];

        // The chain reaches the expiration before the transaction is submitted.
        {
            let mut sim = test.sim.lock().await;
            sim.set_next_timestamp(expires_at)?;
            sim.create_block();
        }

        test.transact(coin_spends).await?;
        test.consume_until(|event| matches!(event, SyncEvent::TransactionFailed { .. }))
            .await;

        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert!(test.wallet.db.mempool_items().await?.is_empty());

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_send_xch_change() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;

        let coin_spends = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 250)], 250, vec![], None)
            .await?;

        assert_eq!(coin_spends.len(), 1);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.xch_balance().await?, 750);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 2);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_send_xch_hardened() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;

        let coin_spends = test
            .wallet
            .send_xch(vec![(test.hardened_puzzle_hash, 1000)], 0, vec![], None)
            .await?;

        assert_eq!(coin_spends.len(), 1);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        let coin_spends = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 1000)], 0, vec![], None)
            .await?;

        assert_eq!(coin_spends.len(), 1);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_send_xch_with_clawback_self() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;

        let timestamp = test.new_block_with_current_time().await?;

        let coin_spends = test
            .wallet
            .send_xch(
                vec![(test.puzzle_hash, 1000)],
                0,
                vec![],
                Some(timestamp + 5),
            )
            .await?;

        assert_eq!(coin_spends.len(), 1);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 0);

        sleep(Duration::from_secs(6)).await;
        test.new_block_with_current_time().await?;

        assert_eq!(test.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        let coin_spends = test
            .wallet
            .send_xch(vec![(test.puzzle_hash, 1000)], 0, vec![], None)
            .await?;

        assert_eq!(coin_spends.len(), 1);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.selectable_xch_coins().await?.len(), 1);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_send_xch_with_clawback_external() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        let timestamp = alice.new_block_with_current_time().await?;

        let coin_spends = alice
            .wallet
            .send_xch(
                vec![(bob.puzzle_hash, 1000)],
                0,
                vec![],
                Some(timestamp + 5),
            )
            .await?;

        assert_eq!(coin_spends.len(), 1);

        alice.transact(coin_spends).await?;

        alice.wait_for_coins().await;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(alice.wallet.db.selectable_xch_coins().await?.len(), 0);

        bob.wait_for_puzzles().await;

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.selectable_xch_coins().await?.len(), 0);

        sleep(Duration::from_secs(6)).await;
        bob.new_block_with_current_time().await?;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(alice.wallet.db.selectable_xch_coins().await?.len(), 0);

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.selectable_xch_coins().await?.len(), 1);

        let coin_spends = bob
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 1000)], 0, vec![], None)
            .await?;

        assert_eq!(coin_spends.len(), 1);

        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;
        alice.wait_for_coins().await;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(alice.wallet.db.selectable_xch_coins().await?.len(), 1);

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.selectable_xch_coins().await?.len(), 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_sender_clawback() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        // Long relative lock (fits in i64); sender claws back before claim is possible.
        let (clawback_id, _, _) =
            create_v1_clawback(&alice, bob.puzzle_hash, 1000, 86_400 * 365 * 10).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;

        wait_for_clawback_coin(&alice, clawback_id, CoinFilterMode::Clawback).await?;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);

        let coin_spends = alice.wallet.combine(vec![clawback_id], 0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_sender_clawback_after_lock() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        // V1 sender may claw back even after the relative lock has elapsed (until claimed).
        let timelock = 1;
        let (clawback_id, _, _) =
            create_v1_clawback(&alice, bob.puzzle_hash, 1000, timelock).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;
        wait_for_clawback_coin(&alice, clawback_id, CoinFilterMode::Clawback).await?;

        sleep(Duration::from_secs(timelock + 1)).await;
        alice.new_block_with_current_time().await?;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 0);
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);

        let coin_spends = alice.wallet.combine(vec![clawback_id], 0).await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;

        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_receiver_claim() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        let timelock = 1;
        let (clawback_id, _, inclusion_ts) =
            create_v1_clawback(&alice, bob.puzzle_hash, 1000, timelock).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;
        seed_created_timestamp(&bob, clawback_id, inclusion_ts).await?;

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);

        sleep(Duration::from_secs(timelock + 1)).await;
        bob.new_block_with_current_time().await?;

        // Without a fee, the claim is the whole transaction, so it carries the expiration.
        bob.wallet.set_transaction_expiration(3600);
        let coin_spends = bob.wallet.claim_clawback(vec![clawback_id], 0).await?;
        assert_eq!(assert_before_seconds(&coin_spends)?.len(), 1);
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_expired_receiver_coin_is_not_selected() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(1000).await?;

        alice.new_block_with_current_time().await?;

        // The smallest coin and an exact match for the send, so selection would prefer it.
        let timelock = 1;
        let (clawback_id, _, inclusion_ts) =
            create_v1_clawback(&alice, bob.puzzle_hash, 1, timelock).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;
        seed_created_timestamp(&bob, clawback_id, inclusion_ts).await?;

        sleep(Duration::from_secs(timelock + 1)).await;
        bob.new_block_with_current_time().await?;

        // It stays visible as a clawback, but isn't part of the balance until it's claimed.
        wait_for_clawback_coin(&bob, clawback_id, CoinFilterMode::Clawback).await?;
        assert_eq!(bob.wallet.db.xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1000);
        assert!(
            !bob.wallet
                .db
                .selectable_xch_coins()
                .await?
                .iter()
                .any(|coin| coin.coin_id() == clawback_id)
        );

        // Explicitly spending it through the normal path points at claim_clawback.
        let err = bob
            .wallet
            .combine(vec![clawback_id], 0)
            .await
            .expect_err("V1 receiver coins must be claimed");
        assert!(
            matches!(err, WalletError::ClawbackClaimRequired),
            "unexpected error: {err:?}"
        );

        let coin_spends = bob
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 1)], 0, vec![], None)
            .await?;
        assert!(
            !coin_spends
                .iter()
                .any(|spend| spend.coin.coin_id() == clawback_id)
        );
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;
        assert_eq!(bob.wallet.db.xch_balance().await?, 999);

        let coin_spends = bob.wallet.claim_clawback(vec![clawback_id], 0).await?;
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;
        assert_eq!(bob.wallet.db.xch_balance().await?, 1000);
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1000);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_claim_dedups_coin_ids() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        let timelock = 1;
        let (clawback_id, _, inclusion_ts) =
            create_v1_clawback(&alice, bob.puzzle_hash, 1000, timelock).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;
        seed_created_timestamp(&bob, clawback_id, inclusion_ts).await?;

        sleep(Duration::from_secs(timelock + 1)).await;
        bob.new_block_with_current_time().await?;

        let coin_spends = bob
            .wallet
            .claim_clawback(vec![clawback_id, clawback_id], 0)
            .await?;
        assert_eq!(coin_spends.len(), 1);
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1000);

        Ok(())
    }

    /// Claiming the same coins in another way has to work even if they were already signed.
    #[test(tokio::test)]
    async fn test_clawback_v1_claim_again() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(100).await?;

        alice.new_block_with_current_time().await?;

        let timelock = 1;
        let mut clawback_ids = Vec::new();

        for _ in 0..2 {
            let (clawback_id, _, inclusion_ts) =
                create_v1_clawback(&alice, bob.puzzle_hash, 500, timelock).await?;
            alice.wait_for_coins().await;
            bob.wait_for_puzzles().await;
            seed_created_timestamp(&bob, clawback_id, inclusion_ts).await?;
            clawback_ids.push(clawback_id);
        }

        sleep(Duration::from_secs(timelock + 1)).await;
        bob.new_block_with_current_time().await?;

        bob.wallet.set_transaction_expiration(0);
        for (coin_ids, fee) in [
            (&clawback_ids[..1], 0),
            (&clawback_ids[..1], 10),
            (&clawback_ids[1..], 0),
            (&clawback_ids[..], 0),
        ] {
            let coin_spends = bob.wallet.claim_clawback(coin_ids.to_vec(), fee).await?;
            bob.wallet
                .sign_transaction(
                    SpendBundle::new(coin_spends, Signature::default()),
                    &bob.agg_sig,
                    bob.master_sk.clone(),
                    false,
                )
                .await?;
        }

        let coin_spends = bob.wallet.claim_clawback(clawback_ids, 10).await?;
        assert_eq!(coin_spends.len(), 3);
        bob.transact(coin_spends).await?;
        bob.wait_for_coins().await;
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1090);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_claim_before_lock() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        // Long enough that wall-clock now cannot satisfy preflight.
        let timelock = 3600;
        let (clawback_id, _, inclusion_ts) =
            create_v1_clawback(&alice, bob.puzzle_hash, 1000, timelock).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;
        // Without this, testing mode leaves created_timestamp NULL and preflight is skipped.
        seed_created_timestamp(&bob, clawback_id, inclusion_ts).await?;

        let err = bob
            .wallet
            .claim_clawback(vec![clawback_id], 0)
            .await
            .expect_err("claim before relative lock should fail");
        assert!(
            matches!(err, WalletError::ClawbackNotYetClaimable(_)),
            "unexpected error: {err:?}"
        );
        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_finalize_rejects_v1() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        let (clawback_id, _, _) = create_v1_clawback(&alice, bob.puzzle_hash, 1000, 3600).await?;

        alice.wait_for_coins().await;
        wait_for_clawback_coin(&alice, clawback_id, CoinFilterMode::Clawback).await?;

        let err = alice
            .wallet
            .finalize_clawback(vec![clawback_id], 0)
            .await
            .expect_err("finalize is V2-only");
        assert!(matches!(
            err,
            WalletError::ClawbackVersionMismatch {
                expected: 2,
                actual: 1,
                ..
            }
        ));

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_claim_rejects_v2() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        let timestamp = alice.new_block_with_current_time().await?;

        let coin_spends = alice
            .wallet
            .send_xch(
                vec![(bob.puzzle_hash, 1000)],
                0,
                vec![],
                Some(timestamp + 3600),
            )
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;

        let (rows, _) = alice
            .wallet
            .db
            .coin_records(
                AssetFilter::Id(Bytes32::default()),
                10,
                0,
                CoinSortMode::CreatedHeight,
                false,
                CoinFilterMode::Clawback,
            )
            .await?;
        let coin_id = rows[0].coin.coin_id();
        assert_eq!(rows[0].clawback_version, Some(2));

        let err = bob
            .wallet
            .claim_clawback(vec![coin_id], 0)
            .await
            .expect_err("claim on V2 should fail");
        assert!(matches!(
            err,
            WalletError::ClawbackVersionMismatch {
                expected: 1,
                actual: 2,
                ..
            }
        ));

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v2_finalize() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        let timestamp = alice.new_block_with_current_time().await?;
        // Short absolute expiry so finalize is soon available.
        let expiry = timestamp + 2;

        let coin_spends = alice
            .wallet
            .send_xch(vec![(bob.puzzle_hash, 1000)], 0, vec![], Some(expiry))
            .await?;
        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;

        let (rows, _) = alice
            .wallet
            .db
            .coin_records(
                AssetFilter::Id(Bytes32::default()),
                10,
                0,
                CoinSortMode::CreatedHeight,
                false,
                CoinFilterMode::Clawback,
            )
            .await?;
        let coin_id = rows[0].coin.coin_id();
        assert_eq!(rows[0].clawback_version, Some(2));

        sleep(Duration::from_secs(3)).await;
        alice.new_block_with_current_time().await?;

        let coin_spends = alice.wallet.finalize_clawback(vec![coin_id], 0).await?;
        assert!(!coin_spends.is_empty());
        alice.transact(coin_spends).await?;
        bob.wait_for_coins().await;

        assert_eq!(bob.wallet.db.selectable_xch_balance().await?, 1000);
        assert_eq!(alice.wallet.db.selectable_xch_balance().await?, 0);

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_history_only_shows_own_custody() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        let timestamp = alice.new_block_with_current_time().await?;

        let coin_spends = alice
            .wallet
            .send_xch(
                vec![(bob.puzzle_hash, 1000)],
                0,
                vec![],
                Some(timestamp + 5),
            )
            .await?;

        alice.transact(coin_spends).await?;
        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;

        let (transactions, _) = alice.wallet.db.transactions(None, false, 10, 0).await?;

        let clawback_coin = transactions
            .iter()
            .flat_map(|transaction| &transaction.created)
            .find(|coin| coin.coin.amount == 1000)
            .expect("missing clawback coin")
            .coin;

        assert_ne!(clawback_coin.puzzle_hash, bob.puzzle_hash);

        // The sender doesn't see the receiver's address, and nobody sees the wrapper
        assert_eq!(alice.history_custody(clawback_coin.coin_id()).await?, None);
        assert_eq!(
            bob.history_custody(clawback_coin.coin_id()).await?,
            Some(bob.puzzle_hash)
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_clawback_v1_history_only_shows_own_custody() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let mut bob = alice.next(0).await?;

        alice.new_block_with_current_time().await?;

        let (clawback_id, _, _) = create_v1_clawback(&alice, bob.puzzle_hash, 1000, 3600).await?;

        alice.wait_for_coins().await;
        bob.wait_for_puzzles().await;

        assert_eq!(alice.history_custody(clawback_id).await?, None);
        assert_eq!(
            bob.history_custody(clawback_id).await?,
            Some(bob.puzzle_hash)
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_finalize_clawback_with_fee_excludes_clawback_coin() -> anyhow::Result<()> {
        let mut test = TestWallet::new(3000).await?;
        let timestamp = test.new_block_with_current_time().await?;

        let coin_spends = test
            .wallet
            .send_xch(
                vec![(test.puzzle_hash, 1000)],
                0,
                vec![],
                Some(timestamp + 1),
            )
            .await?;

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        sleep(Duration::from_secs(2)).await;
        test.new_block_with_current_time().await?;

        let mut clawback_coin_id = None;
        for coin in test.wallet.db.selectable_xch_coins().await? {
            if matches!(
                test.wallet.db.p2_puzzle(coin.puzzle_hash).await?,
                P2Puzzle::Clawback(_)
            ) {
                clawback_coin_id = Some(coin.coin_id());
                break;
            }
        }
        let clawback_coin_id = clawback_coin_id.expect("missing expired clawback coin");

        let coin_spends = test
            .wallet
            .finalize_clawback(vec![clawback_coin_id], 1)
            .await?;

        assert_eq!(coin_spends.len(), 2);

        test.transact(coin_spends).await?;
        test.wait_for_coins().await;

        assert!(
            test.wallet
                .db
                .selectable_xch_coins()
                .await?
                .iter()
                .all(|coin| coin.coin_id() != clawback_coin_id)
        );
        assert_eq!(test.wallet.db.selectable_xch_balance().await?, 2999);

        Ok(())
    }
}
