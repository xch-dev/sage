use std::ops::Range;

use chia_wallet_sdk::{
    chia::{
        bls::DerivableKey,
        puzzle_types::{DeriveSynthetic, standard::StandardArgs},
    },
    prelude::*,
};
use sage_database::{DatabaseTx, Derivation, VaultAddressRow};

use crate::{WalletError, WalletKind, vault_p2_puzzle_hash};

use super::Wallet;

/// An unused address can come before a used one, so this many are synced from the start.
pub const INITIAL_VAULT_ADDRESSES: u32 = 101;

/// How many of the vault's addresses are watched past the highest one that's been used or shown.
pub const VAULT_ADDRESS_GAP: u32 = 10;

impl Wallet {
    /// Inserts a range of unhardened derivations to the database.
    pub async fn insert_unhardened_derivations(
        &self,
        tx: &mut DatabaseTx<'_>,
        range: Range<u32>,
    ) -> Result<Vec<Bytes32>, WalletError> {
        let WalletKind::Bls { intermediate_pk } = &self.kind else {
            return Err(WalletError::DerivationsNotSupported);
        };

        let mut puzzle_hashes = Vec::new();

        for index in range {
            let synthetic_key = intermediate_pk.derive_unhardened(index).derive_synthetic();

            let p2_puzzle_hash = StandardArgs::curry_tree_hash(synthetic_key).into();

            tx.insert_custody_p2_puzzle(
                p2_puzzle_hash,
                synthetic_key,
                Derivation {
                    derivation_index: index,
                    is_hardened: false,
                },
            )
            .await?;

            puzzle_hashes.push(p2_puzzle_hash);
        }

        Ok(puzzle_hashes)
    }

    /// Inserts the vault's addresses up to this many, and returns the new ones.
    pub async fn insert_vault_addresses(
        &self,
        tx: &mut DatabaseTx<'_>,
        count: u32,
    ) -> Result<Vec<Bytes32>, WalletError> {
        let launcher_id = self.launcher_id()?;

        let mut puzzle_hashes = Vec::new();

        for nonce in tx.vault_address_count().await?..count {
            let p2_puzzle_hash = vault_p2_puzzle_hash(launcher_id, nonce);

            tx.insert_vault_address(VaultAddressRow {
                p2_puzzle_hash,
                launcher_id,
                nonce,
            })
            .await?;

            puzzle_hashes.push(p2_puzzle_hash);
        }

        Ok(puzzle_hashes)
    }

    /// Inserts enough addresses for the wallet to notice when the ones after its last used address
    /// are, and returns the new ones. Watch wallets only have the addresses they were given.
    pub async fn insert_next_addresses(
        &self,
        tx: &mut DatabaseTx<'_>,
    ) -> Result<Vec<Bytes32>, WalletError> {
        match self.kind {
            WalletKind::Bls { .. } => {
                let mut puzzle_hashes = Vec::new();
                let mut next_index = tx.derivation_index(false).await?;
                let max_index = tx.unused_derivation_index(false).await?;

                while max_index + 500 >= next_index {
                    puzzle_hashes.extend(
                        self.insert_unhardened_derivations(tx, next_index..next_index + 500)
                            .await?,
                    );

                    next_index += 500;
                }

                Ok(puzzle_hashes)
            }
            WalletKind::Vault { .. } => {
                let count = tx.max_used_vault_nonce().await?.map_or(0, |nonce| {
                    nonce.saturating_add(1).saturating_add(VAULT_ADDRESS_GAP)
                });

                self.insert_vault_addresses(tx, count.max(INITIAL_VAULT_ADDRESSES))
                    .await
            }
            WalletKind::Watch => Ok(Vec::new()),
        }
    }

    /// How many addresses that were derived without a secret key the wallet watches.
    pub async fn next_address_index(&self, tx: &mut DatabaseTx<'_>) -> Result<u32, WalletError> {
        Ok(match self.kind {
            WalletKind::Vault { .. } => tx.vault_address_count().await?,
            WalletKind::Bls { .. } | WalletKind::Watch => tx.derivation_index(false).await?,
        })
    }

    pub async fn p2_puzzle_hashes(
        &self,
        count: u32,
        hardened: bool,
        reuse: bool,
    ) -> Result<Vec<Bytes32>, WalletError> {
        match self.kind {
            WalletKind::Bls { .. } => {}
            // Every address of a vault is the same to it, so there's no reason to use another one.
            WalletKind::Vault { launcher_id, .. } if !hardened => {
                return Ok(vec![vault_p2_puzzle_hash(launcher_id, 0); count as usize]);
            }
            WalletKind::Vault { .. } | WalletKind::Watch => {
                return Err(WalletError::DerivationsNotSupported);
            }
        }

        let mut tx = self.db.read_tx().await?;

        let unused_index = tx.unused_derivation_index(hardened).await?;
        let next_index = tx.derivation_index(hardened).await?;

        let range = if reuse {
            let start = unused_index.saturating_sub(count);
            let end = next_index.min(start + count);
            start..end
        } else {
            unused_index..(unused_index + count)
        };

        if range.len() < count as usize {
            return Err(WalletError::InsufficientDerivations);
        }

        let mut p2_puzzle_hashes = Vec::new();

        for index in range {
            let p2_puzzle_hash = tx.custody_p2_puzzle_hash(index, hardened).await?;
            p2_puzzle_hashes.push(p2_puzzle_hash);
        }

        tx.commit().await?;

        Ok(p2_puzzle_hashes)
    }

    pub async fn change_p2_puzzle_hash(&self) -> Result<Bytes32, WalletError> {
        // A vault's change always returns to the vault, whatever the config says.
        if let Some(change_p2_puzzle_hash) = self.change_p2_puzzle_hash
            && !matches!(self.kind, WalletKind::Vault { .. })
        {
            return Ok(change_p2_puzzle_hash);
        }

        // Change only comes from spends, which watch wallets can't make.
        if matches!(self.kind, WalletKind::Watch) {
            return Err(WalletError::WatchOnly);
        }

        Ok(self.p2_puzzle_hashes(1, false, true).await?[0])
    }
}
