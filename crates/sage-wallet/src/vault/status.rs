//! What a synced vault is doing.

use chia_wallet_sdk::prelude::*;
use sage_database::{DatabaseTx, VaultConfig, VaultHistory, VaultLayout, VaultRecoveryRow};

use crate::{WalletError, vault_hashes};

/// A vault as it was when it was last synced.
#[derive(Debug, Clone)]
pub struct VaultStatus {
    pub history: VaultHistory,
    /// How the vault is set up now, if it's known.
    pub layout: Option<VaultLayout>,
    /// The recovery that the vault is in, even if what it leads to isn't known.
    pub recovery: Option<VaultRecoveryRow>,
    /// The layout that the vault has, or that it goes back to if a running recovery is stopped.
    pub config: Option<VaultConfig>,
}

impl VaultStatus {
    /// A vault that isn't on chain, such as one that's about to be created.
    pub fn missing() -> Self {
        Self {
            history: VaultHistory::default(),
            layout: None,
            recovery: None,
            config: None,
        }
    }

    /// Whether the keys are enough to spend the vault as it is now.
    pub fn can_sign_with(&self, keys: &[PublicKey]) -> bool {
        match (&self.layout, &self.config) {
            (Some(layout), _) => layout.everyday().can_sign_with(keys),
            // A recovery that it's in leaves the everyday side as it was.
            (None, Some(config)) => config.everyday.can_sign_with(keys),
            (None, None) => false,
        }
    }

    /// Whether the vault has this inner puzzle now, or would again if a running recovery is stopped.
    /// While its newest coin isn't known, that's what it had before.
    pub fn can_have(&self, inner_puzzle_hash: Bytes32) -> bool {
        let newest = self
            .history
            .coins
            .iter()
            .rev()
            .find_map(|coin| coin.inner_puzzle_hash);

        newest == Some(inner_puzzle_hash)
            || self.config.as_ref().is_some_and(|config| {
                vault_hashes(config)
                    .is_ok_and(|hashes| hashes.inner_puzzle_hash == inner_puzzle_hash.into())
            })
    }

    pub async fn load(tx: &mut DatabaseTx<'_>, launcher_id: Bytes32) -> Result<Self, WalletError> {
        let history = tx.vault_history(launcher_id).await?;
        let current = history
            .current()
            .and_then(|current| current.inner_puzzle_hash);

        let (layout, recovery) = match current {
            Some(hash) => (tx.vault_layout(hash).await?, tx.vault_recovery(hash).await?),
            None => (None, None),
        };

        let mut earlier = Vec::new();

        // Only a recovery needs anything older.
        if recovery.is_some() {
            for coin in history.coins.iter().rev() {
                if let Some(hash) = coin.inner_puzzle_hash
                    && let Some(layout) = tx.vault_layout(hash).await?
                {
                    let is_config = matches!(layout, VaultLayout::Active(_));
                    earlier.push(layout);

                    if is_config {
                        break;
                    }
                }
            }
        }

        let config = vault_config(layout.as_ref(), recovery.as_ref(), earlier.iter()).cloned();

        Ok(Self {
            history,
            layout,
            recovery,
            config,
        })
    }
}

/// The layout that a vault has, or that it goes back to if a running recovery is stopped. `earlier`
/// is what the vault was like before, newest first.
pub(super) fn vault_config<'a>(
    layout: Option<&'a VaultLayout>,
    recovery: Option<&VaultRecoveryRow>,
    earlier: impl IntoIterator<Item = &'a VaultLayout>,
) -> Option<&'a VaultConfig> {
    if let Some(VaultLayout::Active(config)) = layout {
        return Some(config);
    }

    // If there's no recovery, the vault has been changed to something that isn't known.
    let recovery = recovery?;

    earlier
        .into_iter()
        .find_map(|layout| match layout {
            VaultLayout::Active(config) => Some(config),
            VaultLayout::Recovering(_) => None,
        })
        .filter(|config| {
            vault_hashes(config)
                .is_ok_and(|hashes| hashes.everyday_hash == recovery.everyday_hash.into())
        })
}
