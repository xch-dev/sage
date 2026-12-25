//! What a synced vault is doing.

use chia_wallet_sdk::{
    driver::{Vault, VaultInfo},
    prelude::*,
};
use sage_database::{
    DatabaseTx, ExpectedVaultRecovery, SignedVaultStop, VaultConfig, VaultHistory, VaultLayout,
    VaultRecoveryRow,
};

use crate::{VaultCustodySide, VaultHashes, VaultSafetyError, WalletError, vault_hashes};

/// Blocks can be a bit later than the time that a transaction in them is compared with, in seconds.
const MAX_BLOCK_DELAY: u64 = 10 * 60;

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
        self.custody_side()
            .is_some_and(|side| side.signers.can_sign_with(keys))
    }

    /// What it takes to spend the vault now. A recovery leaves that as it was before, so it doesn't
    /// matter whether it's known what the recovery leads to.
    pub fn custody_side(&self) -> Option<VaultCustodySide> {
        if let Some(layout) = &self.layout {
            return VaultCustodySide::new(layout).ok();
        }

        let recovery = self.recovery?;
        let hashes = VaultHashes::new(
            recovery.custody_side_hash.into(),
            recovery.finish_hash.into(),
        );

        (hashes.inner_puzzle_hash == recovery.inner_puzzle_hash.into()).then_some(())?;

        Some(VaultCustodySide {
            hashes,
            signers: self.config.as_ref()?.custody.clone(),
        })
    }

    /// What the vault was right before the running recovery.
    pub fn hash_before_recovery(&self) -> Option<Bytes32> {
        self.recovery?;
        hash_before_current(self.history.coins.iter().map(|coin| coin.inner_puzzle_hash))
    }

    /// The coin of the last recovery that the user started, if it was stopped from somewhere else.
    /// The stops are the ones that this wallet has signed.
    pub fn stopped_recovery(
        &self,
        expected: &[ExpectedVaultRecovery],
        stops: &[SignedVaultStop],
    ) -> Option<Bytes32> {
        let (index, recovery) =
            self.history
                .coins
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, coin)| {
                    let recovery = expected.iter().find(|recovery| {
                        coin.inner_puzzle_hash == Some(recovery.inner_puzzle_hash)
                    })?;
                    Some((index, recovery))
                })?;
        let coin_id = self.history.coins[index].coin.coin_id();
        let next = self.history.coins.get(index + 1)?;
        let inner_puzzle_hash = next.inner_puzzle_hash?;

        let is_own = stops.iter().any(|stop| {
            stop.coin_id == coin_id
                && stop.inner_puzzle_hash == inner_puzzle_hash
                && next.created_timestamp.is_none_or(|timestamp| {
                    timestamp <= stop.expiration_timestamp.saturating_add(MAX_BLOCK_DELAY)
                })
        });

        (inner_puzzle_hash != recovery.target_inner_puzzle_hash? && !is_own).then_some(coin_id)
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
            .is_ok_and(|hashes| hashes.custody_side_hash == recovery.custody_side_hash.into())
    })
}

#[cfg(test)]
mod tests {
    use sage_database::{VaultCoin, VaultRecoveryOrigin};

    use crate::config;

    use super::*;

    const BEFORE: Bytes32 = Bytes32::new([1; 32]);
    const RECOVERY: Bytes32 = Bytes32::new([2; 32]);
    const TARGET: Bytes32 = Bytes32::new([3; 32]);

    /// A vault that has had these inner puzzles.
    fn status(hashes: &[Option<Bytes32>]) -> VaultStatus {
        let mut parent = Bytes32::default();
        let mut coins = Vec::new();

        for &inner_puzzle_hash in [None].iter().chain(hashes) {
            let coin = Coin::new(parent, Bytes32::default(), 1);
            parent = coin.coin_id();
            coins.push(VaultCoin {
                coin,
                inner_puzzle_hash,
                created_height: Some(1),
                spent_height: None,
                is_melted: false,
                is_settled: false,
                created_timestamp: None,
            });
        }

        VaultStatus {
            history: VaultHistory { coins },
            ..VaultStatus::missing()
        }
    }

    #[test]
    fn test_stopped_recovery() {
        let expected = ExpectedVaultRecovery {
            inner_puzzle_hash: RECOVERY,
            target_inner_puzzle_hash: Some(TARGET),
        };
        let find = |hashes: &[Bytes32]| {
            let status = status(&hashes.iter().copied().map(Some).collect::<Vec<_>>());
            let coin_id = status.stopped_recovery(&[expected], &[])?;
            status
                .history
                .coins
                .iter()
                .position(|coin| coin.coin.coin_id() == coin_id)
        };

        assert_eq!(find(&[BEFORE]), None);
        assert_eq!(find(&[BEFORE, RECOVERY]), None);
        assert_eq!(find(&[BEFORE, RECOVERY, BEFORE]), Some(2));
        assert_eq!(find(&[BEFORE, RECOVERY, BEFORE, BEFORE]), Some(2));
        assert_eq!(find(&[BEFORE, RECOVERY, TARGET]), None);
        assert_eq!(find(&[BEFORE, RECOVERY, TARGET, BEFORE]), None);

        // Only the last one matters.
        assert_eq!(find(&[BEFORE, RECOVERY, BEFORE, RECOVERY]), None);
        assert_eq!(find(&[BEFORE, RECOVERY, BEFORE, RECOVERY, TARGET]), None);
        assert_eq!(find(&[BEFORE, RECOVERY, BEFORE, RECOVERY, BEFORE]), Some(4));

        let stopped = status(&[Some(BEFORE), Some(RECOVERY), Some(BEFORE)]);
        let coin_id = stopped
            .stopped_recovery(&[expected], &[])
            .expect("stopped elsewhere");

        // This wallet stopped it, or the one before, or somebody else was faster and changed it to
        // something else. Once what was signed has expired, it was somebody else as well.
        let mut late = stopped.clone();
        late.history.coins[3].created_timestamp = Some(1000 + MAX_BLOCK_DELAY);
        let mut later = stopped.clone();
        later.history.coins[3].created_timestamp = Some(1001 + MAX_BLOCK_DELAY);

        for (status, coin_id, inner_puzzle_hash, is_reported) in [
            (&stopped, coin_id, BEFORE, false),
            (&stopped, BEFORE, BEFORE, true),
            (&stopped, coin_id, TARGET, true),
            (&late, coin_id, BEFORE, false),
            (&later, coin_id, BEFORE, true),
        ] {
            let stops = [TARGET, inner_puzzle_hash].map(|inner_puzzle_hash| SignedVaultStop {
                coin_id,
                inner_puzzle_hash,
                expiration_timestamp: 1000,
            });
            let found = status.stopped_recovery(&[expected], &stops);
            assert_eq!(found.is_some(), is_reported);
        }

        // It could have been finished.
        let unknown = status(&[Some(BEFORE), Some(RECOVERY), None]);
        assert_eq!(unknown.stopped_recovery(&[expected], &[]), None);
        let unknown_target = ExpectedVaultRecovery {
            target_inner_puzzle_hash: None,
            ..expected
        };
        assert_eq!(stopped.stopped_recovery(&[unknown_target], &[]), None);

        assert_eq!(stopped.stopped_recovery(&[], &[]), None);
    }

    /// The recovery key could have been replaced since an older layout, so it isn't used for a
    /// recovery that it doesn't fit.
    #[test]
    fn test_config_before_a_recovery() -> anyhow::Result<()> {
        let [config, other] = [config(1, 2), config(3, 2)];
        let recovery = VaultRecoveryRow {
            inner_puzzle_hash: RECOVERY,
            custody_side_hash: vault_hashes(&config)?.custody_side_hash.into(),
            finish_hash: Bytes32::default(),
            origin: VaultRecoveryOrigin::Unknown,
        };
        let [layout, other_layout] =
            [&config, &other].map(|config| VaultLayout::Active(config.clone()));

        let find = |layout, recovery, earlier| vault_config(layout, recovery, earlier).cloned();
        assert_eq!(
            find(None, Some(&recovery), Some(&layout)),
            Some(config.clone())
        );
        assert_eq!(find(None, Some(&recovery), Some(&other_layout)), None);
        assert_eq!(find(None, Some(&recovery), None), None);
        assert_eq!(find(None, None, Some(&layout)), None);
        assert_eq!(find(Some(&layout), None, None), Some(config));
        Ok(())
    }
}
