//! What a synced vault is doing.

use chia_wallet_sdk::{
    driver::{Vault, VaultInfo},
    prelude::*,
};
use sage_database::{DatabaseTx, VaultConfig, VaultHistory, VaultLayout, VaultRecoveryRow};

use crate::{VaultEverydaySide, VaultHashes, VaultSafetyError, WalletError, vault_hashes};

/// A vault as it was when it was last synced.
#[derive(Debug, Clone)]
pub struct VaultStatus {
    pub history: VaultHistory,
    /// How the vault is set up now, if it's known.
    pub layout: Option<VaultLayout>,
    /// The recovery that the vault is in, even if what it leads to isn't known.
    pub recovery: Option<VaultRecoveryRow>,
    /// The layout that the vault has, or had right before a running recovery. Stopping the recovery
    /// can only go back to that if it's known.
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
        self.everyday_side()
            .is_some_and(|side| side.signers.can_sign_with(keys))
    }

    /// What it takes to spend the vault now. A recovery leaves that as it was before, so it doesn't
    /// matter whether it's known what the recovery leads to.
    pub fn everyday_side(&self) -> Option<VaultEverydaySide> {
        if let Some(layout) = &self.layout {
            return VaultEverydaySide::new(layout).ok();
        }

        let recovery = self.recovery?;
        let hashes = VaultHashes::new(recovery.everyday_hash.into(), recovery.finish_hash.into());

        (hashes.inner_puzzle_hash == recovery.inner_puzzle_hash.into()).then_some(())?;

        Some(VaultEverydaySide {
            hashes,
            signers: self.config.as_ref()?.everyday.clone(),
        })
    }

    /// What the vault was right before the running recovery.
    pub fn hash_before_recovery(&self) -> Option<Bytes32> {
        self.recovery?;
        hash_before_current(self.history.coins.iter().map(|coin| coin.inner_puzzle_hash))
    }

    /// The vault's current coin, ready to be spent.
    pub fn vault(&self, launcher_id: Bytes32) -> Result<Vault, VaultSafetyError> {
        if self.history.is_melted() {
            return Err(VaultSafetyError::Closed);
        }

        let (Some(current), Some(proof)) = (self.history.current(), self.history.current_proof())
        else {
            return Err(VaultSafetyError::NotSynced);
        };
        let custody_hash = current
            .inner_puzzle_hash
            .ok_or(VaultSafetyError::UnknownLayout)?;

        Ok(Vault::new(
            current.coin,
            proof,
            VaultInfo::new(launcher_id, custody_hash.into()),
        ))
    }

    /// When the running recovery can be finished, going by the time on chain.
    pub fn recovery_finishes_at(&self) -> Option<u64> {
        self.recovery?;

        let wait = match (&self.layout, &self.config) {
            (Some(VaultLayout::Recovering(recovery)), _) => recovery.wait,
            (_, Some(config)) => config.wait,
            _ => return None,
        };

        self.history.current()?.created_timestamp?.checked_add(wait)
    }

    /// Whether the running recovery can be finished, or `None` if that can't be told yet.
    pub fn is_wait_over(&self, chain_timestamp: Option<u64>) -> Option<bool> {
        Some(chain_timestamp? >= self.recovery_finishes_at()?)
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

        // Only a recovery needs anything older.
        let before = match recovery {
            Some(_) => hash_before_current(history.coins.iter().map(|coin| coin.inner_puzzle_hash)),
            None => None,
        };
        let earlier = match before {
            Some(hash) => tx.vault_layout(hash).await?,
            None => None,
        };
        let config = vault_config(layout.as_ref(), recovery.as_ref(), earlier.as_ref()).cloned();

        Ok(Self {
            history,
            layout,
            recovery,
            config,
        })
    }
}

/// What the vault was before its newest inner puzzle, which is `None` if that isn't known. The coins
/// are in the order that they were created in.
pub(super) fn hash_before_current(
    hashes: impl DoubleEndedIterator<Item = Option<Bytes32>>,
) -> Option<Bytes32> {
    let mut hashes = hashes.rev();
    let current = hashes.next()??;
    hashes.find(|&hash| hash != Some(current)).flatten()
}

/// The layout that a vault has, or had right before a running recovery, which is `earlier`. Anything
/// older than that must not be used instead, since its recovery key could have been replaced.
pub(super) fn vault_config<'a>(
    layout: Option<&'a VaultLayout>,
    recovery: Option<&VaultRecoveryRow>,
    earlier: Option<&'a VaultLayout>,
) -> Option<&'a VaultConfig> {
    if let Some(VaultLayout::Active(config)) = layout {
        return Some(config);
    }

    // If there's no recovery, the vault has been changed to something that isn't known.
    let recovery = recovery?;

    match earlier? {
        VaultLayout::Active(config) => Some(config),
        VaultLayout::Recovering(_) => None,
    }
    .filter(|config| {
        vault_hashes(config)
            .is_ok_and(|hashes| hashes.everyday_hash == recovery.everyday_hash.into())
    })
}
