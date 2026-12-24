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
use tokio::sync::RwLock;

use crate::{
    Error, Result, Sage, check_separate_vault_keys, find_vault_key, parse_amount, parse_key,
    vault_finish_option,
};

use super::{
    vault_creation::{lowest_replacement_fee, pending_operation, replacement_fee},
    vault_operations::{
        DoneOperation, OperationRequest, PlannedOperation, ensure_not_changing, has_had,
        known_custody_keys, replace_signers, replaceable_config,
    },
};

/// Recovery keys that were only entered to start a recovery, by launcher.
pub type EnteredRecoveryKeys = HashMap<Bytes32, Vec<SecretKey>>;

impl From<DoneOperation> for VaultRecoveryResponse {
    fn from(done: DoneOperation) -> Self {
        Self {
            fee: Amount::u64(done.fee),
            payer: done.payer,
        }
    }
}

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

        let earlier_keys = known_custody_keys(&wallet.db).await?;
        let custody_keys = self.new_custody_keys(&req.custody_keys, &earlier_keys)?;
        let target = VaultConfig {
            custody: VaultSigners {
                members: custody_keys
                    .iter()
                    .map(|key| VaultMember::custody(key.public_key()))
                    .collect(),
                threshold: req.custody_threshold.try_into()?,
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
        let request = OperationRequest {
            payer: self
                .recovery_payer(req.payer, fee, req.fee_per_cost)
                .await?,
            fee,
            fee_per_cost: req.fee_per_cost,
            new_keys: custody_keys,
            auto_submit: req.auto_submit,
        };

        // Nothing can be submitted yet, but this has to be there by then. They're forgotten if it
        // doesn't get that far.
        if req.auto_submit {
            self.keep_entered_keys(launcher_id, entered_keys);
        }

        let done = self
            .do_vault_operation(&wallet, &status, &plan, request)
            .await?;

        Ok(done.into())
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
        ensure_not_stopping(&wallet.db).await?;

        let side = status.custody_side().ok_or(Error::UnknownVaultSetup)?;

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
            custody: side.signers.clone(),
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

        // Nodes may already have what finishes the recovery, which they only replace for more.
        // Stopping it is too important to insist on that if the user picked another fee.
        // One that was cancelled is still theirs to confirm.
        let lowest_fee = wallet
            .db
            .vault_operations()
            .await?
            .iter()
            .filter(|row| {
                row.operation.kind == VaultOperationKind::FinishRecovery
                    && row.is_ready
                    && row.confirmed_height.is_none()
                    && !row.is_failed
            })
            .map(|row| lowest_replacement_fee(row.operation.fee))
            .max()
            .unwrap_or(0);

        let request = OperationRequest {
            payer: req.payer,
            fee: replacement_fee(parse_amount(req.fee)?, req.fee_per_cost, lowest_fee),
            fee_per_cost: req.fee_per_cost,
            new_keys: if req.save_recovery_keys {
                recovery_keys
            } else {
                Vec::new()
            },
            auto_submit: req.auto_submit,
        };

        let done = self
            .do_vault_operation(&wallet, &status, &plan, request)
            .await?;

        Ok(done.into())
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
        let secret_keys = self.vault_secret_keys(&keys, &[&target.custody, &target.recovery])?;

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
            keys: self.vault_secret_keys(&keys, &[&target.custody])?,
            target,
            is_for_later: has_to_wait,
            expires_at: None,
        };

        let fee = parse_amount(req.fee)?;
        let request = OperationRequest {
            payer: self
                .recovery_payer(req.payer, fee, req.fee_per_cost)
                .await?,
            fee,
            fee_per_cost: req.fee_per_cost,
            new_keys: Vec::new(),
            auto_submit: req.auto_submit,
        };

        let done = self
            .do_vault_operation(&wallet, &status, &plan, request)
            .await?;

        Ok(done.into())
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

        let payers = self.vault_payers(self.open_vault_id()).await?;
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

    /// Whether an operation can't be signed again until the user enters the recovery keys, since Sage
    /// doesn't have them.
    pub(super) fn needs_recovery_keys(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
        row: &VaultOperationRow,
    ) -> Result<bool> {
        if row.operation.kind != VaultOperationKind::StartRecovery {
            return Ok(false);
        }

        let Some(config) = &status.config else {
            return Ok(true);
        };
        let keys = self.recovery_secret_keys(wallet, status)?;
        Ok(ensure_enough(&config.recovery, &keys).is_err())
    }

    fn keep_entered_keys(&self, launcher_id: Bytes32, keys: Vec<SecretKey>) {
        self.entered_recovery_keys
            .lock()
            .expect("entered recovery keys lock poisoned")
            .insert(launcher_id, keys);
    }

    /// Doesn't finish a recovery anymore if it turns out that Sage can stop it, which is safer than
    /// handing the vault to somebody else's keys. The user agreed to that when it wasn't possible.
    pub(crate) async fn reconsider_finishing(&mut self) -> Result<()> {
        if self.should_stop_instead().await? {
            self.cancel_vault_operation(CancelVaultOperation {
                fee: Amount::u64(0),
                fee_per_cost: None,
                auto_submit: true,
            })
            .await?;
        }

        Ok(())
    }

    /// Does the same once what the vault is doing is known, which could be after it was opened.
    pub(super) async fn reconsider_finishing_if_needed(sage: &RwLock<Self>) -> Result<()> {
        if sage.read().await.should_stop_instead().await? {
            sage.write().await.reconsider_finishing().await?;
        }

        Ok(())
    }

    /// Whether Sage is about to finish a recovery that it can stop.
    pub(super) async fn should_stop_instead(&self) -> Result<bool> {
        let Ok(wallet) = self.wallet() else {
            return Ok(false);
        };

        if wallet.kind.launcher_id().is_none()
            || !pending_operation(&wallet.db)
                .await
                .is_ok_and(|row| row.operation.kind == VaultOperationKind::FinishRecovery)
        {
            return Ok(false);
        }

        let (_, keys) = self.open_vault(&wallet)?;
        let status = wallet.vault_status().await?;
        Ok(finish_option(&status, &keys) == VaultFinishOption::StopInstead)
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

            let Some(key) = find_vault_key(&keys, public_key) else {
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
async fn ensure_not_stopping(db: &Database) -> Result<()> {
    match pending_operation(db).await {
        Ok(row) if row.operation.kind == VaultOperationKind::StopRecovery => {
            Err(Error::VaultAlreadyChanging)
        }
        Ok(_) | Err(Error::VaultNotPending) => Ok(()),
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
            } else if is_in(&config.custody) {
                Err(Error::CustodyKeyForRecovery)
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
