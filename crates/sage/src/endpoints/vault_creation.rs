use std::{collections::HashSet, fs, iter, sync::Arc};

use bip39::Mnemonic;
use chia_wallet_sdk::{chia::protocol::Bytes48, driver::VaultVersion, prelude::*};
use itertools::Itertools;
use rand::{RngExt, SeedableRng, rngs::SysRng};
use rand_chacha::ChaCha20Rng;
use sage_api::{
    Amount, CancelVaultOperation, CancelVaultOperationResponse, CreateVault, CreateVaultResponse,
    GetVaultPayers, GetVaultPayersResponse, NewVaultKey, RaiseVaultOperationFee,
    RaiseVaultOperationFeeResponse, VaultPayer,
};
use sage_config::{VaultKey, Wallet as WalletEntry, WalletKind as ConfigWalletKind};
use sage_database::{
    Database, VaultConfig, VaultConfigSource, VaultLayout, VaultMember, VaultOperation,
    VaultOperationKind, VaultOperationRow, VaultSigners,
};
use sage_wallet::{
    FETCH_COINS_TIMEOUT, NEW_VAULT_AMOUNT, NewVault, VaultAction, VaultCreation, VaultMarker,
    VaultOperationStep, VaultStatus, Wallet, fetch_coins_from_peers, insert_vault_layout,
    missing_vault_markers, vault_operation_step, vault_payment_coin_id,
};
use sqlx::SqlitePool;
use tracing::warn;

use crate::{
    Error, ParsedKey, Result, Sage, VAULT_KEY_SEARCH_COUNT, assign_fingerprint, build_with_fee,
    check_separate_vault_keys, derive_vault_key, parse_amount, parse_key, unix_time,
};

/// The shortest recovery wait. Without enough time to stop a recovery, whoever finds the recovery
/// words has as much control as the custody key does.
const MIN_RECOVERY_WAIT: u64 = 60 * 60;

/// The longest recovery wait. Anything above this is more likely to be a typo, which could make it
/// impossible to recover the vault.
const MAX_RECOVERY_WAIT: u64 = 365 * 24 * 60 * 60;

/// How much more a transaction has to pay than the one that it replaces, or nodes turn it down.
const MIN_FEE_INCREASE: u64 = 10_000_000;

/// How long what was cancelled has to be expired before its payment is used for something else, in
/// seconds. That's enough for the blocks since then to be final.
const EXPIRY_MARGIN: u64 = 600;

/// How often other coins are picked because the paying wallet's were spent since it was last synced.
pub(super) const MAX_PAYMENT_ATTEMPTS: usize = 10;

/// A key that a vault is about to have, and where it's kept.
pub(super) struct CreatedKey {
    pub(super) secret_key: SecretKey,
    pub(super) key: VaultKey,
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

    pub(super) fn public_key(&self) -> PublicKey {
        self.secret_key.public_key()
    }
}

pub(super) fn vault_payer_info(wallet: &WalletEntry, balance: u128) -> VaultPayer {
    VaultPayer {
        fingerprint: wallet.fingerprint,
        name: wallet.name.clone(),
        emoji: wallet.emoji.clone(),
        balance: Amount::u128(balance),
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
            payers: self.vault_payers(self.open_vault_id()).await?,
        })
    }

    pub async fn create_vault(&mut self, req: CreateVault) -> Result<CreateVaultResponse> {
        check_recovery_wait(req.recovery_wait)?;

        let recovery_keys = self.parse_recovery_keys(&req.recovery_keys)?;
        let custody_keys = self.new_custody_keys(&req.custody_keys, &HashSet::new())?;

        let config = VaultConfig {
            custody: VaultSigners {
                members: custody_keys
                    .iter()
                    .map(|key| VaultMember::custody(key.public_key()))
                    .collect(),
                threshold: req.custody_threshold.try_into()?,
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
        check_separate_vault_keys(&config)?;

        let payers = self.vault_payers(None).await?;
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

        let custody_secrets = custody_keys
            .iter()
            .map(|key| key.secret_key.clone())
            .collect_vec();
        let creation = self
            .make_vault_creation(
                &payer,
                CreationRequest {
                    config: &config,
                    keys: &custody_secrets,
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
            .sign_vault_creation(&payer, &config, &creation, &custody_secrets)
            .await?;

        let mut new_keys = custody_keys;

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
        tx.hold_coins(creation.launcher_id, &creation.coin_ids, None)
            .await?;
        tx.commit().await?;
        drop(guard);

        self.save_vault_keys(&new_keys)?;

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
        let row = pending_operation(&wallet.db).await?;

        if row.operation.kind != VaultOperationKind::Create {
            return self.raise_vault_change_fee(&wallet, &row, req).await;
        }

        let Some(VaultLayout::Active(config)) = wallet
            .db
            .vault_layout(row.operation.inner_puzzle_hash)
            .await?
        else {
            return Err(Error::UnknownVaultSetup);
        };

        let markers =
            missing_vault_markers(&wallet.db, launcher_id, config.recovery.bls_keys()).await?;
        let custody_secrets = self.vault_secret_keys(&keys, &[&config.custody])?;

        let payer_fingerprint = row.operation.payer.ok_or(Error::NoVaultPayer)?;
        let payer = self.vault_payer(payer_fingerprint).await?;
        let _guard = payer.lock_spends().await;
        let coin_ids = payment_coin_ids(&payer, launcher_id, &row).await?;
        let spent = self.spent_payments(&coin_ids).await?;
        let lowest_fee = self.lowest_payment_fee(&row, &spent).await?;

        let creation = self
            .make_vault_creation(
                &payer,
                CreationRequest {
                    config: &config,
                    keys: &custody_secrets,
                    fee: replacement_fee(parse_amount(req.fee)?, req.fee_per_cost, lowest_fee),
                    fee_per_cost: req.fee_per_cost,
                    coin_ids,
                },
                |_| markers.clone(),
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&creation.coin_spends)?;

        if fee < lowest_fee {
            return Err(Error::VaultFeeNotRaised(lowest_fee));
        }

        if req.auto_submit {
            let spend_bundle = self
                .sign_vault_creation(&payer, &config, &creation, &custody_secrets)
                .await?;

            let mut tx = payer.db.tx().await?;
            tx.hold_coins(launcher_id, &creation.coin_ids, None).await?;
            tx.commit().await?;

            let mut tx = wallet.db.tx().await?;
            tx.update_vault_operation(row.id, &spend_bundle, row.operation.payer, fee, None)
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
        let row = cancellable_operation(&wallet.db).await?;

        // It's only valid for what the vault is now, so it can never happen once the vault is used
        // for something else or it expires. That doesn't take a transaction.
        if row.operation.kind != VaultOperationKind::Create {
            if req.auto_submit {
                // It's either not submitted yet, or it never expires, since nobody has to sign it.
                // Anyone could submit that one, so there's nothing to wait for.
                let is_forgotten = row.operation.kind == VaultOperationKind::FinishRecovery
                    && (row.operation.expiration_timestamp.is_none()
                        || wallet
                            .vault_status()
                            .await?
                            .is_wait_over(wallet.db.chain_timestamp().await?)
                            == Some(false));

                let mut tx = wallet.db.tx().await?;
                if is_forgotten {
                    tx.delete_vault_operation(row.id).await?;
                } else {
                    tx.cancel_vault_operation(row.id, None).await?;
                }
                tx.commit().await?;
            }

            return Ok(CancelVaultOperationResponse {
                fee: Amount::u64(0),
            });
        }

        let payer_fingerprint = row.operation.payer.ok_or(Error::NoVaultPayer)?;
        let payer = self.vault_payer(payer_fingerprint).await?;
        let _guard = payer.lock_spends().await;
        // Nodes only replace a transaction with one that spends all of the same coins.
        let mut coin_ids = payment_coin_ids(&payer, launcher_id, &row).await?;
        self.check_payment(&coin_ids[..1]).await?;
        let spent = self.spent_payments(&coin_ids).await?;
        coin_ids.retain(|coin_id| !spent.contains(coin_id));

        let lowest_fee = self.lowest_payment_fee(&row, &spent).await?;
        let fee = replacement_fee(parse_amount(req.fee)?, req.fee_per_cost, lowest_fee);
        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| payer
            .cancel_vault_creation(&coin_ids, fee)
            .await?);
        let fee = self.cost_rules().await?.fee(&coin_spends)?;

        if fee < lowest_fee {
            return Err(Error::VaultFeeNotRaised(lowest_fee));
        }

        if req.auto_submit {
            let spend_bundle = payer
                .sign_transaction(
                    SpendBundle::new(coin_spends, Signature::default()),
                    &AggSigConstants::new(self.network().agg_sig_me()),
                    self.master_secret_key(&payer)?,
                    false,
                )
                .await?;

            // If this has to be replaced as well, that has to spend the same coins again.
            let mut tx = payer.db.tx().await?;
            tx.hold_coins(
                launcher_id,
                &spend_bundle
                    .coin_spends
                    .iter()
                    .map(|spend| spend.coin.coin_id())
                    .collect_vec(),
                None,
            )
            .await?;
            tx.commit().await?;

            let mut tx = wallet.db.tx().await?;
            tx.cancel_vault_operation(row.id, Some(&spend_bundle))
                .await?;
            tx.commit().await?;
        }

        Ok(CancelVaultOperationResponse {
            fee: Amount::u64(fee),
        })
    }

    /// The least that another transaction with a creation's coins has to pay. What was signed before
    /// is only in the way if none of its coins have been spent.
    async fn lowest_payment_fee(&self, row: &VaultOperationRow, spent: &[Bytes32]) -> Result<u64> {
        let rules = self.cost_rules().await?;
        let mut lowest_fee = 0;

        for bundle in iter::once(&row.operation.spend_bundle).chain(&row.cancel_spend_bundle) {
            if !bundle
                .coin_spends
                .iter()
                .any(|spend| spent.contains(&spend.coin.coin_id()))
            {
                lowest_fee =
                    lowest_fee.max(lowest_replacement_fee(rules.fee(&bundle.coin_spends)?));
            }
        }

        Ok(lowest_fee)
    }

    /// Lets a wallet use the coins again that it held for vaults, once what it paid for is final or
    /// can't happen anymore, or if that was never saved.
    pub(crate) async fn release_held_coins(&self, db: &Database, fingerprint: u32) -> Result<()> {
        for (launcher_id, expires_at) in self.finished_payments(db, fingerprint).await? {
            let mut tx = db.tx().await?;
            tx.release_held_coins(launcher_id, expires_at).await?;
            tx.commit().await?;
        }

        Ok(())
    }

    /// Lets the open wallet use coins again that it held for a vault, such as once what was cancelled
    /// has expired.
    pub(super) async fn release_payments(&self) -> Result<()> {
        let Ok(wallet) = self.wallet() else {
            return Ok(());
        };

        self.release_held_coins(&wallet.db, wallet.fingerprint)
            .await
    }

    /// The vaults that a wallet still holds coins for, even though nothing needs them anymore, and when
    /// the last of what they paid for expired.
    async fn finished_payments(
        &self,
        db: &Database,
        fingerprint: u32,
    ) -> Result<Vec<(Bytes32, Option<u64>)>> {
        let mut finished = Vec::new();

        for launcher_id in db.held_coin_launcher_ids().await? {
            // If nothing expires, that's either because it was never saved, or up to the vault.
            let expires_at = db.held_coins_expiration(launcher_id).await?;
            let has_expired = expires_at
                .is_none_or(|expires_at| expires_at.saturating_add(EXPIRY_MARGIN) <= unix_time());

            // What was signed for a vault that has been deleted since could still be confirmed.
            if let Some(vault) = self.vault_wallet(launcher_id) {
                match self
                    .is_payment_over(vault.fingerprint, fingerprint, has_expired)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(error) => {
                        warn!("Failed to check on the vault that a wallet pays for: {error}");
                        continue;
                    }
                }
            } else if !has_expired {
                continue;
            }

            finished.push((launcher_id, expires_at));
        }

        Ok(finished)
    }

    /// The vaults that a wallet still holds coins for, even though they've been spent in a block, or
    /// might have been. That could still be undone.
    async fn confirmed_payments(&self, db: &Database, fingerprint: u32) -> Result<Vec<Bytes32>> {
        let mut confirmed = Vec::new();

        for launcher_id in db.held_coin_launcher_ids().await? {
            // Without anything that's still being done, only the coins themselves can tell.
            let Some(vault) = self.vault_wallet(launcher_id) else {
                confirmed.push(launcher_id);
                continue;
            };
            let vault_db = self.wallet_database(vault.fingerprint).await?;
            let history = vault_db.vault_history(launcher_id).await?;
            let rows = vault_db.vault_operations().await?;

            // The height of the peak only makes a difference for those that aren't in a block.
            let is_confirmed = rows.iter().any(|row| {
                row.operation.payer == Some(fingerprint)
                    && matches!(
                        vault_operation_step(launcher_id, row, &history, 0, unix_time()),
                        VaultOperationStep::Confirmed { .. }
                    )
            });

            if rows.is_empty() || is_confirmed {
                confirmed.push(launcher_id);
            }
        }

        Ok(confirmed)
    }

    /// Finds the change of what a wallet paid for vaults. It isn't synced while it's closed, so it
    /// couldn't pay for the next step of a recovery otherwise.
    async fn update_payer(&self, payer: &Wallet) -> Result<()> {
        // It can be used before this is final. The next step can't happen without this one anyway.
        if let Err(error) = self.update_confirmed_payments(payer).await {
            warn!(
                "Failed to look for the change of wallet {}, which paid for a vault: {error}",
                payer.fingerprint
            );
        }

        let mut coin_ids = Vec::new();

        for (launcher_id, _) in self.finished_payments(&payer.db, payer.fingerprint).await? {
            coin_ids.extend(payer.db.held_coin_ids(launcher_id).await?);
        }

        if coin_ids.is_empty() {
            return Ok(());
        }

        payer
            .update_payments(&self.vault_lookup_peers().await?, &coin_ids)
            .await?;

        self.release_held_coins(&payer.db, payer.fingerprint).await
    }

    async fn update_confirmed_payments(&self, payer: &Wallet) -> Result<()> {
        let mut coin_ids = Vec::new();

        for launcher_id in self
            .confirmed_payments(&payer.db, payer.fingerprint)
            .await?
        {
            coin_ids.extend(payer.db.held_coin_ids(launcher_id).await?);
        }

        if !coin_ids.is_empty() {
            payer
                .update_payments(&self.vault_lookup_peers().await?, &coin_ids)
                .await?;
        }

        Ok(())
    }

    /// The database of a wallet, which could be the open one.
    async fn wallet_database(&self, fingerprint: u32) -> Result<Database> {
        Ok(match &self.wallet {
            Some(wallet) if wallet.fingerprint == fingerprint => wallet.db.clone(),
            _ => Database::new(self.connect_to_database(fingerprint).await?),
        })
    }

    /// Whether nothing that a wallet paid for a vault can happen anymore. The vault only finds that out
    /// for sure while it's open, which could take a while, so this also goes by this device's clock.
    async fn is_payment_over(&self, vault: u32, payer: u32, has_expired: bool) -> Result<bool> {
        let rows = self
            .wallet_database(vault)
            .await?
            .vault_operations()
            .await?;

        // What was cancelled isn't always kept, so it could still be confirmed.
        if rows.is_empty() {
            return Ok(has_expired);
        }

        let mut unfinished = rows.iter().filter(|row| !row.is_failed).peekable();

        // Once what's done to the vault is final, what was cancelled before can't happen either.
        if unfinished.peek().is_none() {
            return Ok(true);
        }

        // Creating a vault doesn't expire, even if it's cancelled. And finishing a recovery doesn't
        // hold anything until it's ready.
        let is_needed = unfinished.any(|row| {
            row.operation.payer == Some(payer)
                && match row.operation.kind {
                    VaultOperationKind::Create => true,
                    VaultOperationKind::FinishRecovery => !row.is_cancelled && row.is_ready,
                    _ => !row.is_cancelled,
                }
        });

        Ok(has_expired && !is_needed)
    }

    pub(super) fn open_vault_id(&self) -> Option<Bytes32> {
        self.wallet.as_ref()?.launcher_id().ok()
    }

    /// The wallets that can pay for a vault, with the largest balance first.
    pub(super) async fn vault_payers(
        &self,
        launcher_id: Option<Bytes32>,
    ) -> Result<Vec<VaultPayer>> {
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

            let balance = match self.payer_balance(wallet.fingerprint, launcher_id).await {
                Ok(balance) => balance,
                Err(error) => {
                    warn!(
                        "Failed to read the balance of wallet {}: {error}",
                        wallet.fingerprint
                    );
                    continue;
                }
            };

            payers.push((balance, vault_payer_info(wallet, balance)));
        }

        payers.sort_by(|(a, _), (b, _)| b.cmp(a));

        Ok(payers.into_iter().map(|(_, payer)| payer).collect())
    }

    async fn payer_balance(&self, fingerprint: u32, launcher_id: Option<Bytes32>) -> Result<u128> {
        let db = match &self.wallet {
            Some(wallet) if wallet.fingerprint == fingerprint => wallet.db.clone(),
            _ => {
                let db = Database::new(self.connect_to_database(fingerprint).await?);

                if !db.held_coin_launcher_ids().await?.is_empty()
                    && let Err(error) = self.vault_payer(fingerprint).await
                {
                    warn!("Failed to update wallet {fingerprint}, which paid for a vault: {error}");
                }

                db
            }
        };

        vault_payer_balance(&db, launcher_id).await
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
    pub(super) async fn vault_payer(&self, fingerprint: u32) -> Result<Arc<Wallet>> {
        if !self.is_vault_payer(fingerprint) {
            return Err(Error::CannotPayForVault(fingerprint));
        }

        Ok(match &self.wallet {
            Some(wallet) if wallet.fingerprint == fingerprint => wallet.clone(),
            _ => {
                let wallet = self.load_wallet(fingerprint).await?;
                self.update_payer(&wallet).await?;
                Arc::new(wallet)
            }
        })
    }

    /// Whether there's a wallet with this fingerprint which can pay for something.
    pub(super) fn is_vault_payer(&self, fingerprint: u32) -> bool {
        self.wallet_entry(fingerprint)
            .is_some_and(|wallet| self.can_pay_for_vaults(wallet))
    }

    pub(super) fn parse_recovery_keys(&self, keys: &[String]) -> Result<Vec<CreatedKey>> {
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

    /// Creates or derives custody keys. A vault can't go back to a setup that it had before, so none
    /// of the ones that it has had are derived again.
    pub(super) fn new_custody_keys(
        &self,
        keys: &[NewVaultKey],
        earlier: &HashSet<PublicKey>,
    ) -> Result<Vec<CreatedKey>> {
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
                    self.derive_custody_key(fingerprint, &created, earlier)?
                }
            };

            created.push(key);
        }

        Ok(created)
    }

    /// Adds whichever of these are new to the keychain.
    pub(super) fn save_vault_keys(&mut self, keys: &[CreatedKey]) -> Result<()> {
        for key in keys {
            if let Some(mnemonic) = &key.mnemonic {
                self.store_key(
                    &key.public_key(),
                    Some(&key.secret_key),
                    Some(mnemonic),
                    true,
                )?;
            }
        }

        self.save_keychain()
    }

    /// Derives the first key of a wallet that no vault in Sage uses, and that isn't an earlier one.
    fn derive_custody_key(
        &self,
        fingerprint: u32,
        created: &[CreatedKey],
        earlier: &HashSet<PublicKey>,
    ) -> Result<CreatedKey> {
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
        let (index, secret_key) = (0..VAULT_KEY_SEARCH_COUNT)
            .filter(|index| !used.contains(index))
            .map(|index| (index, derive_vault_key(&master_sk, index)))
            .find(|(_, secret_key)| !earlier.contains(&secret_key.public_key()))
            .ok_or(Error::TooManyVaultKeys(fingerprint))?;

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
    pub(super) async fn spent_payments(&self, coin_ids: &[Bytes32]) -> Result<Vec<Bytes32>> {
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
        self.sign_checked(
            creation.launcher_id,
            &VaultStatus::missing(),
            VaultAction::Create { target: config },
            keys,
            &creation.coin_spends,
            Some(payer),
        )
        .await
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

/// What Sage is doing to a vault, if that could still be changed. Anything else waits for it, so
/// there's only more than one of these if a reorg undoes something. Then it's the latest, which is
/// the one that the user sees.
pub(super) async fn pending_operation(db: &Database) -> Result<VaultOperationRow> {
    db.vault_operations()
        .await?
        .into_iter()
        .rfind(|row| row.confirmed_height.is_none() && !row.is_failed && !row.is_cancelled)
        .ok_or(Error::VaultNotPending)
}

/// What can be cancelled. If that's the vault's creation, it can be cancelled again to pay more.
async fn cancellable_operation(db: &Database) -> Result<VaultOperationRow> {
    match pending_operation(db).await {
        Err(Error::VaultNotPending) => db
            .vault_operations()
            .await?
            .into_iter()
            .rfind(|row| row.is_cancelled && !row.is_failed && row.cancel_spend_bundle.is_some())
            .ok_or(Error::VaultNotPending),
        result => result,
    }
}

pub(super) fn check_recovery_wait(wait: u64) -> Result<()> {
    if wait < MIN_RECOVERY_WAIT {
        Err(Error::RecoveryWaitTooShort)
    } else if wait > MAX_RECOVERY_WAIT {
        Err(Error::RecoveryWaitTooLong)
    } else {
        Ok(())
    }
}

/// The least that a transaction has to pay to replace one that nodes already have.
pub(super) fn lowest_replacement_fee(replaced_fee: u64) -> u64 {
    replaced_fee.saturating_add(MIN_FEE_INCREASE)
}

/// What a transaction pays at least if it replaces another one. If the user picked an exact fee
/// that's too low, that's left to them.
pub(super) fn replacement_fee(fee: u64, fee_per_cost: Option<f64>, lowest_fee: u64) -> u64 {
    if fee_per_cost.is_some() {
        fee.max(lowest_fee)
    } else {
        fee
    }
}

/// How much a wallet has for a vault, including the coins that it already holds for the same one.
pub(super) async fn vault_payer_balance(
    db: &Database,
    launcher_id: Option<Bytes32>,
) -> Result<u128> {
    let mut balance = db.selectable_xch_balance().await?;

    if let Some(launcher_id) = launcher_id {
        balance += db.held_xch_balance(launcher_id).await?;
    }

    Ok(balance)
}

/// The coins that pay for a vault, starting with the one that creates it. If the paying wallet was
/// deleted and added again, it doesn't hold them anymore, but they're still in what was signed.
async fn payment_coin_ids(
    payer: &Wallet,
    launcher_id: Bytes32,
    row: &VaultOperationRow,
) -> Result<Vec<Bytes32>> {
    let payment_coin_id =
        vault_payment_coin_id(launcher_id, &row.operation.spend_bundle.coin_spends)
            .ok_or(Error::VaultNotPending)?;
    let mut coin_ids = vec![payment_coin_id];

    coin_ids.extend(payer.db.held_coin_ids(launcher_id).await?);

    for bundle in iter::once(&row.operation.spend_bundle).chain(&row.cancel_spend_bundle) {
        let spent = bundle
            .coin_spends
            .iter()
            .map(|spend| spend.coin.coin_id())
            .collect_vec();

        coin_ids.extend(
            bundle
                .coin_spends
                .iter()
                .filter(|spend| !spent.contains(&spend.coin.parent_coin_info))
                .map(|spend| spend.coin.coin_id()),
        );
    }

    Ok(coin_ids.into_iter().unique().collect())
}
