//! Paying the fee of something that a vault does with another wallet.

use chia_wallet_sdk::prelude::*;
use tracing::warn;

use crate::{
    FETCH_COINS_TIMEOUT, VaultMarker, Wallet, WalletError, WalletKind, WalletPeer,
    fetch_coins_from_peers,
};

/// A fee that another wallet pays for a vault.
#[derive(Debug, Clone, Copy)]
pub struct VaultPayment<'a> {
    /// The vault coin that has to be spent for the fee to be paid.
    pub vault_coin_id: Bytes32,
    pub fee: u64,
    pub expires_at: Option<u64>,
    /// Coins of the paying wallet that have to be spent, such as the ones that an earlier attempt
    /// used. Otherwise nodes wouldn't replace it with this one.
    pub coin_ids: &'a [Bytes32],
    /// Coins that the paying wallet can't use, even though it thinks that it can.
    pub excluded_coin_ids: &'a [Bytes32],
    /// Markers for the vault's recovery keys, which are only left if there's a fee.
    pub markers: &'a [VaultMarker],
}

impl Wallet {
    /// Pays the fee, and returns which coins it takes. They can only be spent like this along with
    /// that one vault coin. If nobody signs for the vault, which is only the case for finishing a
    /// recovery without the new keys, whoever can spend the vault in another way could take the fee
    /// for that instead.
    pub async fn pay_for_vault(
        &self,
        ctx: &mut SpendContext,
        payment: VaultPayment<'_>,
    ) -> Result<Vec<Bytes32>, WalletError> {
        if !matches!(self.kind, WalletKind::Bls { .. }) {
            return Err(WalletError::CannotPayForVault);
        }

        if payment.fee == 0 {
            return Ok(Vec::new());
        }

        let actions = [Action::fee(payment.fee)];
        let mut spends = self
            .prepare_spends_with_held_coins(ctx, payment.coin_ids)
            .await?;
        self.select_spends_excluding(ctx, &mut spends, &actions, payment.excluded_coin_ids)
            .await?;

        let coin_ids = spends.non_settlement_coin_ids();
        let deltas = spends.apply(ctx, &actions)?;

        let mut conditions = spends
            .conditions
            .required
            .assert_concurrent_spend(payment.vault_coin_id);

        if let Some(expires_at) = payment.expires_at {
            conditions = conditions.assert_before_seconds_absolute(expires_at);
        }

        // Only XCH coins are spent, so nothing wraps the markers.
        for marker in payment.markers {
            conditions = conditions.with(marker.create_coin(ctx)?);
        }

        spends.conditions.required = conditions;
        self.complete_spends_with_vault_expiration(ctx, &deltas, spends, None)
            .await?;

        Ok(coin_ids)
    }

    /// Finds out what happened to coins that were supposed to pay for vaults, and which change came
    /// from them, without syncing anything else.
    pub async fn update_payments(
        &self,
        peers: &[WalletPeer],
        coin_ids: &[Bytes32],
    ) -> Result<(), WalletError> {
        let mut coin_states = fetch_coins_from_peers(
            peers,
            coin_ids.to_vec(),
            self.genesis_challenge,
            FETCH_COINS_TIMEOUT,
        )
        .await?;
        coin_states.retain(|state| coin_ids.contains(&state.coin.coin_id()));

        if coin_states.iter().any(|state| state.spent_height.is_some()) {
            let p2_puzzle_hash = self.change_p2_puzzle_hash().await?;
            let change = self.fetch_unspent(peers, p2_puzzle_hash).await?;
            coin_states.extend(
                change
                    .into_iter()
                    .filter(|state| coin_ids.contains(&state.coin.parent_coin_info)),
            );
        }

        let mut tx = self.db.tx().await?;

        for state in coin_states {
            for height in [state.created_height, state.spent_height]
                .into_iter()
                .flatten()
            {
                tx.insert_height(height).await?;
            }

            tx.insert_coin(state).await?;

            if tx.is_custody_p2_puzzle_hash(state.coin.puzzle_hash).await? {
                tx.update_coin(
                    state.coin.coin_id(),
                    Bytes32::default(),
                    state.coin.puzzle_hash,
                )
                .await?;
            }
        }

        tx.commit().await?;

        Ok(())
    }

    async fn fetch_unspent(
        &self,
        peers: &[WalletPeer],
        p2_puzzle_hash: Bytes32,
    ) -> Result<Vec<CoinState>, WalletError> {
        let mut last_error = WalletError::NoPeers;

        for peer in peers {
            match peer
                .fetch_unspent_coins_by_puzzle_hash(p2_puzzle_hash, self.genesis_challenge)
                .await
            {
                Ok((coin_states, _)) => return Ok(coin_states),
                Err(error) => {
                    warn!(
                        "Failed to look up change from peer {}: {error}",
                        peer.socket_addr()
                    );
                    last_error = error;
                }
            }
        }

        Err(last_error)
    }
}
