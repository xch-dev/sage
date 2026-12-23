//! The spend that comes right after a vault gets new keys, in the same transaction.

use chia_wallet_sdk::{chia::puzzle_types::Memos, driver::Vault, prelude::*};
use sage_database::{VaultConfig, VaultLayout};

use crate::{VaultMarker, WalletError, spend_everyday_side};

/// Spends a vault for the first time with the keys that were just put in charge.
///
/// If they can't sign, the whole transaction is invalid, so a vault never ends up with keys that
/// don't work. It also leaves a marker for each recovery key that needs one. After this, nodes can
/// move the vault's spends to its newest coin, which they don't do for the first one.
///
/// It names its coin, since it would otherwise be possible to repeat it forever.
pub fn spend_vault_first(
    ctx: &mut SpendContext,
    vault: &Vault,
    config: &VaultConfig,
    keys: &[PublicKey],
    markers: &[VaultMarker],
    expires_at: Option<u64>,
) -> Result<(), WalletError> {
    let mut conditions = Conditions::new()
        .create_coin(
            vault.info.custody_hash.into(),
            vault.coin.amount,
            Memos::None,
        )
        .assert_my_coin_id(vault.coin.coin_id());

    for marker in markers {
        conditions = conditions.with(marker.create_coin(ctx)?);
    }

    if let Some(expires_at) = expires_at {
        conditions = conditions.assert_before_seconds_absolute(expires_at);
    }

    let delegated = ctx.delegated_spend(conditions)?;
    let layout = VaultLayout::Active(config.clone());
    let spend = spend_everyday_side(ctx, &layout, delegated, keys)?;
    vault.spend(ctx, &spend)?;

    Ok(())
}
