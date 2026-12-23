use chia_wallet_sdk::prelude::*;
use sage_config::VaultKey;
use sage_wallet::{
    KeychainVaultSigner, VaultAction, VaultCheck, VaultStatus, Wallet, WalletError,
    sign_vault_spends, vault_transaction_hash,
};

use crate::{Error, Result, Sage, derive_vault_key};

/// Who made a transaction, which decides how much of it has to be checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpendOrigin {
    Sage,
    /// It came in through the API, so it could do anything. That includes transactions which Sage
    /// made earlier, since they can't be told apart.
    Request,
}

impl Sage {
    /// Checks a transaction that uses what the open vault has, and signs it.
    pub(crate) async fn sign_vault_transaction(
        &self,
        wallet: &Wallet,
        coin_spends: Vec<CoinSpend>,
        partial: bool,
        origin: SpendOrigin,
    ) -> Result<SpendBundle> {
        let (launcher_id, keys) = self.open_vault(wallet)?;
        let public_keys = keys
            .iter()
            .map(|key| Ok(PublicKey::from_bytes(&key.public_key.to_bytes())?))
            .collect::<Result<Vec<_>>>()?;

        let mut tx = wallet.db.read_tx().await?;
        let status = VaultStatus::load(&mut tx, launcher_id).await?;
        let address_count = tx.vault_address_count().await?;
        drop(tx);

        if !status.can_sign_with(&public_keys) {
            return Err(WalletError::ViewOnlyVault.into());
        }

        let agg_sig_constants = AggSigConstants::new(self.network().agg_sig_me());
        let check = VaultCheck {
            launcher_id,
            status: &status,
            keys: &public_keys,
            agg_sig_constants: &agg_sig_constants,
            action: VaultAction::Spend {
                can_last_forever: false,
            },
        };

        let confirmed_hash = vault_transaction_hash(&coin_spends);
        let checked = match origin {
            SpendOrigin::Sage => check.check(coin_spends)?,
            SpendOrigin::Request => check.check_request(coin_spends, 0..address_count)?.0,
        };

        let secret_keys = keys
            .iter()
            .zip(&public_keys)
            .filter(|(_, public_key)| {
                checked
                    .requests()
                    .iter()
                    .any(|request| request.public_key == **public_key)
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

    fn vault_secret_key(&self, key: &VaultKey) -> Result<SecretKey> {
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
