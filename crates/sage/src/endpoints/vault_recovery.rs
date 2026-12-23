//! Recovering the open vault with its recovery keys, and stopping somebody else from doing that.

use std::collections::HashMap;

use chia_wallet_sdk::{driver::VaultVersion, prelude::*};
use itertools::Itertools;
use sage_api::{
    AcknowledgeVaultRecovery, AcknowledgeVaultRecoveryResponse, Amount, CancelVaultOperation,
    ContinueVaultRecovery, ContinueVaultRecoveryResponse, FinishVaultRecovery,
    FinishVaultRecoveryResponse, StartVaultRecovery, StartVaultRecoveryResponse, StopVaultRecovery,
    StopVaultRecoveryResponse, VaultFinishOption, VaultRecoveryResponse,
};
use sage_config::VaultKey;
use sage_database::{
    Database, VaultConfig, VaultLayout, VaultMember, VaultOperationKind, VaultOperationRow,
    VaultSigners,
};
use sage_wallet::{VaultMarker, VaultSafetyError, VaultStatus, Wallet, WalletError};

use crate::{
    Error, Result, Sage, check_separate_vault_keys, parse_amount, parse_key, vault_finish_option,
};

use super::{
    vault_creation::{lowest_replacement_fee, pending_operation, replacement_fee},
    vault_operations::{
        OperationPayment, PlannedOperation, ensure_not_changing, has_had, replace_signers,
        replaceable_config,
    },
};

/// Recovery keys that were only entered to start a recovery, by launcher.
pub type EnteredRecoveryKeys = HashMap<Bytes32, Vec<SecretKey>>;

impl Sage {
    pub async fn start_vault_recovery(
        &mut self,
        req: StartVaultRecovery,
    ) -> Result<StartVaultRecoveryResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        let _guard = wallet.lock_spends().await;
        let status = wallet.vault_status().await?;
        let config = replaceable_config(&status)?;
        ensure_not_changing(&wallet.db).await?;

        let entered_keys = req
            .recovery_keys
            .as_deref()
            .map(|keys| parse_entered_keys(config, keys))
            .transpose()?
            .unwrap_or_default();
        let recovery_keys = merge_keys(
            self.vault_secret_keys(&keys, &[&config.recovery])?,
            &entered_keys,
        );
        ensure_enough(&config.recovery, &recovery_keys)?;

        let everyday_keys = self.new_everyday_keys(&req.everyday_keys)?;
        let target = VaultConfig {
            everyday: VaultSigners {
                members: everyday_keys
                    .iter()
                    .map(|key| VaultMember::everyday(key.public_key()))
                    .collect(),
                threshold: req.everyday_threshold.try_into()?,
            },
            version: VaultVersion::ForceSingletonRecreation,
            ..config.clone()
        };
        check_separate_vault_keys(&target)?;

        if has_had(&status, &target)? {
            return Err(Error::EarlierVaultKeys);
        }

        let plan = PlannedOperation {
            kind: VaultOperationKind::StartRecovery,
            markers: self
                .recovery_markers(
                    &wallet.db,
                    launcher_id,
                    &target.recovery,
                    recovery_keys.iter(),
                )
                .await?,
            keys: recovery_keys,
            target,
            is_for_later: false,
            expires_at: None,
        };

        let fee = parse_amount(req.fee)?;
        let payer = self
            .recovery_payer(req.payer, fee, req.fee_per_cost)
            .await?;
        let (payer, payer_info) = self.operation_payer(payer).await?;
        let _payer_guard = match &payer {
            Some(payer) => Some(payer.lock_spends().await),
            None => None,
        };

        let made = self
            .make_vault_operation(
                &wallet,
                &status,
                &plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee,
                    fee_per_cost: req.fee_per_cost,
                    coin_ids: Vec::new(),
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&made.coin_spends)?;

        let response = VaultRecoveryResponse {
            fee: Amount::u64(fee),
            payer: payer_info,
        };

        if !req.auto_submit {
            return Ok(response);
        }

        let spend_bundle = self
            .sign_vault_operation(&wallet, &status, &plan, payer.as_deref(), &made)
            .await?;

        // Once it's submitted, the new keys are the only ones that will control the vault.
        self.save_vault_keys(&everyday_keys)?;
        self.add_vault_keys(wallet.fingerprint, everyday_keys.iter().map(|key| key.key));
        self.save_config()?;
        self.keep_entered_keys(launcher_id, entered_keys);

        self.insert_vault_operation(&wallet, &plan, payer.as_deref(), &made, spend_bundle, fee)
            .await?;

        // The open wallet has to know the new keys. The transaction is submitted from here on.
        self.switch_wallet().await?;

        Ok(response)
    }

    pub async fn continue_vault_recovery(
        &self,
        req: ContinueVaultRecovery,
    ) -> Result<ContinueVaultRecoveryResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        let status = wallet.vault_status().await?;
        let config = replaceable_config(&status)?;
        let row = pending_operation(&wallet.db).await?;

        if row.operation.kind != VaultOperationKind::StartRecovery {
            return Err(Error::VaultNotPending);
        }

        let entered_keys = parse_entered_keys(config, &req.recovery_keys)?;
        let recovery_keys = merge_keys(
            self.vault_secret_keys(&keys, &[&config.recovery])?,
            &entered_keys,
        );
        ensure_enough(&config.recovery, &recovery_keys)?;
        self.keep_entered_keys(launcher_id, entered_keys);

        Ok(ContinueVaultRecoveryResponse {})
    }

    pub async fn stop_vault_recovery(
        &mut self,
        req: StopVaultRecovery,
    ) -> Result<StopVaultRecoveryResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        let _guard = wallet.lock_spends().await;
        let status = wallet.vault_status().await?;
        ensure_recovering(&status)?;
        let replaced = replaced_operation(&wallet.db).await?;

        let side = status.everyday_side().ok_or(Error::UnknownVaultSetup)?;

        // Without knowing what the vault was before, it can't go back to that. But it can still get
        // another recovery key, which is what somebody else's recovery calls for anyway.
        let (recovery, wait) = match (&status.config, &status.layout) {
            (Some(config), _) => (Some(&config.recovery), config.wait),
            (None, Some(VaultLayout::Recovering(recovery))) => (None, recovery.wait),
            _ => return Err(Error::UnknownVaultSetup),
        };

        let recovery_keys = req
            .recovery_keys
            .as_deref()
            .map(|keys| self.parse_recovery_keys(keys))
            .transpose()?;

        let target = VaultConfig {
            everyday: side.signers.clone(),
            recovery: replace_signers(
                recovery,
                recovery_keys.as_deref(),
                req.recovery_threshold,
                VaultMember::recovery,
            )?,
            wait,
            version: VaultVersion::ForceSingletonRecreation,
        };

        // The vault was the way that it was before the recovery anyway, but anything older should
        // stay in the past.
        if recovery != Some(&target.recovery) {
            check_separate_vault_keys(&target)?;

            if has_had(&status, &target)? {
                return Err(Error::EarlierVaultKeys);
            }
        }

        let recovery_keys = recovery_keys.unwrap_or_default();
        let plan = PlannedOperation {
            kind: VaultOperationKind::StopRecovery,
            keys: self.vault_secret_keys(&keys, &[&side.signers])?,
            markers: self
                .recovery_markers(
                    &wallet.db,
                    launcher_id,
                    &target.recovery,
                    recovery_keys.iter().map(|key| &key.secret_key),
                )
                .await?,
            target,
            is_for_later: false,
            expires_at: None,
        };

        let (payer, payer_info) = self.operation_payer(req.payer).await?;
        let _payer_guard = match &payer {
            Some(payer) => Some(payer.lock_spends().await),
            None => None,
        };

        // Whatever the paying wallet still holds coins for spends the same coin of the vault, so it
        // can't happen anymore once the recovery is stopped.
        let coin_ids = match &payer {
            Some(payer) => payer.db.held_coin_ids(launcher_id).await?,
            None => Vec::new(),
        };

        // Nodes may already have what finishes the recovery, which they only replace for more.
        // Stopping it is too important to insist on that if the user picked another fee.
        let lowest_fee = replaced
            .filter(|row| row.operation.kind == VaultOperationKind::FinishRecovery)
            .map_or(0, |row| lowest_replacement_fee(row.operation.fee));

        let made = self
            .make_vault_operation(
                &wallet,
                &status,
                &plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee: replacement_fee(parse_amount(req.fee)?, req.fee_per_cost, lowest_fee),
                    fee_per_cost: req.fee_per_cost,
                    coin_ids,
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&made.coin_spends)?;

        let response = VaultRecoveryResponse {
            fee: Amount::u64(fee),
            payer: payer_info,
        };

        if !req.auto_submit {
            return Ok(response);
        }

        let spend_bundle = self
            .sign_vault_operation(&wallet, &status, &plan, payer.as_deref(), &made)
            .await?;

        if req.save_recovery_keys {
            self.save_vault_keys(&recovery_keys)?;
            self.add_vault_keys(wallet.fingerprint, recovery_keys.iter().map(|key| key.key));
            self.save_config()?;
        }

        self.insert_vault_operation(&wallet, &plan, payer.as_deref(), &made, spend_bundle, fee)
            .await?;
        self.switch_wallet().await?;

        Ok(response)
    }

    pub async fn finish_vault_recovery(
        &mut self,
        req: FinishVaultRecovery,
    ) -> Result<FinishVaultRecoveryResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        let _guard = wallet.lock_spends().await;
        let status = wallet.vault_status().await?;
        ensure_recovering(&status)?;
        ensure_not_changing(&wallet.db).await?;

        let option = finish_option(&status, &keys);

        match option {
            VaultFinishOption::Available => {}
            VaultFinishOption::StopInstead => return Err(Error::RecoveryHasToBeStopped),
            VaultFinishOption::Unknown => return Err(Error::UnknownRecovery),
            VaultFinishOption::SharedControl
            | VaultFinishOption::RecoverAgain
            | VaultFinishOption::UnknownKeys => {
                if !req.accept_unknown_keys
                    || (req.when_ready && option == VaultFinishOption::UnknownKeys)
                {
                    return Err(Error::UnknownKeysAfterRecovery);
                }
            }
        }

        let has_to_wait = status.is_wait_over(wallet.db.chain_timestamp().await?) == Some(false);

        if has_to_wait && !req.when_ready {
            return Err(Error::RecoveryWaitNotOver);
        }

        let Some(VaultLayout::Recovering(recovery)) = &status.layout else {
            return Err(Error::UnknownRecovery);
        };
        let target = recovery.target.clone();
        let secret_keys = self.vault_secret_keys(&keys, &[&target.everyday, &target.recovery])?;

        let plan = PlannedOperation {
            kind: VaultOperationKind::FinishRecovery,
            markers: self
                .recovery_markers(
                    &wallet.db,
                    launcher_id,
                    &target.recovery,
                    secret_keys.iter(),
                )
                .await?,
            keys: self.vault_secret_keys(&keys, &[&target.everyday])?,
            target,
            is_for_later: has_to_wait,
            expires_at: None,
        };

        let fee = parse_amount(req.fee)?;
        let payer = self
            .recovery_payer(req.payer, fee, req.fee_per_cost)
            .await?;
        let (payer, payer_info) = self.operation_payer(payer).await?;
        let _payer_guard = match &payer {
            Some(payer) => Some(payer.lock_spends().await),
            None => None,
        };

        let made = self
            .make_vault_operation(
                &wallet,
                &status,
                &plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee,
                    fee_per_cost: req.fee_per_cost,
                    coin_ids: Vec::new(),
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&made.coin_spends)?;

        let response = VaultRecoveryResponse {
            fee: Amount::u64(fee),
            payer: payer_info,
        };

        if req.auto_submit {
            let spend_bundle = self
                .sign_vault_operation(&wallet, &status, &plan, payer.as_deref(), &made)
                .await?;

            self.insert_vault_operation(&wallet, &plan, payer.as_deref(), &made, spend_bundle, fee)
                .await?;
        }

        Ok(response)
    }

    pub async fn acknowledge_vault_recovery(
        &self,
        _req: AcknowledgeVaultRecovery,
    ) -> Result<AcknowledgeVaultRecoveryResponse> {
        let wallet = self.wallet()?;
        self.open_vault(&wallet)?;
        let recovery = wallet
            .vault_status()
            .await?
            .recovery
            .ok_or(Error::VaultNotRecovering)?;

        wallet
            .db
            .acknowledge_vault_recovery(recovery.inner_puzzle_hash)
            .await?;

        Ok(AcknowledgeVaultRecoveryResponse {})
    }

    /// The wallet that pays for a step that the vault can't pay for itself, unless there's no fee.
    async fn recovery_payer(
        &self,
        payer: Option<u32>,
        fee: u64,
        fee_per_cost: Option<f64>,
    ) -> Result<Option<u32>> {
        if payer.is_some() || (fee == 0 && fee_per_cost.is_none()) {
            return Ok(payer);
        }

        let payers = self.vault_payers().await?;
        let richest = payers.first().ok_or(Error::NoVaultPayer)?;
        Ok(Some(richest.fingerprint))
    }

    /// Everything that can sign for the recovery side of the open vault, including what was entered.
    pub(super) fn recovery_secret_keys(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
    ) -> Result<Vec<SecretKey>> {
        let (launcher_id, keys) = self.open_vault(wallet)?;
        let config = status.config.as_ref().ok_or(Error::UnknownVaultSetup)?;
        let keys = self.vault_secret_keys(&keys, &[&config.recovery])?;

        let entered = self
            .entered_recovery_keys
            .lock()
            .expect("entered recovery keys lock poisoned")
            .get(&launcher_id)
            .cloned()
            .unwrap_or_default();

        Ok(merge_keys(keys, &entered))
    }

    pub(super) fn has_recovery_keys(&self, wallet: &Wallet, status: &VaultStatus) -> Result<bool> {
        let Some(config) = &status.config else {
            return Ok(false);
        };
        let keys = self.recovery_secret_keys(wallet, status)?;
        Ok(ensure_enough(&config.recovery, &keys).is_ok())
    }

    fn keep_entered_keys(&self, launcher_id: Bytes32, keys: Vec<SecretKey>) {
        self.entered_recovery_keys
            .lock()
            .expect("entered recovery keys lock poisoned")
            .insert(launcher_id, keys);
    }

    /// Doesn't finish a recovery anymore if it turns out that Sage can stop it, which is safer than
    /// handing the vault to somebody else's keys. The user agreed to that when it wasn't possible.
    pub(super) async fn reconsider_finishing(&mut self) -> Result<()> {
        let wallet = self.wallet()?;
        let (_, keys) = self.open_vault(&wallet)?;
        let status = wallet.vault_status().await?;
        let option = finish_option(&status, &keys);

        let is_finishing = pending_operation(&wallet.db)
            .await
            .is_ok_and(|row| row.operation.kind == VaultOperationKind::FinishRecovery);

        if is_finishing && option == VaultFinishOption::StopInstead {
            self.cancel_vault_operation(CancelVaultOperation {
                fee: Amount::u64(0),
                fee_per_cost: None,
                auto_submit: true,
            })
            .await?;
        }

        Ok(())
    }

    /// Forgets the recovery keys that were entered for any vault.
    pub(crate) fn forget_all_entered_keys(&self) {
        self.entered_recovery_keys
            .lock()
            .expect("entered recovery keys lock poisoned")
            .clear();
    }

    /// Forgets the recovery keys that were entered for the open vault, once nothing needs them.
    pub(super) async fn forget_entered_keys(&self) -> Result<()> {
        let Ok(wallet) = self.wallet() else {
            return Ok(());
        };
        let Some(launcher_id) = wallet.kind.launcher_id() else {
            return Ok(());
        };

        let is_needed = match pending_operation(&wallet.db).await {
            Ok(row) => row.operation.kind == VaultOperationKind::StartRecovery,
            Err(Error::VaultNotPending) => false,
            Err(error) => return Err(error),
        };

        if !is_needed {
            self.entered_recovery_keys
                .lock()
                .expect("entered recovery keys lock poisoned")
                .remove(&launcher_id);
        }

        Ok(())
    }

    /// Signs the markers of the open vault's recovery keys as soon as the keychain has them. They're
    /// left on chain by whatever the vault does next, even if the keys are gone by then.
    pub(super) async fn sign_missing_markers(&self) -> Result<()> {
        let Ok(wallet) = self.wallet() else {
            return Ok(());
        };
        let Ok((launcher_id, keys)) = self.open_vault(&wallet) else {
            return Ok(());
        };
        let status = wallet.vault_status().await?;
        let target = match &status.layout {
            Some(VaultLayout::Recovering(recovery)) => Some(&recovery.target.recovery),
            _ => None,
        };
        let sides = status
            .config
            .iter()
            .map(|config| &config.recovery)
            .chain(target)
            .collect_vec();

        for public_key in sides
            .iter()
            .flat_map(|side| side.bls_keys())
            .unique_by(PublicKey::to_bytes)
        {
            if wallet
                .db
                .vault_marker(public_key)
                .await?
                .is_some_and(|row| row.signature.is_some() || row.coin_id.is_some())
            {
                continue;
            }

            let Some(key) = keys
                .iter()
                .find(|key| key.public_key.to_bytes() == public_key.to_bytes())
            else {
                continue;
            };

            let secret_key = self.vault_secret_key(key)?;
            let marker =
                VaultMarker::sign(&secret_key, self.network().genesis_challenge, launcher_id);

            let mut tx = wallet.db.tx().await?;
            tx.insert_vault_marker(public_key, &marker.signature)
                .await?;
            tx.commit().await?;
        }

        Ok(())
    }
}

/// Stopping a recovery is urgent, so it takes the place of anything else that Sage was about to do.
/// None of that can be confirmed while the vault is being recovered, except for finishing it.
async fn replaced_operation(db: &Database) -> Result<Option<VaultOperationRow>> {
    match pending_operation(db).await {
        Ok(row) if row.operation.kind == VaultOperationKind::StopRecovery => {
            Err(Error::VaultAlreadyChanging)
        }
        Ok(row) => Ok(Some(row)),
        Err(Error::VaultNotPending) => Ok(None),
        Err(error) => Err(error),
    }
}

fn finish_option(status: &VaultStatus, keys: &[VaultKey]) -> VaultFinishOption {
    vault_finish_option(
        status.layout.as_ref(),
        status.config.as_ref(),
        status.recovery.map(|recovery| recovery.origin),
        keys,
    )
}

fn ensure_recovering(status: &VaultStatus) -> Result<()> {
    if status.history.current().is_none() {
        return Err(WalletError::from(VaultSafetyError::NotSynced).into());
    }

    if status.recovery.is_none() {
        return Err(Error::VaultNotRecovering);
    }

    Ok(())
}

/// Reads recovery keys that were entered, and makes sure that they're the vault's. The user finds out
/// about that before anything is paid.
fn parse_entered_keys(config: &VaultConfig, keys: &[String]) -> Result<Vec<SecretKey>> {
    keys.iter()
        .map(|key| {
            let key = parse_key(key.trim())?;
            let secret_key = key.master_sk.ok_or(Error::VaultKeyWithoutSecret)?;
            let is_in = |side: &VaultSigners| side.bls_keys().any(|other| other == key.master_pk);

            if is_in(&config.recovery) {
                Ok(secret_key)
            } else if is_in(&config.everyday) {
                Err(Error::EverydayKeyForRecovery)
            } else {
                Err(Error::NotRecoveryKey)
            }
        })
        .collect()
}

fn merge_keys(mut keys: Vec<SecretKey>, others: &[SecretKey]) -> Vec<SecretKey> {
    for key in others {
        if !keys
            .iter()
            .any(|existing| existing.public_key() == key.public_key())
        {
            keys.push(key.clone());
        }
    }

    keys
}

fn ensure_enough(recovery: &VaultSigners, keys: &[SecretKey]) -> Result<()> {
    let public_keys = keys.iter().map(SecretKey::public_key).collect_vec();

    if recovery.can_sign_with(&public_keys) {
        Ok(())
    } else {
        Err(Error::NotEnoughRecoveryKeys {
            needed: recovery.threshold,
            found: public_keys.len(),
        })
    }
}
