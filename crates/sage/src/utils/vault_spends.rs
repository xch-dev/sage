use chia_wallet_sdk::prelude::*;
use indexmap::IndexSet;
use itertools::Itertools;
use sage_config::VaultKey;
use sage_database::VaultSigners;
use sage_wallet::{
    CheckedVaultSpends, ChildKind, KeychainVaultSigner, Transaction, VaultAction, VaultCheck,
    Wallet, WalletError, WalletKind, is_fully_signed, sign_vault_spends, vault_transaction_hash,
};

use crate::{Error, Result, Sage, derive_vault_key, find_vault_key, unix_time};

/// How many transactions that were made but not signed yet are remembered.
const MAX_PREPARED_SPENDS: usize = 100;

/// Who made a transaction, which decides how much of it has to be checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpendOrigin {
    Sage,
    /// It's an offer that Sage made, and it was chosen not to expire.
    LastingOffer,
    /// It came in through the API, so it could do anything.
    Request,
}

/// A transaction that the open vault doesn't refuse.
#[derive(Debug, Clone)]
pub(crate) enum VaultTransactionCheck {
    Checked(CheckedVaultSpends),
    /// It doesn't need the vault, and it's complete without any signature.
    NothingToSign(Vec<CoinSpend>),
}

/// The transactions that Sage made for a vault and returned to be confirmed, by
/// [`vault_transaction_hash`]. If one comes back without any changes, it's still Sage's own.
#[derive(Debug, Default)]
pub struct PreparedVaultSpends(IndexSet<Bytes32>);

impl PreparedVaultSpends {
    pub fn insert(&mut self, hash: Bytes32) {
        self.0.shift_remove(&hash);
        self.0.insert(hash);

        while self.0.len() > MAX_PREPARED_SPENDS {
            self.0.shift_remove_index(0);
        }
    }

    pub fn contains(&self, hash: Bytes32) -> bool {
        self.0.contains(&hash)
    }
}

impl Sage {
    /// Remembers that Sage made a transaction, which is going to be signed later.
    pub(crate) fn remember_vault_spends(&self, wallet: &Wallet, coin_spends: &[CoinSpend]) {
        if matches!(wallet.kind, WalletKind::Vault { .. }) {
            self.prepared_vault_spends
                .lock()
                .expect("prepared vault spends lock poisoned")
                .insert(vault_transaction_hash(coin_spends));
        }
    }

    /// Tells whether Sage made a transaction that it's asked to sign.
    pub(crate) fn spend_origin(&self, coin_spends: &[CoinSpend]) -> SpendOrigin {
        if self
            .prepared_vault_spends
            .lock()
            .expect("prepared vault spends lock poisoned")
            .contains(vault_transaction_hash(coin_spends))
        {
            SpendOrigin::Sage
        } else {
            SpendOrigin::Request
        }
    }

    /// Checks a transaction that uses what the open vault has, and signs it. If it reserves coins for
    /// an offer, `offer` says what that asks for.
    pub(crate) async fn sign_vault_transaction(
        &self,
        wallet: &Wallet,
        coin_spends: Vec<CoinSpend>,
        partial: bool,
        origin: SpendOrigin,
        offer: &[CoinSpend],
    ) -> Result<SpendBundle> {
        let confirmed_hash = vault_transaction_hash(&coin_spends);
        let (_launcher_id, keys) = self.open_vault(wallet)?;

        let checked = match self
            .check_vault_transaction(wallet, coin_spends, origin, offer)
            .await?
        {
            VaultTransactionCheck::Checked(checked) => checked,
            VaultTransactionCheck::NothingToSign(coin_spends) => {
                return Ok(SpendBundle::new(coin_spends, Signature::default()));
            }
        };

        let secret_keys = keys
            .iter()
            .map(|key| Ok((key, PublicKey::from_bytes(&key.public_key.to_bytes())?)))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, public_key)| {
                checked
                    .requests()
                    .iter()
                    .any(|request| request.public_key == *public_key)
            })
            .map(|(key, _)| self.vault_secret_key(key))
            .collect::<Result<Vec<_>>>()?;

        Ok(sign_vault_spends(
            &KeychainVaultSigner::new(secret_keys),
            checked,
            confirmed_hash,
            partial,
        )
        .await?)
    }

    /// Checks whether the open vault would sign a transaction. Nothing is signed or saved.
    pub(crate) async fn check_vault_transaction(
        &self,
        wallet: &Wallet,
        coin_spends: Vec<CoinSpend>,
        origin: SpendOrigin,
        offer: &[CoinSpend],
    ) -> Result<VaultTransactionCheck> {
        let (launcher_id, keys) = self.open_vault(wallet)?;
        let public_keys = keys
            .iter()
            .map(|key| Ok(PublicKey::from_bytes(&key.public_key.to_bytes())?))
            .collect::<Result<Vec<_>>>()?;

        // Whatever is signed for the old keys isn't valid anymore once they're replaced.
        if wallet.db.is_vault_changing().await? {
            return Err(WalletError::VaultIsChanging.into());
        }

        let status = wallet.vault_status().await?;
        let address_count = wallet.db.read_tx().await?.vault_address_count().await?;

        if !status.can_sign_with(&public_keys) {
            return Err(WalletError::ViewOnlyVault.into());
        }

        let agg_sig_constants = AggSigConstants::new(self.network().agg_sig_me());
        let check = VaultCheck {
            launcher_id,
            status: &status,
            keys: &public_keys,
            agg_sig_constants: &agg_sig_constants,
            genesis_challenge: self.network().genesis_challenge,
            action: VaultAction::Spend {
                can_last_forever: origin == SpendOrigin::LastingOffer,
            },
        };

        // Anyone could make a transaction like this, such as one that finishes a take-back. Nothing
        // that belongs to the vault can be spent without it.
        if !check.has_vault_spend(&coin_spends)
            && is_fully_signed(&coin_spends, &Signature::default(), &agg_sig_constants)?
        {
            return Ok(VaultTransactionCheck::NothingToSign(coin_spends));
        }

        wallet.ensure_insists_on_new(&coin_spends, offer).await?;

        Ok(VaultTransactionCheck::Checked(match origin {
            SpendOrigin::Sage | SpendOrigin::LastingOffer => check.check(coin_spends)?,
            SpendOrigin::Request => {
                self.ensure_same_token_terms(wallet, &coin_spends).await?;
                check
                    .check_request(coin_spends, 0..address_count, unix_time())?
                    .0
            }
        }))
    }

    /// Whether a token can be revoked has to be the same for all that the vault has of it. If it doesn't
    /// have any yet, nothing tells whether that's what the token is normally like. Anybody can add
    /// terms of their own to what they send, so a request can't be what brings in the first one.
    async fn ensure_same_token_terms(
        &self,
        wallet: &Wallet,
        coin_spends: &[CoinSpend],
    ) -> Result<()> {
        let transaction = Transaction::from_coin_spends(coin_spends.to_vec())?;

        for output in transaction.inputs.iter().flat_map(|input| &input.outputs) {
            if let ChildKind::Cat { info, .. } = output.kind.asset()
                && let Some(receiver) = output.kind.receiver_custody_p2_puzzle_hash()
                && wallet.db.is_custody_p2_puzzle_hash(receiver).await?
            {
                let existing = wallet.db.existing_hidden_puzzle_hash(info.asset_id).await?;

                if existing.is_some_and(|existing| existing != info.hidden_puzzle_hash) {
                    return Err(WalletError::OtherTokenTerms(info.asset_id).into());
                }

                if existing.is_none()
                    && let Some(hidden_puzzle_hash) = info.hidden_puzzle_hash
                    && !wallet.db.is_p2_puzzle_hash(hidden_puzzle_hash).await?
                {
                    return Err(WalletError::NewRevocableToken(info.asset_id).into());
                }
            }
        }

        Ok(())
    }

    /// The secrets of whichever of the keys can sign for one of these sides of a vault.
    pub(crate) fn vault_secret_keys(
        &self,
        keys: &[VaultKey],
        sides: &[&VaultSigners],
    ) -> Result<Vec<SecretKey>> {
        sides
            .iter()
            .flat_map(|side| side.bls_keys())
            .unique_by(PublicKey::to_bytes)
            .filter_map(|public_key| find_vault_key(keys, public_key))
            .map(|key| self.vault_secret_key(key))
            .collect()
    }

    pub(crate) fn vault_secret_key(&self, key: &VaultKey) -> Result<SecretKey> {
        let (_mnemonic, Some(master_sk)) = self.keychain.extract_secrets(key.fingerprint, b"")?
        else {
            return Err(Error::NoSigningKey);
        };

        Ok(match key.derivation_index {
            Some(index) => derive_vault_key(&master_sk, index),
            None => master_sk,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prepared_spends_are_bounded() {
        let mut prepared = PreparedVaultSpends::default();
        let hash = |index: usize| Bytes32::new([u8::try_from(index).expect("small"); 32]);

        for index in 0..=MAX_PREPARED_SPENDS {
            prepared.insert(hash(index));
        }

        assert!(!prepared.contains(hash(0)));
        assert!(prepared.contains(hash(1)));
        assert!(prepared.contains(hash(MAX_PREPARED_SPENDS)));
    }
}
