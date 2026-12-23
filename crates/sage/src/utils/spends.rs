use chia_wallet_sdk::prelude::*;
use sage_wallet::{
    SpendGuard, SyncCommand, Transaction, WalletKind, insert_transaction, is_fully_signed,
};

use crate::{Deadline, Error, Result, Sage, SpendOrigin};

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
                .sign_vault_transaction(&wallet, coin_spends, partial, origin)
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
        spends: &SpendGuard<'_>,
    ) -> Result<()> {
        // A transaction past its deadline can't be included in a block, which is how a taken
        // offer that expired while it waited to be submitted would fail.
        if self
            .deadline_has_passed(Deadline::of_spends(&spend_bundle.coin_spends))
            .await
        {
            return Err(Error::TransactionExpired);
        }

        let handle_sends = self.recheck_handle_sends(&spend_bundle.coin_spends).await?;

        if handle_sends.is_empty() {
            return self.submit_unchecked(spend_bundle, spends).await;
        }

        let coin_spends = spend_bundle.coin_spends.clone();

        if let Err(error) = self.submit_unchecked(spend_bundle, spends).await {
            // It may be submitted again, and has to be checked again then.
            self.remember_handle_sends(&coin_spends, handle_sends);
            return Err(error);
        }

        self.record_handle_sends(&handle_sends).await;
        Ok(())
    }

    /// Saves a transaction to be submitted by the transaction queue, which marks its coins as
    /// spent so that they aren't selected again.
    pub(crate) async fn submit_unchecked(
        &self,
        spend_bundle: SpendBundle,
        _spends: &SpendGuard<'_>,
    ) -> Result<()> {
        let wallet = self.wallet()?;
        let peer = self
            .peer_state
            .lock()
            .await
            .acquire_peer()
            .ok_or(Error::NoPeers)?;

        let subscriptions = insert_transaction(
            &wallet.db,
            &peer,
            wallet.genesis_challenge,
            spend_bundle.name(),
            Transaction::from_coin_spends(spend_bundle.coin_spends)?,
            spend_bundle.aggregated_signature,
        )
        .await?;

        self.command_sender
            .send(SyncCommand::SubscribeCoins {
                coin_ids: subscriptions,
            })
            .await?;

        Ok(())
    }
}
