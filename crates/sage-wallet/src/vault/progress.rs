//! How far something that Sage does to a vault has come, other than creating it.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::prelude::*;
use sage_database::{Database, VaultCoin, VaultHistory, VaultOperationKind, VaultOperationRow};

use crate::{PendingVaultSpend, VaultStatus, WalletError, is_final};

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
    /// It isn't signed again, so it's over once this coin was spent for something else, which seems to
    /// be final.
    Replaced { coin_id: Bytes32 },
    /// It isn't signed again, so it's over once every attempt has expired. The coin that the last one
    /// spends could still be on chain.
    Expiring { coin_id: Bytes32 },
}

/// Whether an operation has to wait before it's worth signing or submitting.
pub async fn is_vault_operation_waiting(
    db: &Database,
    status: &VaultStatus,
    kind: VaultOperationKind,
) -> Result<bool, WalletError> {
    Ok(match kind {
        // It's only valid for one coin of the vault, which the vault's other transactions spend as
        // well. Unlike this one, they can't be signed again.
        VaultOperationKind::ChangeKeys => db.is_vault_transaction_pending().await?,
        // Nodes don't keep anything that can't be confirmed yet.
        VaultOperationKind::FinishRecovery => {
            status.is_wait_over(db.chain_timestamp().await?) == Some(false)
        }
        // Somebody else could be using the vault right now, so these can't wait.
        VaultOperationKind::Create
        | VaultOperationKind::StartRecovery
        | VaultOperationKind::StopRecovery => false,
    })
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
    let coin_id = attempt.coin.coin_id();
    let source = Some(attempt.inner_puzzle_hash);
    let target = Some(row.operation.inner_puzzle_hash);

    // If it did what it was for, it's done, even if the vault went back to what it was before. That
    // happens if somebody else stops a recovery, which must not be started again because of it.
    let index = history
        .coins
        .iter()
        .position(|coin| coin.coin == attempt.coin);

    if let Some(next) = index.and_then(|index| history.coins.get(index + 1))
        && next.inner_puzzle_hash == target
        && let Some(height) = next.created_height
    {
        return VaultOperationStep::Confirmed {
            coin_id: next.coin.coin_id(),
            height,
        };
    }

    let is_gone = |coin: &VaultCoin| {
        coin.spent_height
            .is_some_and(|height| is_final(height, peak_height))
    };
    let is_replaced = index.is_some_and(|index| is_gone(&history.coins[index]));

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
                (true, _) if is_replaced => VaultOperationStep::Replaced { coin_id },
                (true, _) => VaultOperationStep::Expiring { coin_id },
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
        // A reorg took away what the vault was when this was signed.
        return VaultOperationStep::Expiring { coin_id };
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

    let last = &history.coins[index];

    if is_gone(last) {
        VaultOperationStep::Replaced {
            coin_id: last.coin.coin_id(),
        }
    } else {
        VaultOperationStep::Wait
    }
}
