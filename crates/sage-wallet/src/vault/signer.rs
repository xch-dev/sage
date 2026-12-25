//! Signing for a vault, once a transaction has been checked.

use std::future::{Future, ready};

use chia_wallet_sdk::{chia::bls::sign, prelude::*};

use crate::{CheckedVaultSpends, VaultSafetyError, WalletError};

/// A signature by one of a vault's keys. It takes one for every request to spend the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialVaultSignature {
    pub public_key: PublicKey,
    pub signature: Signature,
}

/// Something that has keys of a vault.
pub trait VaultSigner {
    /// Signs whatever it has the keys for. The hash is of the transaction that was confirmed, which
    /// has to be the one that's signed.
    fn sign(
        &self,
        spends: &CheckedVaultSpends,
        confirmed_hash: Bytes32,
    ) -> impl Future<Output = Result<Vec<PartialVaultSignature>, WalletError>> + Send;
}

/// Signs with BLS keys that are on this device.
#[derive(Debug, Clone)]
pub struct KeychainVaultSigner {
    keys: Vec<SecretKey>,
}

impl KeychainVaultSigner {
    pub fn new(keys: Vec<SecretKey>) -> Self {
        Self { keys }
    }

    fn sign_now(
        &self,
        spends: &CheckedVaultSpends,
        confirmed_hash: Bytes32,
    ) -> Result<Vec<PartialVaultSignature>, WalletError> {
        if spends.hash() != confirmed_hash {
            return Err(VaultSafetyError::NotConfirmed.into());
        }

        let mut signatures = Vec::new();

        for request in spends.requests() {
            if let Some(key) = self
                .keys
                .iter()
                .find(|key| key.public_key() == request.public_key)
            {
                signatures.push(PartialVaultSignature {
                    public_key: request.public_key,
                    signature: sign(key, &request.message),
                });
            }
        }

        Ok(signatures)
    }
}

impl VaultSigner for KeychainVaultSigner {
    fn sign(
        &self,
        spends: &CheckedVaultSpends,
        confirmed_hash: Bytes32,
    ) -> impl Future<Output = Result<Vec<PartialVaultSignature>, WalletError>> + Send {
        ready(self.sign_now(spends, confirmed_hash))
    }
}

/// Signs a checked transaction. Unless it's meant to be partial, every signature that it needs has
/// to come from the signer.
pub async fn sign_vault_spends(
    signer: &impl VaultSigner,
    spends: CheckedVaultSpends,
    confirmed_hash: Bytes32,
    partial: bool,
) -> Result<SpendBundle, WalletError> {
    let signatures = signer.sign(&spends, confirmed_hash).await?;

    if signatures.len() < spends.requests().len() {
        return Err(WalletError::ViewOnlyVault);
    }

    if spends.needs_other_signatures() && !partial {
        return Err(WalletError::UnknownPublicKey);
    }

    let mut aggregated = Signature::default();

    for partial in &signatures {
        aggregated += &partial.signature;
    }

    Ok(SpendBundle::new(spends.into_coin_spends(), aggregated))
}
