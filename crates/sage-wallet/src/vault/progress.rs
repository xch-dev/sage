//! How far something that Sage does to a vault has come, other than creating it.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::prelude::*;
use sage_database::{VaultHistory, VaultOperationRow};

use crate::{PendingVaultSpend, VAULT_FINAL_BLOCKS};

/// What's next for an operation, going by the vault's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultOperationStep {
    /// What was signed last can be confirmed, so it has to be submitted.
    Submit,
    /// What was signed last can't be confirmed anymore, since the vault was used for something else
    /// or it expired. So it has to be signed again.
    Sign,
    /// It's out of this wallet's hands for now.
    Wait,
    /// It's in a block, which created this vault coin.
    Confirmed { coin_id: Bytes32, height: u32 },
    /// The vault was turned into something else, and that's final.
    Failed,
    /// It was cancelled, and can't be confirmed anymore.
    Cancelled,
}

/// Finds out what's next for an operation, which turns the vault from what the signed transaction
/// spends into what the operation is meant to lead to.
pub fn vault_operation_step(
    launcher_id: Bytes32,
    row: &VaultOperationRow,
    history: &VaultHistory,
    peak_height: u32,
    now: u64,
) -> VaultOperationStep {
    let Some(attempt) =
        PendingVaultSpend::find(launcher_id, &row.operation.spend_bundle.coin_spends)
    else {
        return VaultOperationStep::Wait;
    };
    let source = Some(attempt.inner_puzzle_hash);
    let target = Some(row.operation.inner_puzzle_hash);

    // If it did what it was for, it's done, even if the vault went back to what it was before. That
    // happens if somebody else stops a recovery, which must not be started again because of it.
    let spent = history
        .coins
        .iter()
        .position(|coin| coin.coin == attempt.coin)
        .and_then(|index| history.coins.get(index + 1));

    if let Some(next) = spent
        && next.inner_puzzle_hash == target
        && let Some(height) = next.created_height
    {
        return VaultOperationStep::Confirmed {
            coin_id: next.coin.coin_id(),
            height,
        };
    }

    if let Some(current) = history.current() {
        if current.inner_puzzle_hash == source {
            // Finishing a recovery doesn't expire, but what pays for it does.
            let is_usable = current.coin == attempt.coin
                && attempt
                    .expires_at
                    .into_iter()
                    .chain(row.operation.expiration_timestamp)
                    .all(|expires_at| expires_at > now);

            return match (row.is_cancelled, is_usable) {
                (false, true) => VaultOperationStep::Submit,
                (false, false) => VaultOperationStep::Sign,
                (true, true) => VaultOperationStep::Wait,
                (true, false) => VaultOperationStep::Cancelled,
            };
        }
    } else if !history.is_melted() {
        // The newest coin isn't known, and it could still be what the operation is for.
        return VaultOperationStep::Wait;
    }

    // The vault may have been what the operation is for more than once, so only the last time
    // counts.
    let Some(index) = history
        .coins
        .iter()
        .rposition(|coin| coin.inner_puzzle_hash == source)
    else {
        return VaultOperationStep::Wait;
    };

    if let Some(next) = history.coins.get(index + 1)
        && next.inner_puzzle_hash == target
        && let Some(height) = next.created_height
    {
        return VaultOperationStep::Confirmed {
            coin_id: next.coin.coin_id(),
            height,
        };
    }

    let is_final = history.coins[index]
        .spent_height
        .is_some_and(|height| peak_height >= height.saturating_add(VAULT_FINAL_BLOCKS));

    match (is_final, row.is_cancelled) {
        (false, _) => VaultOperationStep::Wait,
        (true, false) => VaultOperationStep::Failed,
        (true, true) => VaultOperationStep::Cancelled,
    }
}
