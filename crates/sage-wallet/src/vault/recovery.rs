//! Replacing a vault's everyday keys with nothing but its recovery keys.
//!
//! Starting a recovery fixes what the vault will be. Once the wait is over, anyone can finish it,
//! and nobody can add to that. In between, the everyday keys can still stop it, which is the same as
//! giving the vault other keys.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::prelude::*;
use sage_database::{VaultConfig, VaultLayout, VaultRecoveryConfig};

use crate::{
    VaultMarker, VaultSafetyError, VaultStatus, Wallet, WalletError, spend_finish_side,
    spend_recovery_side, spend_vault_first, vault_hashes,
};

/// What a recovery is started with.
#[derive(Debug, Clone, Copy)]
pub struct VaultRecoveryStart<'a> {
    /// How the vault is set up once the recovery is finished.
    pub target: &'a VaultConfig,
    /// The recovery keys that sign.
    pub keys: &'a [PublicKey],
    pub expires_at: u64,
}

/// The first spend after a recovery is finished, in the same transaction.
#[derive(Debug, Clone, Copy)]
pub struct VaultRecoveryFirstSpend<'a> {
    /// The new everyday keys.
    pub keys: &'a [PublicKey],
    /// The markers that the resulting recovery keys still need.
    pub markers: &'a [VaultMarker],
    pub expires_at: u64,
}

impl Wallet {
    /// Starts a recovery, which can't pay a fee by itself.
    pub fn start_vault_recovery(
        &self,
        ctx: &mut SpendContext,
        status: &VaultStatus,
        start: VaultRecoveryStart<'_>,
    ) -> Result<VaultRecoveryConfig, WalletError> {
        let vault = status.vault(self.launcher_id()?)?;

        let config = match &status.layout {
            Some(VaultLayout::Active(config)) => config,
            _ if status.recovery.is_some() => return Err(VaultSafetyError::Recovering.into()),
            _ => return Err(VaultSafetyError::UnknownLayout.into()),
        };

        // Sage's recovery keys sign for one vault coin anyway, but another app's may not.
        let (spend, recovery) = spend_recovery_side(
            ctx,
            config,
            start.target.clone(),
            vault.coin.amount,
            Conditions::new()
                .assert_my_coin_id(vault.coin.coin_id())
                .assert_before_seconds_absolute(start.expires_at),
            start.keys,
        )?;
        vault.spend(ctx, &spend)?;

        Ok(recovery)
    }

    /// Finishes the running recovery, which needs no signature. If the new everyday keys are there,
    /// they also spend the vault once, which leaves the markers.
    pub fn finish_vault_recovery(
        &self,
        ctx: &mut SpendContext,
        status: &VaultStatus,
        first_spend: Option<VaultRecoveryFirstSpend<'_>>,
    ) -> Result<(), WalletError> {
        let vault = status.vault(self.launcher_id()?)?;

        let recovery = match &status.layout {
            Some(VaultLayout::Recovering(recovery)) => recovery,
            Some(VaultLayout::Active(_)) => return Err(VaultSafetyError::NotRecovering.into()),
            None => return Err(VaultSafetyError::UnknownLayout.into()),
        };

        let spend = spend_finish_side(ctx, recovery)?;
        vault.spend(ctx, &spend)?;

        if let Some(first_spend) = first_spend {
            let hashes = vault_hashes(&recovery.target)?;

            spend_vault_first(
                ctx,
                &vault.child(hashes.inner_puzzle_hash, recovery.amount),
                &recovery.target,
                first_spend.keys,
                first_spend.markers,
                Some(first_spend.expires_at),
            )?;
        }

        Ok(())
    }
}
