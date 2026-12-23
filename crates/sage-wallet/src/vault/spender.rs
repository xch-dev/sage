//! Using what a vault has. Each of its coins is spent by a message, and the vault is spent once at
//! the end to send all of them.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    driver::{P2ConditionsOrSingleton, P2Singleton, Vault},
    prelude::*,
};
use sage_database::VaultReservedP2;

use crate::{
    VAULT_MESSAGE_MODE, VaultEverydaySide, VaultMarker, VaultReplacement, VaultSafetyError,
    VaultStatus, WalletError, build_vault, spend_vault_first,
};

/// The vault as it is now, and what it has to approve.
#[derive(Debug)]
pub struct VaultSpender {
    vault: Vault,
    side: VaultEverydaySide,
    keys: Vec<PublicKey>,
    approvals: Vec<(Bytes32, Bytes32)>,
}

impl VaultSpender {
    pub fn new(
        launcher_id: Bytes32,
        status: &VaultStatus,
        keys: &[PublicKey],
    ) -> Result<Self, WalletError> {
        // The vault can still receive, but everything else waits until the recovery is over.
        if status.recovery.is_some() {
            return Err(VaultSafetyError::Recovering.into());
        }

        Self::for_replacement(launcher_id, status, keys)
    }

    /// Like [`Self::new`], but the vault has to end up with other keys, which also stops a recovery.
    pub fn for_replacement(
        launcher_id: Bytes32,
        status: &VaultStatus,
        keys: &[PublicKey],
    ) -> Result<Self, WalletError> {
        let vault = status.vault(launcher_id)?;
        let side = status
            .everyday_side()
            .ok_or(VaultSafetyError::UnknownLayout)?;

        if !side.signers.can_sign_with(keys) {
            return Err(WalletError::ViewOnlyVault);
        }

        Ok(Self {
            vault,
            side,
            keys: keys.to_vec(),
            approvals: Vec::new(),
        })
    }

    /// The puzzle and solution of a coin at one of the vault's addresses, which outputs exactly
    /// these conditions once the vault approves it.
    pub fn spend_coin(
        &mut self,
        ctx: &mut SpendContext,
        coin_id: Bytes32,
        nonce: u32,
        conditions: Conditions,
    ) -> Result<Spend, WalletError> {
        let delegated = ctx.delegated_spend(conditions)?;

        self.approvals
            .push((coin_id, ctx.tree_hash(delegated.puzzle).into()));

        Ok(
            P2Singleton::new(self.vault.info.launcher_id, nonce as usize).spend(
                ctx,
                self.vault.info.custody_hash.into(),
                self.vault.coin.amount,
                delegated,
            )?,
        )
    }

    /// Like [`Self::spend_coin`], but for a coin that the vault has reserved for an offer.
    pub fn spend_reserved_coin(
        &mut self,
        ctx: &mut SpendContext,
        coin_id: Bytes32,
        reserved: VaultReservedP2,
        conditions: Conditions,
    ) -> Result<Spend, WalletError> {
        let delegated = ctx.delegated_spend(conditions)?;

        self.approvals
            .push((coin_id, ctx.tree_hash(delegated.puzzle).into()));

        Ok(P2ConditionsOrSingleton::new(
            self.vault.info.launcher_id,
            reserved.nonce as usize,
            reserved.fixed_conditions_hash,
        )
        .p2_singleton_spend(
            ctx,
            self.vault.info.custody_hash.into(),
            self.vault.coin.amount,
            delegated,
        )?)
    }

    /// Spends the vault to approve everything that needs it, unless nothing does.
    ///
    /// Nodes can't move the vault's spend to a newer coin if it leaves any markers itself, so that's
    /// only for when none of the coins that it approves can.
    pub fn finish(
        self,
        ctx: &mut SpendContext,
        expires_at: Option<u64>,
        markers: &[VaultMarker],
    ) -> Result<(), WalletError> {
        if self.approvals.is_empty() {
            return Ok(());
        }

        let mut conditions = Conditions::new().create_coin(
            self.vault.info.custody_hash.into(),
            self.vault.coin.amount,
            Memos::None,
        );

        if !markers.is_empty() {
            conditions = conditions.assert_my_coin_id(self.vault.coin.coin_id());
        }

        for marker in markers {
            conditions = conditions.with(marker.create_coin(ctx)?);
        }

        self.spend_vault(ctx, conditions, expires_at)
    }

    /// Approves everything as well, but turns the vault into something else. The new keys spend it
    /// for the first time in the same transaction.
    pub fn finish_replacing(
        self,
        ctx: &mut SpendContext,
        replacement: VaultReplacement<'_>,
    ) -> Result<(), WalletError> {
        let VaultReplacement {
            target,
            keys,
            markers,
            expires_at,
        } = replacement;

        let built = build_vault(ctx, target)?;
        let conditions = Conditions::new()
            .create_coin(
                built.hashes.inner_puzzle_hash.into(),
                self.vault.coin.amount,
                Memos::Some(built.memos),
            )
            .assert_my_coin_id(self.vault.coin.coin_id());

        let vault = self.vault;
        self.spend_vault(ctx, conditions, Some(expires_at))?;
        let child = vault.child(built.hashes.inner_puzzle_hash, vault.coin.amount);
        spend_vault_first(ctx, &child, target, keys, markers, Some(expires_at))
    }

    fn spend_vault(
        self,
        ctx: &mut SpendContext,
        mut conditions: Conditions,
        expires_at: Option<u64>,
    ) -> Result<(), WalletError> {
        for (coin_id, message) in self.approvals {
            conditions = conditions.send_message(
                VAULT_MESSAGE_MODE,
                message.to_vec().into(),
                vec![ctx.alloc(&coin_id)?],
            );
        }

        if let Some(expires_at) = expires_at {
            conditions = conditions.assert_before_seconds_absolute(expires_at);
        }

        let delegated = ctx.delegated_spend(conditions)?;
        let spend = self.side.spend(ctx, delegated, &self.keys)?;
        self.vault.spend(ctx, &spend)?;

        Ok(())
    }
}
