use std::{fs, sync::Arc};

use bip39::Mnemonic;
use chia_wallet_sdk::{chia::protocol::Bytes48, driver::VaultVersion, prelude::*};
use itertools::Itertools;
use rand::{RngExt, SeedableRng, rngs::SysRng};
use rand_chacha::ChaCha20Rng;
use sage_api::{
    Amount, CancelVaultOperation, CancelVaultOperationResponse, CreateVault, CreateVaultResponse,
    GetVaultPayers, GetVaultPayersResponse, NewVaultKey, RaiseVaultOperationFee,
    RaiseVaultOperationFeeResponse, VaultOperationInfo, VaultOperationState, VaultPayer,
};
use sage_config::{VaultKey, Wallet as WalletEntry, WalletKind as ConfigWalletKind};
use sage_database::{
    Database, VaultConfig, VaultConfigSource, VaultLayout, VaultMember, VaultOperation,
    VaultOperationKind, VaultOperationRow, VaultSigners,
};
use sage_wallet::{
    FETCH_COINS_TIMEOUT, KeychainVaultSigner, NEW_VAULT_AMOUNT, NewVault, VAULT_FINAL_BLOCKS,
    VaultAction, VaultCheck, VaultCreation, VaultMarker, VaultStatus, Wallet, WalletError,
    fetch_coins_from_peers, insert_vault_layout, is_fully_signed, sign_vault_spends,
    vault_payment_coin_id, vault_transaction_hash,
};
use sqlx::SqlitePool;
use tracing::warn;

use crate::{
    Error, ParsedKey, Result, Sage, VAULT_KEY_SEARCH_COUNT, assign_fingerprint, build_with_fee,
    derive_vault_key, parse_amount, parse_key,
};

/// The shortest recovery wait. Without enough time to stop a recovery, whoever finds the recovery
/// words has as much control as the everyday key does.
const MIN_RECOVERY_WAIT: u64 = 60 * 60;

/// How often other coins are picked because the paying wallet's were spent since it was last synced.
const MAX_PAYMENT_ATTEMPTS: usize = 10;

/// A key of a vault that's about to be created, and where it's kept.
struct CreatedKey {
    secret_key: SecretKey,
    key: VaultKey,
    /// The words that have to be added to the keychain.
    mnemonic: Option<Mnemonic>,
}

impl CreatedKey {
    fn from_mnemonic(mnemonic: Mnemonic) -> Self {
        let secret_key = SecretKey::from_seed(&mnemonic.to_seed(""));
        let public_key = secret_key.public_key();

        Self {
            secret_key,
            key: VaultKey {
                fingerprint: public_key.get_fingerprint(),
                public_key: Bytes48::new(public_key.to_bytes()),
                derivation_index: None,
            },
            mnemonic: Some(mnemonic),
        }
    }

    fn public_key(&self) -> PublicKey {
        self.secret_key.public_key()
    }
}

/// How to make the transaction that creates a vault.
struct CreationRequest<'a> {
    config: &'a VaultConfig,
    keys: &'a [SecretKey],
    fee: u64,
    fee_per_cost: Option<f64>,
    /// The coins that it has to spend, starting with the one that creates the vault.
    coin_ids: Vec<Bytes32>,
}

impl Sage {
    pub async fn get_vault_payers(&self, _req: GetVaultPayers) -> Result<GetVaultPayersResponse> {
        Ok(GetVaultPayersResponse {
            payers: self.vault_payers().await?,
        })
    }

    pub async fn create_vault(&mut self, req: CreateVault) -> Result<CreateVaultResponse> {
        if req.recovery_wait < MIN_RECOVERY_WAIT {
            return Err(Error::RecoveryWaitTooShort);
        }

        let recovery_keys = self.parse_recovery_keys(&req.recovery_keys)?;
        let everyday_keys = self.new_everyday_keys(&req.everyday_keys)?;

        if everyday_keys.iter().any(|key| {
            recovery_keys
                .iter()
                .any(|recovery| recovery.key.public_key == key.key.public_key)
        }) {
            return Err(Error::SharedVaultKey);
        }

        let config = VaultConfig {
            everyday: VaultSigners {
                members: everyday_keys
                    .iter()
                    .map(|key| VaultMember::everyday(key.public_key()))
                    .collect(),
                threshold: req.everyday_threshold.try_into()?,
            },
            recovery: VaultSigners {
                members: recovery_keys
                    .iter()
                    .map(|key| VaultMember::recovery(key.public_key()))
                    .collect(),
                threshold: req.recovery_threshold.try_into()?,
            },
            wait: req.recovery_wait,
            version: VaultVersion::ForceSingletonRecreation,
        };

        let payers = self.vault_payers().await?;
        let payer_info = match req.payer {
            Some(fingerprint) => payers
                .into_iter()
                .find(|payer| payer.fingerprint == fingerprint)
                .ok_or(Error::CannotPayForVault(fingerprint))?,
            None => payers.into_iter().next().ok_or(Error::NoVaultPayer)?,
        };

        let payer = self.vault_payer(payer_info.fingerprint).await?;
        let guard = payer.lock_spends().await;
        let genesis_challenge = self.network().genesis_challenge;

        let everyday_secrets = everyday_keys
            .iter()
            .map(|key| key.secret_key.clone())
            .collect_vec();
        let creation = self
            .make_vault_creation(
                &payer,
                CreationRequest {
                    config: &config,
                    keys: &everyday_secrets,
                    fee: parse_amount(req.fee)?,
                    fee_per_cost: req.fee_per_cost,
                    coin_ids: Vec::new(),
                },
                |launcher_id| {
                    recovery_keys
                        .iter()
                        .map(|key| {
                            VaultMarker::sign(&key.secret_key, genesis_challenge, launcher_id)
                        })
                        .collect()
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&creation.coin_spends)?;

        let response = CreateVaultResponse {
            fee: Amount::u64(fee),
            amount: Amount::u64(NEW_VAULT_AMOUNT),
            payer: payer_info,
            fingerprint: None,
        };

        if !req.auto_submit {
            return Ok(response);
        }

        let spend_bundle = self
            .sign_vault_creation(&payer, &config, &creation, &everyday_secrets)
            .await?;

        let mut new_keys = everyday_keys;

        if req.save_recovery_keys {
            new_keys.extend(recovery_keys);
        }

        let fingerprint = assign_fingerprint(&creation.launcher_id, |fingerprint| {
            self.fingerprint_taken(fingerprint)
                || new_keys
                    .iter()
                    .any(|key| key.key.fingerprint == fingerprint)
        })
        .ok_or(Error::NoFreeFingerprint)?;

        // Nothing is submitted until all of this is saved. The vault's wallet is added last, and
        // submits the transaction once it's open. If anything fails before that, or Sage closes,
        // the vault doesn't exist, and the paying wallet can use its coins again.
        self.save_vault_creation(
            fingerprint,
            &config,
            &creation,
            VaultOperation {
                kind: VaultOperationKind::Create,
                inner_puzzle_hash: Bytes32::default(),
                spend_bundle,
                payer: Some(payer.fingerprint),
                fee,
                expiration_timestamp: None,
            },
        )
        .await?;

        let mut tx = payer.db.tx().await?;
        tx.hold_coins(creation.launcher_id, &creation.coin_ids)
            .await?;
        tx.commit().await?;
        drop(guard);

        for key in &new_keys {
            if let Some(mnemonic) = &key.mnemonic {
                self.store_key(
                    &key.public_key(),
                    Some(&key.secret_key),
                    Some(mnemonic),
                    true,
                )?;
            }
        }

        self.save_keychain()?;

        let network = self.network().name.clone();
        self.wallet_config.wallets.push(WalletEntry {
            name: req.name,
            fingerprint,
            emoji: req.emoji,
            network: Some(network),
            kind: ConfigWalletKind::Vault {
                launcher_id: creation.launcher_id,
                keys: new_keys.iter().map(|key| key.key).collect(),
            },
            ..Default::default()
        });
        self.config.global.fingerprint = Some(fingerprint);
        self.save_config()?;
        self.switch_wallet().await?;

        Ok(CreateVaultResponse {
            fingerprint: Some(fingerprint),
            ..response
        })
    }

    pub async fn raise_vault_operation_fee(
        &mut self,
        req: RaiseVaultOperationFee,
    ) -> Result<RaiseVaultOperationFeeResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        let row = pending_creation(&wallet.db).await?;
        let Some(VaultLayout::Active(config)) = wallet
            .db
            .vault_layout(row.operation.inner_puzzle_hash)
            .await?
        else {
            return Err(Error::UnknownVaultSetup);
        };

        let mut markers = Vec::new();

        for recovery_key in config.recovery.bls_keys() {
            if let Some(marker) = wallet.db.vault_marker(recovery_key).await? {
                markers.push(VaultMarker {
                    recovery_key,
                    launcher_id,
                    signature: marker.signature,
                });
            }
        }

        let everyday_secrets = keys
            .iter()
            .filter(|key| {
                config
                    .everyday
                    .bls_keys()
                    .any(|public_key| public_key.to_bytes() == key.public_key.to_bytes())
            })
            .map(|key| self.vault_secret_key(key))
            .collect::<Result<Vec<_>>>()?;

        let payer_fingerprint = row.operation.payer.ok_or(Error::NoVaultPayer)?;
        let payer = self.vault_payer(payer_fingerprint).await?;
        let _guard = payer.lock_spends().await;

        let creation = self
            .make_vault_creation(
                &payer,
                CreationRequest {
                    config: &config,
                    keys: &everyday_secrets,
                    fee: parse_amount(req.fee)?,
                    fee_per_cost: req.fee_per_cost,
                    coin_ids: payment_coin_ids(&payer, launcher_id, &row).await?,
                },
                |_| markers.clone(),
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&creation.coin_spends)?;

        // Nodes don't replace a transaction with one that pays the same or less.
        if fee <= row.operation.fee {
            return Err(Error::VaultFeeNotRaised(row.operation.fee));
        }

        if req.auto_submit {
            let spend_bundle = self
                .sign_vault_creation(&payer, &config, &creation, &everyday_secrets)
                .await?;

            let mut tx = payer.db.tx().await?;
            tx.hold_coins(launcher_id, &creation.coin_ids).await?;
            tx.commit().await?;

            let mut tx = wallet.db.tx().await?;
            tx.update_vault_operation(row.id, &spend_bundle, fee, None)
                .await?;
            tx.commit().await?;
        }

        Ok(RaiseVaultOperationFeeResponse {
            fee: Amount::u64(fee),
        })
    }

    pub async fn cancel_vault_operation(
        &mut self,
        req: CancelVaultOperation,
    ) -> Result<CancelVaultOperationResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, _keys) = self.open_vault(&wallet)?;
        let row = pending_creation(&wallet.db).await?;

        let payer_fingerprint = row.operation.payer.ok_or(Error::NoVaultPayer)?;
        let payer = self.vault_payer(payer_fingerprint).await?;
        let _guard = payer.lock_spends().await;
        let coin_ids = payment_coin_ids(&payer, launcher_id, &row).await?;

        // The other coins are free again as soon as this one is spent.
        let coin_ids = &coin_ids[..1];
        self.check_payment(coin_ids).await?;

        let fee = parse_amount(req.fee)?;
        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| payer
            .cancel_vault_creation(coin_ids, fee)
            .await?);
        let fee = self.cost_rules().await?.fee(&coin_spends)?;

        if req.auto_submit {
            let spend_bundle = payer
                .sign_transaction(
                    SpendBundle::new(coin_spends, Signature::default()),
                    &AggSigConstants::new(self.network().agg_sig_me()),
                    self.master_secret_key(&payer)?,
                    false,
                )
                .await?;

            let mut tx = wallet.db.tx().await?;
            tx.cancel_vault_operation(row.id, &spend_bundle).await?;
            tx.commit().await?;
        }

        Ok(CancelVaultOperationResponse {
            fee: Amount::u64(fee),
        })
    }

    /// What Sage is doing to the open vault itself, unless that's final.
    pub(crate) async fn vault_operation_info(
        &self,
        db: &Database,
    ) -> Result<Option<VaultOperationInfo>> {
        let Some(row) = creation_operation(db).await? else {
            return Ok(None);
        };

        let peak = self.peer_state.lock().await.peak();
        let confirmations = row
            .confirmed_height
            .zip(peak)
            .map_or(0, |(height, (peak, _))| {
                peak.saturating_sub(height)
                    .saturating_add(1)
                    .min(VAULT_FINAL_BLOCKS)
            });

        let state = if row.is_failed {
            VaultOperationState::Failed
        } else if row.confirmed_height.is_some() {
            VaultOperationState::Confirming
        } else if row.cancel_spend_bundle.is_some() {
            VaultOperationState::Cancelling
        } else {
            VaultOperationState::Pending
        };

        Ok(Some(VaultOperationInfo {
            kind: match row.operation.kind {
                VaultOperationKind::Create => sage_api::VaultOperationKind::Create,
                VaultOperationKind::ChangeKeys => sage_api::VaultOperationKind::ChangeKeys,
                VaultOperationKind::StartRecovery => sage_api::VaultOperationKind::StartRecovery,
                VaultOperationKind::StopRecovery => sage_api::VaultOperationKind::StopRecovery,
                VaultOperationKind::FinishRecovery => sage_api::VaultOperationKind::FinishRecovery,
            },
            state,
            fee: Amount::u64(row.operation.fee),
            payer: row.operation.payer,
            confirmations,
            required_confirmations: VAULT_FINAL_BLOCKS,
            error: row.error,
        }))
    }

    /// Lets a wallet use the coins again that it held for vaults, once each of those is final or
    /// can't exist anymore, or if it was never saved.
    pub(crate) async fn release_held_coins(&self, db: &Database) -> Result<()> {
        for launcher_id in db.held_coin_launcher_ids().await? {
            if let Some(vault) = self.vault_wallet(launcher_id) {
                match self.is_vault_creation_over(vault.fingerprint).await {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(error) => {
                        warn!("Failed to check on the vault that a wallet pays for: {error}");
                        continue;
                    }
                }
            }

            let mut tx = db.tx().await?;
            tx.release_held_coins(launcher_id).await?;
            tx.commit().await?;
        }

        Ok(())
    }

    async fn is_vault_creation_over(&self, fingerprint: u32) -> Result<bool> {
        let db = Database::new(self.connect_to_database(fingerprint).await?);
        let row = creation_operation(&db).await?;
        Ok(row.is_none_or(|row| row.is_failed))
    }

    /// The wallets that can pay for a vault, with the largest balance first.
    async fn vault_payers(&self) -> Result<Vec<VaultPayer>> {
        let mut payers = Vec::new();

        for wallet in &self.wallet_config.wallets {
            if !self.can_pay_for_vaults(wallet) {
                continue;
            }

            // Balances of wallets that were never opened aren't known.
            let path = self.wallet_db_path(wallet.fingerprint)?;

            if !path.try_exists()? {
                continue;
            }

            let balance = match self.payer_balance(wallet.fingerprint).await {
                Ok(balance) => balance,
                Err(error) => {
                    warn!(
                        "Failed to read the balance of wallet {}: {error}",
                        wallet.fingerprint
                    );
                    continue;
                }
            };

            payers.push((
                balance,
                VaultPayer {
                    fingerprint: wallet.fingerprint,
                    name: wallet.name.clone(),
                    emoji: wallet.emoji.clone(),
                    balance: Amount::u128(balance),
                },
            ));
        }

        payers.sort_by(|(a, _), (b, _)| b.cmp(a));

        Ok(payers.into_iter().map(|(_, payer)| payer).collect())
    }

    async fn payer_balance(&self, fingerprint: u32) -> Result<u128> {
        let db = match &self.wallet {
            Some(wallet) if wallet.fingerprint == fingerprint => wallet.db.clone(),
            _ => Database::new(self.connect_to_database(fingerprint).await?),
        };

        Ok(db.selectable_xch_balance().await?)
    }

    fn can_pay_for_vaults(&self, wallet: &WalletEntry) -> bool {
        matches!(wallet.kind, ConfigWalletKind::Bls)
            && self.keychain.has_secret_key(wallet.fingerprint)
            && self
                .network_list
                .by_name(&self.wallet_network_id(wallet.fingerprint))
                .is_some_and(|network| network.name == self.network().name)
    }

    /// Opens the wallet that pays, unless it's already open. It isn't synced otherwise, so its coins
    /// have to be checked.
    async fn vault_payer(&self, fingerprint: u32) -> Result<Arc<Wallet>> {
        if !self
            .wallet_entry(fingerprint)
            .is_some_and(|wallet| self.can_pay_for_vaults(wallet))
        {
            return Err(Error::CannotPayForVault(fingerprint));
        }

        Ok(match &self.wallet {
            Some(wallet) if wallet.fingerprint == fingerprint => wallet.clone(),
            _ => Arc::new(self.load_wallet(fingerprint).await?),
        })
    }

    fn parse_recovery_keys(&self, keys: &[String]) -> Result<Vec<CreatedKey>> {
        keys.iter()
            .map(|key| {
                let ParsedKey {
                    mnemonic: Some(mnemonic),
                    ..
                } = parse_key(key.trim())?
                else {
                    return Err(Error::RecoveryKeyWords);
                };

                // Everything else assumes that these words are the whole key.
                if mnemonic.word_count() != 24 {
                    return Err(Error::RecoveryKeyWords);
                }

                let key = CreatedKey::from_mnemonic(mnemonic);
                let fingerprint = key.key.fingerprint;

                if self
                    .wallet_entry(fingerprint)
                    .is_some_and(|wallet| matches!(wallet.kind, ConfigWalletKind::Bls))
                {
                    return Err(Error::VaultKeyIsWallet(fingerprint));
                }

                // This would fail when it's saved, after everything else has been done.
                if self
                    .keychain
                    .extract_public_key(fingerprint)?
                    .is_some_and(|existing| existing != key.public_key())
                {
                    return Err(Error::KeyConflict(fingerprint));
                }

                Ok(key)
            })
            .collect()
    }

    fn new_everyday_keys(&self, keys: &[NewVaultKey]) -> Result<Vec<CreatedKey>> {
        let mut rng = ChaCha20Rng::try_from_rng(&mut SysRng)
            .expect("failed to seed the mnemonic RNG from the OS");
        let mut created: Vec<CreatedKey> = Vec::new();

        for key in keys {
            let key = match *key {
                NewVaultKey::New => loop {
                    let entropy: [u8; 32] = rng.random();
                    let key = CreatedKey::from_mnemonic(Mnemonic::from_entropy(&entropy)?);

                    if !self.fingerprint_taken(key.key.fingerprint) {
                        break key;
                    }
                },
                NewVaultKey::Wallet { fingerprint } => {
                    self.derive_everyday_key(fingerprint, &created)?
                }
            };

            created.push(key);
        }

        Ok(created)
    }

    /// Derives the first key of a wallet that no vault in Sage uses.
    fn derive_everyday_key(&self, fingerprint: u32, created: &[CreatedKey]) -> Result<CreatedKey> {
        if !self
            .wallet_entry(fingerprint)
            .is_some_and(|wallet| matches!(wallet.kind, ConfigWalletKind::Bls))
        {
            return Err(Error::UnknownFingerprint);
        }

        let (_mnemonic, Some(master_sk)) = self.keychain.extract_secrets(fingerprint, b"")? else {
            return Err(Error::NoSigningKey);
        };

        let used = self
            .wallet_config
            .wallets
            .iter()
            .filter_map(|wallet| match &wallet.kind {
                ConfigWalletKind::Vault { keys, .. } => Some(keys),
                ConfigWalletKind::Bls | ConfigWalletKind::Watch { .. } => None,
            })
            .flatten()
            .chain(created.iter().map(|key| &key.key))
            .filter(|key| key.fingerprint == fingerprint)
            .filter_map(|key| key.derivation_index)
            .collect_vec();

        // Keys after these wouldn't be found when the vault is imported somewhere else.
        let index = (0..VAULT_KEY_SEARCH_COUNT)
            .find(|index| !used.contains(index))
            .ok_or(Error::TooManyVaultKeys(fingerprint))?;
        let secret_key = derive_vault_key(&master_sk, index);

        Ok(CreatedKey {
            key: VaultKey {
                fingerprint,
                public_key: Bytes48::new(secret_key.public_key().to_bytes()),
                derivation_index: Some(index),
            },
            secret_key,
            mnemonic: None,
        })
    }

    /// Makes the transaction that creates a vault. The paying wallet may not have been synced for a
    /// while, so its coins are looked up, and replaced if they've been spent.
    async fn make_vault_creation(
        &self,
        payer: &Wallet,
        request: CreationRequest<'_>,
        sign_markers: impl Fn(Bytes32) -> Vec<VaultMarker> + Send + Sync,
    ) -> Result<VaultCreation> {
        let CreationRequest {
            config,
            keys,
            fee,
            fee_per_cost,
            mut coin_ids,
        } = request;

        let public_keys = keys.iter().map(SecretKey::public_key).collect_vec();
        let payment_coin_id = coin_ids.first().copied();
        let mut excluded_coin_ids = Vec::new();

        for _ in 0..MAX_PAYMENT_ATTEMPTS {
            let creation = build_with_fee!(self, fee, fee_per_cost, |fee| payer
                .create_vault(
                    NewVault {
                        config,
                        keys: &public_keys,
                        fee,
                        coin_ids: &coin_ids,
                        excluded_coin_ids: &excluded_coin_ids,
                    },
                    &sign_markers,
                )
                .await?);

            let spent = self.spent_payments(&creation.coin_ids).await?;

            if spent.is_empty() {
                return Ok(creation);
            }

            // Any other coin would create another vault.
            if payment_coin_id.is_some_and(|coin_id| spent.contains(&coin_id)) {
                return Err(Error::VaultPaymentSpent);
            }

            coin_ids.retain(|coin_id| !spent.contains(coin_id));
            excluded_coin_ids.extend(spent);
        }

        Err(Error::StaleVaultPayer)
    }

    async fn check_payment(&self, coin_ids: &[Bytes32]) -> Result<()> {
        if self.spent_payments(coin_ids).await?.is_empty() {
            Ok(())
        } else {
            Err(Error::VaultPaymentSpent)
        }
    }

    /// Which of the paying wallet's coins it doesn't have anymore.
    async fn spent_payments(&self, coin_ids: &[Bytes32]) -> Result<Vec<Bytes32>> {
        let states = fetch_coins_from_peers(
            &self.vault_lookup_peers().await?,
            coin_ids.to_vec(),
            self.network().genesis_challenge,
            FETCH_COINS_TIMEOUT,
        )
        .await?;

        Ok(coin_ids
            .iter()
            .filter(|&&coin_id| {
                !states.iter().any(|state| {
                    state.coin.coin_id() == coin_id
                        && state.created_height.is_some()
                        && state.spent_height.is_none()
                })
            })
            .copied()
            .collect())
    }

    /// Signs for the vault once its part has been checked, and then for the paying wallet.
    async fn sign_vault_creation(
        &self,
        payer: &Wallet,
        config: &VaultConfig,
        creation: &VaultCreation,
        keys: &[SecretKey],
    ) -> Result<SpendBundle> {
        let agg_sig_constants = AggSigConstants::new(self.network().agg_sig_me());
        let public_keys = keys.iter().map(SecretKey::public_key).collect_vec();
        let status = VaultStatus::missing();

        let checked = VaultCheck {
            launcher_id: creation.launcher_id,
            status: &status,
            keys: &public_keys,
            agg_sig_constants: &agg_sig_constants,
            action: VaultAction::Create { target: config },
        }
        .check(creation.coin_spends.clone())?;

        let spend_bundle = sign_vault_spends(
            &KeychainVaultSigner::new(keys.to_vec()),
            checked,
            vault_transaction_hash(&creation.coin_spends),
            true,
        )
        .await?;

        let spend_bundle = payer
            .sign_transaction(
                spend_bundle,
                &agg_sig_constants,
                self.master_secret_key(payer)?,
                true,
            )
            .await?;

        if !is_fully_signed(
            &spend_bundle.coin_spends,
            &spend_bundle.aggregated_signature,
            &agg_sig_constants,
        )? {
            return Err(WalletError::UnknownPublicKey.into());
        }

        Ok(spend_bundle)
    }

    async fn save_vault_creation(
        &self,
        fingerprint: u32,
        config: &VaultConfig,
        creation: &VaultCreation,
        operation: VaultOperation,
    ) -> Result<()> {
        // The wallet isn't in the config yet, which is what normally tells its network.
        let folder = self.path.join("wallets").join(fingerprint.to_string());
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{}.sqlite", self.network().name));
        let pool: SqlitePool = self.connect_to_pool(path).await?;

        let db = Database::new(pool.clone());
        let mut tx = db.tx().await?;
        let inner_puzzle_hash = insert_vault_layout(
            &mut tx,
            &VaultLayout::Active(config.clone()),
            VaultConfigSource::Sage,
        )
        .await?;

        for marker in &creation.markers {
            tx.insert_vault_marker(marker.recovery_key, &marker.signature)
                .await?;
        }

        tx.insert_vault_operation(&VaultOperation {
            inner_puzzle_hash,
            ..operation
        })
        .await?;
        tx.commit().await?;
        pool.close().await;

        Ok(())
    }
}

async fn creation_operation(db: &Database) -> Result<Option<VaultOperationRow>> {
    Ok(db
        .vault_operations()
        .await?
        .into_iter()
        .find(|row| row.operation.kind == VaultOperationKind::Create))
}

/// The creation of a vault that could still be changed.
async fn pending_creation(db: &Database) -> Result<VaultOperationRow> {
    creation_operation(db)
        .await?
        .filter(|row| {
            row.confirmed_height.is_none() && !row.is_failed && row.cancel_spend_bundle.is_none()
        })
        .ok_or(Error::VaultNotPending)
}

/// The coins that pay for a vault, starting with the one that creates it.
async fn payment_coin_ids(
    payer: &Wallet,
    launcher_id: Bytes32,
    row: &VaultOperationRow,
) -> Result<Vec<Bytes32>> {
    let payment_coin_id =
        vault_payment_coin_id(launcher_id, &row.operation.spend_bundle.coin_spends)
            .ok_or(Error::VaultNotPending)?;
    let mut coin_ids = vec![payment_coin_id];

    for coin_id in payer.db.held_coin_ids(launcher_id).await? {
        if coin_id != payment_coin_id {
            coin_ids.push(coin_id);
        }
    }

    Ok(coin_ids)
}
