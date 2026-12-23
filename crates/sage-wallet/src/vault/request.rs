//! Transactions that somebody else made, such as a connected app.

use chia_wallet_sdk::{
    clvm_traits::FromClvm,
    clvmr::NodePtr,
    driver::{Layer, Puzzle, Reveals, SingletonLayer, VaultTransaction, parse_vault_transaction},
    prelude::*,
    types::puzzles::DelegatedPuzzleFeederSolution,
};

use crate::{CheckedVaultSpends, VaultCheck, VaultSafetyError, WalletError};

impl VaultCheck<'_> {
    /// Checks a transaction that Sage didn't make. On top of the usual rules, the SDK's parser has
    /// to account for everything that it does. The nonces are those of the vault's addresses.
    pub fn check_request(
        &self,
        coin_spends: Vec<CoinSpend>,
        nonces: impl IntoIterator<Item = u32>,
    ) -> Result<(CheckedVaultSpends, VaultTransaction), WalletError> {
        let checked = self.check(coin_spends)?;

        let transaction = self
            .parse_request(checked.coin_spends(), nonces)
            .map_err(|error| VaultSafetyError::Unverifiable(error.to_string()))?;

        Ok((checked, transaction))
    }

    fn parse_request(
        &self,
        coin_spends: &[CoinSpend],
        nonces: impl IntoIterator<Item = u32>,
    ) -> Result<VaultTransaction, WalletError> {
        let current = self
            .status
            .history
            .current()
            .ok_or(VaultSafetyError::NotSynced)?;
        let inner_puzzle_hash = current
            .inner_puzzle_hash
            .ok_or(VaultSafetyError::UnknownLayout)?;

        let mut ctx = SpendContext::new();

        let vault_spend = coin_spends
            .iter()
            .find(|spend| spend.coin == current.coin)
            .ok_or(VaultSafetyError::NoVaultSpend)?;
        let solution = ctx.alloc(&vault_spend.solution)?;
        let inner_solution =
            SingletonLayer::<Puzzle>::parse_solution(&ctx, solution)?.inner_solution;
        let feeder = DelegatedPuzzleFeederSolution::<NodePtr, NodePtr, NodePtr>::from_clvm(
            &ctx,
            inner_solution,
        )?;

        let mut reveals = Reveals::from_coin_spends(&mut ctx, coin_spends)?;
        reveals.reveal_signing_vault(inner_puzzle_hash, Some(current.coin));

        for nonce in nonces {
            reveals.reveal_vault_nonce(nonce as usize);
        }

        Ok(parse_vault_transaction(
            reveals,
            &mut ctx,
            self.launcher_id,
            Spend::new(feeder.delegated_puzzle, feeder.delegated_solution),
        )?)
    }
}
