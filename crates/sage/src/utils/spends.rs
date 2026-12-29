use chia_wallet_sdk::prelude::*;
use sage_wallet::{SpendGuard, SyncCommand, Wallet, WalletKind, is_fully_signed};
use tracing::warn;

use crate::{CheckedHandleSends, Error, Result, Sage, SpendOrigin, SubmissionMode};

impl Sage {
    /// Signs a transaction that Sage has just made.
    pub(crate) async fn sign(
        &self,
        coin_spends: Vec<CoinSpend>,
        partial: bool,
    ) -> Result<SpendBundle> {
        self.sign_from(coin_spends, partial, SpendOrigin::Sage)
            .await
    }

    pub(crate) async fn sign_from(
        &self,
        coin_spends: Vec<CoinSpend>,
        partial: bool,
        origin: SpendOrigin,
    ) -> Result<SpendBundle> {
        let wallet = self.wallet()?;

        if matches!(wallet.kind, WalletKind::Vault { .. }) {
            return self
                .sign_vault_transaction(&wallet, coin_spends, partial, origin, &[])
                .await;
        }

        let master_sk = self.master_secret_key(&wallet)?;

        let spend_bundle = wallet
            .sign_transaction(
                SpendBundle::new(coin_spends, Signature::default()),
                &AggSigConstants::new(self.network().agg_sig_me()),
                master_sk,
                partial,
            )
            .await?;

        Ok(spend_bundle)
    }

    pub(crate) fn is_fully_signed(
        &self,
        coin_spends: &[CoinSpend],
        signature: &Signature,
    ) -> Result<bool> {
        Ok(is_fully_signed(
            coin_spends,
            signature,
            &AggSigConstants::new(self.network().agg_sig_me()),
        )?)
    }

    /// Submits a transaction, unless its deadline has passed. If it was created by Sage with
    /// handle recipients, they're resolved again first, and it's only submitted if they still
    /// resolve to the same addresses.
    pub(crate) async fn submit(
        &self,
        spend_bundle: SpendBundle,
        is_own: bool,
        spends: &SpendGuard<'_>,
    ) -> Result<()> {
        let checked = self
            .check_submission(&spend_bundle.coin_spends, SubmissionMode::Queued)
            .await?;
        self.submit_rechecked(spend_bundle, is_own, spends, checked)
            .await
    }

    pub(crate) async fn submit_rechecked(
        &self,
        spend_bundle: SpendBundle,
        is_own: bool,
        spends: &SpendGuard<'_>,
        checked: Option<CheckedHandleSends>,
    ) -> Result<()> {
        let wallet = self.wallet()?;
        self.submit_unchecked(spend_bundle, is_own, spends).await?;
        self.finish_handle_submission(&wallet, checked).await;
        Ok(())
    }

    pub(crate) async fn finish_handle_submission(
        &self,
        wallet: &Wallet,
        checked: Option<CheckedHandleSends>,
    ) {
        if let Some(checked) = checked {
            self.record_handle_sends(&checked.to_record).await;
            // The transaction is already queued. A cleanup error must not report it as failed.
            if let Err(error) = wallet.db.remove_pending_handle_sends(checked.key).await {
                warn!("Failed to remove submitted handle recipients: {error}");
            }
        }
    }

    /// Saves a transaction to be submitted by the transaction queue, which marks its coins as
    /// spent so that they aren't selected again. `is_own` is whether this wallet just signed it.
    pub(crate) async fn submit_unchecked(
        &self,
        spend_bundle: SpendBundle,
        is_own: bool,
        _spends: &SpendGuard<'_>,
    ) -> Result<()> {
        let wallet = self.wallet()?;
        let peer = self
            .peer_state
            .lock()
            .await
            .acquire_peer()
            .ok_or(Error::NoPeers)?;

        let subscriptions = wallet
            .insert_submitted_transaction(&peer, spend_bundle, is_own)
            .await?;

        self.command_sender
            .send(SyncCommand::SubscribeCoins {
                coin_ids: subscriptions,
            })
            .await?;

        Ok(())
    }
}
