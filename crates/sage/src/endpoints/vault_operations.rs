//! Changing who controls the open vault, and how that's going.

use std::sync::{Arc, Weak};

use chia_wallet_sdk::{driver::VaultVersion, prelude::*};
use itertools::Itertools;
use sage_api::{
    Amount, ChangeVaultKeys, ChangeVaultKeysResponse, NewVaultKey, RaiseVaultOperationFee,
    RaiseVaultOperationFeeResponse, VaultOperationInfo, VaultOperationState, VaultPayer,
};
use sage_config::VaultKey;
use sage_database::{
    Database, VaultConfig, VaultConfigSource, VaultHistory, VaultLayout, VaultMember,
    VaultOperation, VaultOperationKind, VaultOperationRow, VaultRecoveryOrigin, VaultRecoveryRow,
    VaultSigners,
};
use sage_wallet::{
    KeychainVaultSigner, PendingVaultSpend, VAULT_FINAL_BLOCKS, VaultAction, VaultCheck,
    VaultMarker, VaultOperationStep, VaultPayment, VaultRecoveryFirstSpend, VaultRecoveryStart,
    VaultReplacement, VaultSafetyError, VaultStatus, Wallet, WalletError, do_peers_agree,
    insert_vault_layout, is_finally_spent, is_fully_signed, missing_vault_markers,
    sign_vault_spends, vault_hashes, vault_layout_hashes, vault_operation_step,
    vault_transaction_coin_ids, vault_transaction_hash,
};
use tokio::{
    sync::RwLock,
    time::{Duration, sleep},
};
use tracing::{info, warn};

use crate::{
    Error, Result, Sage, build_with_fee, check_separate_vault_keys, parse_amount, unix_time,
    vault_bls_keys, vault_setup,
};

use super::vault_creation::{
    CreatedKey, MAX_PAYMENT_ATTEMPTS, check_recovery_wait, lowest_replacement_fee,
    pending_operation, replacement_fee,
};

/// How often to check whether something has to be signed again.
const SIGN_INTERVAL: Duration = Duration::from_secs(3);

/// The same, for the simulator.
const TEST_SIGN_INTERVAL: Duration = Duration::from_millis(100);

/// Something that's done to the open vault, apart from the coins that pay for it.
pub(super) struct PlannedOperation {
    pub(super) kind: VaultOperationKind,
    /// How the vault is set up afterwards, or once a recovery that it starts is finished.
    pub(super) target: VaultConfig,
    /// The keys that sign for the vault, before and after.
    pub(super) keys: Vec<SecretKey>,
    /// The markers that it leaves.
    pub(super) markers: Vec<VaultMarker>,
    /// Whether it can't be submitted yet, such as before a recovery's wait is over.
    pub(super) is_for_later: bool,
    /// When it expires, unless that's up to the wallet.
    pub(super) expires_at: Option<u64>,
}

/// Who pays for an operation, and how much.
pub(super) struct OperationPayment<'a> {
    /// The wallet that pays, unless the vault does.
    pub(super) payer: Option<&'a Wallet>,
    pub(super) fee: u64,
    pub(super) fee_per_cost: Option<f64>,
    /// The coins that have to be spent.
    pub(super) coin_ids: Vec<Bytes32>,
}

/// The transaction for an operation, before it's signed.
pub(crate) struct MadeVaultOperation {
    pub(crate) coin_spends: Vec<CoinSpend>,
    /// The coins of the paying wallet, unless the vault pays.
    payment_coin_ids: Vec<Bytes32>,
    /// Finishing a recovery only expires if somebody pays or signs for it.
    expires_at: Option<u64>,
    /// What the vault is afterwards.
    pub(super) layout: VaultLayout,
}

impl Sage {
    pub async fn change_vault_keys(
        &mut self,
        req: ChangeVaultKeys,
    ) -> Result<ChangeVaultKeysResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        let _guard = wallet.lock_spends().await;
        let status = wallet.vault_status().await?;
        let config = replaceable_config(&status)?;
        ensure_not_changing(&wallet.db).await?;

        if let Some(wait) = req.recovery_wait {
            check_recovery_wait(wait)?;
        }

        let recovery_keys = req
            .recovery_keys
            .as_deref()
            .map(|keys| self.parse_recovery_keys(keys))
            .transpose()?;
        let mut everyday_keys = req
            .everyday_keys
            .as_deref()
            .map(|keys| self.new_everyday_keys(keys))
            .transpose()?;

        let mut target = VaultConfig {
            everyday: replace_signers(
                Some(&config.everyday),
                everyday_keys.as_deref(),
                req.everyday_threshold,
                VaultMember::everyday,
            )?,
            recovery: replace_signers(
                Some(&config.recovery),
                recovery_keys.as_deref(),
                req.recovery_threshold,
                VaultMember::recovery,
            )?,
            wait: req.recovery_wait.unwrap_or(config.wait),
            version: VaultVersion::ForceSingletonRecreation,
        };

        if target == *config {
            return Err(Error::VaultUnchanged);
        }

        let replaces_everyday_key = has_had(&status, &target)?;

        if replaces_everyday_key {
            // Choosing a key for the user is only reasonable if they didn't choose any themselves,
            // and there's nobody else who would have to agree to it.
            if everyday_keys.is_some() || config.everyday.members.len() != 1 {
                return Err(Error::EarlierVaultKeys);
            }

            let new_keys = self.new_everyday_keys(&[NewVaultKey::New])?;
            target.everyday = replace_signers(
                Some(&config.everyday),
                Some(&new_keys),
                None,
                VaultMember::everyday,
            )?;
            everyday_keys = Some(new_keys);
        }

        check_separate_vault_keys(&target)?;

        let everyday_keys = everyday_keys.unwrap_or_default();
        let recovery_keys = recovery_keys.unwrap_or_default();

        let plan = PlannedOperation {
            kind: VaultOperationKind::ChangeKeys,
            keys: self
                .vault_secret_keys(&keys, &[&config.everyday, &target.everyday])?
                .into_iter()
                .chain(everyday_keys.iter().map(|key| key.secret_key.clone()))
                .collect(),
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

        let made = self
            .make_vault_operation(
                &wallet,
                &status,
                &plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee: parse_amount(req.fee)?,
                    fee_per_cost: req.fee_per_cost,
                    coin_ids: Vec::new(),
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&made.coin_spends)?;

        let response = ChangeVaultKeysResponse {
            fee: Amount::u64(fee),
            payer: payer_info,
            replaces_everyday_key,
        };

        if !req.auto_submit {
            return Ok(response);
        }

        let spend_bundle = self
            .sign_vault_operation(&wallet, &status, &plan, payer.as_deref(), &made)
            .await?;

        let mut new_keys = everyday_keys;

        if req.save_recovery_keys {
            new_keys.extend(recovery_keys);
        }

        // Once it's submitted, the new keys could be the only ones that control the vault.
        self.save_vault_keys(&new_keys)?;
        self.add_vault_keys(wallet.fingerprint, new_keys.iter().map(|key| key.key));
        self.save_config()?;

        self.insert_vault_operation(&wallet, &plan, payer.as_deref(), &made, spend_bundle, fee)
            .await?;

        // The open wallet has to know the new keys. The transaction is submitted from here on.
        self.switch_wallet().await?;

        Ok(response)
    }

    /// The wallet with this fingerprint, if there is one, which pays for something.
    pub(super) async fn operation_payer(
        &self,
        fingerprint: Option<u32>,
    ) -> Result<(Option<Arc<Wallet>>, Option<VaultPayer>)> {
        let Some(fingerprint) = fingerprint else {
            return Ok((None, None));
        };

        let payer = self.vault_payer(fingerprint).await?;
        let info = self
            .vault_payers()
            .await?
            .into_iter()
            .find(|payer| payer.fingerprint == fingerprint);

        Ok((Some(payer), info))
    }

    /// The markers that these recovery keys don't have yet. The secrets are of any of them that Sage
    /// has right now, even if they aren't kept, since the signature is all that's needed later.
    pub(super) async fn recovery_markers(
        &self,
        db: &Database,
        launcher_id: Bytes32,
        recovery: &VaultSigners,
        secret_keys: impl Iterator<Item = &SecretKey> + Send,
    ) -> Result<Vec<VaultMarker>> {
        let genesis_challenge = self.network().genesis_challenge;
        let mut markers = missing_vault_markers(db, launcher_id, recovery.bls_keys()).await?;

        for secret_key in secret_keys {
            let public_key = secret_key.public_key();

            if recovery.bls_keys().any(|key| key == public_key)
                && db
                    .vault_marker(public_key)
                    .await?
                    .is_none_or(|row| row.signature.is_none() && row.coin_id.is_none())
            {
                markers.push(VaultMarker::sign(
                    secret_key,
                    genesis_challenge,
                    launcher_id,
                ));
            }
        }

        Ok(markers)
    }

    /// Signs an operation other than the vault's creation again, with a higher fee.
    pub(super) async fn raise_vault_change_fee(
        &self,
        wallet: &Wallet,
        row: &VaultOperationRow,
        req: RaiseVaultOperationFee,
    ) -> Result<RaiseVaultOperationFeeResponse> {
        let fee = self
            .remake_vault_operation(
                wallet,
                row,
                parse_amount(req.fee)?,
                req.fee_per_cost,
                Some(row.operation.fee),
                req.auto_submit,
            )
            .await?;

        Ok(RaiseVaultOperationFeeResponse {
            fee: Amount::u64(fee),
        })
    }

    /// Signs whatever is being done to the open vault again if what was signed last can't be
    /// confirmed anymore, since the vault was used for something else first or it took too long.
    pub async fn continue_vault_operation(&self) -> Result<()> {
        let Ok(wallet) = self.wallet() else {
            return Ok(());
        };
        let Some(launcher_id) = wallet.kind.launcher_id() else {
            return Ok(());
        };
        let Ok(row) = pending_operation(&wallet.db).await else {
            return Ok(());
        };

        if row.operation.kind == VaultOperationKind::Create {
            return Ok(());
        }

        let Some((peak_height, _)) = self.peer_state.lock().await.peak() else {
            return Ok(());
        };
        let status = wallet.vault_status().await?;
        let step =
            vault_operation_step(launcher_id, &row, &status.history, peak_height, unix_time());

        if step != VaultOperationStep::Sign {
            return Ok(());
        }

        let has_to_wait = match row.operation.kind {
            // Anything else that's still pending would only make it invalid again.
            VaultOperationKind::ChangeKeys => wallet.db.is_vault_transaction_pending().await?,
            // It would only expire again.
            VaultOperationKind::FinishRecovery => {
                status.is_wait_over(wallet.db.chain_timestamp().await?) == Some(false)
            }
            VaultOperationKind::StartRecovery => !self.has_recovery_keys(&wallet, &status)?,
            VaultOperationKind::Create | VaultOperationKind::StopRecovery => false,
        };

        if has_to_wait {
            return Ok(());
        }

        info!("Signing what's being done to vault {launcher_id} again");

        let result = self
            .remake_vault_operation(&wallet, &row, row.operation.fee, None, None, true)
            .await;

        if let Err(error) = result {
            let mut tx = wallet.db.tx().await?;
            tx.set_vault_operation_progress(row.id, None, false, Some(&error.to_string()))
                .await?;
            tx.commit().await?;
            return Err(error);
        }

        Ok(())
    }

    /// Makes another transaction for the same operation, and returns its fee. If it's supposed to
    /// replace one that nodes may already have, it has to spend the same coins and pay more. That's
    /// taken care of if the fee goes by the cost.
    async fn remake_vault_operation(
        &self,
        wallet: &Wallet,
        row: &VaultOperationRow,
        fee: u64,
        fee_per_cost: Option<f64>,
        replaced_fee: Option<u64>,
        is_saved: bool,
    ) -> Result<u64> {
        let _guard = wallet.lock_spends().await;
        let (launcher_id, keys) = self.open_vault(wallet)?;
        let status = wallet.vault_status().await?;

        // If somebody changed the vault in the meantime, this would undo that.
        let signed_for =
            PendingVaultSpend::find(launcher_id, &row.operation.spend_bundle.coin_spends)
                .map(|spend| spend.inner_puzzle_hash);
        let current = status
            .history
            .current()
            .and_then(|current| current.inner_puzzle_hash);

        if signed_for.is_none() || signed_for != current {
            return Err(Error::VaultChangedMeanwhile);
        }

        let target = match wallet
            .db
            .vault_layout(row.operation.inner_puzzle_hash)
            .await?
        {
            Some(VaultLayout::Active(target)) => target,
            Some(VaultLayout::Recovering(recovery)) => recovery.target,
            None => return Err(Error::UnknownVaultSetup),
        };

        let secret_keys = match row.operation.kind {
            VaultOperationKind::StartRecovery => self.recovery_secret_keys(wallet, &status)?,
            VaultOperationKind::FinishRecovery => {
                self.vault_secret_keys(&keys, &[&target.everyday])?
            }
            VaultOperationKind::Create
            | VaultOperationKind::ChangeKeys
            | VaultOperationKind::StopRecovery => {
                let side = status.everyday_side().ok_or(Error::UnknownVaultSetup)?;
                self.vault_secret_keys(&keys, &[&side.signers, &target.everyday])?
            }
        };
        let plan = PlannedOperation {
            kind: row.operation.kind,
            markers: self
                .recovery_markers(
                    &wallet.db,
                    launcher_id,
                    &target.recovery,
                    secret_keys.iter(),
                )
                .await?,
            keys: secret_keys,
            target,
            is_for_later: false,
            // Nodes don't replace a transaction with one that expires at another time.
            expires_at: row
                .operation
                .expiration_timestamp
                .filter(|&expires_at| replaced_fee.is_some() && expires_at > unix_time()),
        };

        let payer = match row.operation.payer {
            Some(fingerprint) => Some(self.vault_payer(fingerprint).await?),
            None => None,
        };
        let _payer_guard = match &payer {
            Some(payer) => Some(payer.lock_spends().await),
            None => None,
        };

        let coin_ids = match &payer {
            Some(payer) => payer.db.held_coin_ids(launcher_id).await?,
            None if replaced_fee.is_some() => {
                vault_transaction_coin_ids(launcher_id, &row.operation.spend_bundle.coin_spends)?
            }
            None => Vec::new(),
        };

        let lowest_fee = replaced_fee.map_or(0, lowest_replacement_fee);

        let made = self
            .make_vault_operation(
                wallet,
                &status,
                &plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee: replacement_fee(fee, fee_per_cost, lowest_fee),
                    fee_per_cost,
                    coin_ids,
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&made.coin_spends)?;

        if fee < lowest_fee {
            return Err(Error::VaultFeeNotRaised(lowest_fee));
        }

        if is_saved {
            let spend_bundle = self
                .sign_vault_operation(wallet, &status, &plan, payer.as_deref(), &made)
                .await?;

            hold_payment(launcher_id, payer.as_deref(), &made).await?;

            let mut tx = wallet.db.tx().await?;
            tx.update_vault_operation(row.id, &spend_bundle, fee, made.expires_at)
                .await?;
            tx.commit().await?;
        }

        Ok(fee)
    }

    /// Makes the transaction for an operation. If another wallet pays, it may not have been synced
    /// for a while, so its coins are looked up, and replaced if they've been spent.
    pub(super) async fn make_vault_operation(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
        plan: &PlannedOperation,
        payment: OperationPayment<'_>,
    ) -> Result<MadeVaultOperation> {
        let OperationPayment {
            payer,
            fee,
            fee_per_cost,
            mut coin_ids,
        } = payment;
        let mut excluded_coin_ids = Vec::new();

        for _ in 0..MAX_PAYMENT_ATTEMPTS {
            let made = build_with_fee!(self, fee, fee_per_cost, |fee| build_vault_operation(
                wallet,
                status,
                plan,
                payer,
                fee,
                &coin_ids,
                &excluded_coin_ids,
            )
            .await?);

            if made.payment_coin_ids.is_empty() {
                return Ok(made);
            }

            let spent = self.spent_payments(&made.payment_coin_ids).await?;

            if spent.is_empty() {
                return Ok(made);
            }

            coin_ids.retain(|coin_id| !spent.contains(coin_id));
            excluded_coin_ids.extend(spent);
        }

        Err(Error::StaleVaultPayer)
    }

    /// Signs for the vault once its part has been checked, and then for the paying wallet.
    pub(super) async fn sign_vault_operation(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
        plan: &PlannedOperation,
        payer: Option<&Wallet>,
        made: &MadeVaultOperation,
    ) -> Result<SpendBundle> {
        let agg_sig_constants = AggSigConstants::new(self.network().agg_sig_me());
        let public_keys = plan.keys.iter().map(SecretKey::public_key).collect_vec();

        let checked = VaultCheck {
            launcher_id: wallet.launcher_id()?,
            status,
            keys: &public_keys,
            agg_sig_constants: &agg_sig_constants,
            action: match (plan.kind, &made.layout) {
                (VaultOperationKind::ChangeKeys, VaultLayout::Active(target)) => {
                    VaultAction::ChangeKeys { target }
                }
                (VaultOperationKind::StopRecovery, VaultLayout::Active(target)) => {
                    VaultAction::StopRecovery { target }
                }
                (VaultOperationKind::StartRecovery, VaultLayout::Recovering(recovery)) => {
                    VaultAction::StartRecovery { recovery }
                }
                (VaultOperationKind::FinishRecovery, VaultLayout::Active(target)) => {
                    VaultAction::FinishRecovery { target }
                }
                _ => return Err(Error::UnknownVaultSetup),
            },
        }
        .check(made.coin_spends.clone())?;

        let mut spend_bundle = sign_vault_spends(
            &KeychainVaultSigner::new(plan.keys.clone()),
            checked,
            vault_transaction_hash(&made.coin_spends),
            payer.is_some(),
        )
        .await?;

        if let Some(payer) = payer {
            spend_bundle = payer
                .sign_transaction(
                    spend_bundle,
                    &agg_sig_constants,
                    self.master_secret_key(payer)?,
                    true,
                )
                .await?;
        }

        if !is_fully_signed(
            &spend_bundle.coin_spends,
            &spend_bundle.aggregated_signature,
            &agg_sig_constants,
        )? {
            return Err(WalletError::UnknownPublicKey.into());
        }

        Ok(spend_bundle)
    }

    /// Saves an operation, which is submitted once the vault's wallet is open. If it's for later, the
    /// paying wallet can use its coins until then.
    pub(super) async fn insert_vault_operation(
        &self,
        wallet: &Wallet,
        plan: &PlannedOperation,
        payer: Option<&Wallet>,
        made: &MadeVaultOperation,
        spend_bundle: SpendBundle,
        fee: u64,
    ) -> Result<()> {
        // If the rest isn't saved, these are released the next time that the paying wallet is
        // opened.
        if !plan.is_for_later {
            hold_payment(wallet.launcher_id()?, payer, made).await?;
        }

        let mut tx = wallet.db.tx().await?;
        let earlier = tx.vault_operations().await?;

        let inner_puzzle_hash =
            insert_vault_layout(&mut tx, &made.layout, VaultConfigSource::Sage).await?;

        // It doesn't come as a surprise once it's found on chain.
        if plan.kind == VaultOperationKind::StartRecovery {
            let hashes = vault_layout_hashes(&made.layout).map_err(WalletError::from)?;

            tx.upsert_vault_recovery(VaultRecoveryRow {
                inner_puzzle_hash,
                everyday_hash: hashes.everyday_hash.into(),
                finish_hash: hashes.recovery_hash.into(),
                origin: VaultRecoveryOrigin::Sage,
            })
            .await?;
        }

        for marker in &plan.markers {
            tx.insert_vault_marker(marker.recovery_key, &marker.signature)
                .await?;
        }

        tx.insert_vault_operation(&VaultOperation {
            kind: plan.kind,
            inner_puzzle_hash,
            spend_bundle,
            payer: payer.map(|payer| payer.fingerprint),
            fee,
            expiration_timestamp: made.expires_at,
        })
        .await?;

        // It takes the place of whatever was cancelled or didn't work out before.
        for row in earlier {
            if row.confirmed_height.is_none() && row.operation.kind != VaultOperationKind::Create {
                tx.delete_vault_operation(row.id).await?;
            }
        }

        tx.commit().await?;

        Ok(())
    }

    /// The latest thing that Sage is doing to the open vault itself, unless that's final.
    pub(super) async fn vault_operation_info(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
        keys: &[VaultKey],
    ) -> Result<Option<VaultOperationInfo>> {
        let db = &wallet.db;
        let launcher_id = wallet.launcher_id()?;
        let Some(row) = db.vault_operations().await?.pop() else {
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
        } else if row.is_cancelled {
            VaultOperationState::Cancelling
        } else {
            let is_waiting = match row.operation.kind {
                VaultOperationKind::ChangeKeys => db.is_vault_transaction_pending().await?,
                VaultOperationKind::FinishRecovery => {
                    status.is_wait_over(db.chain_timestamp().await?) == Some(false)
                }
                _ => false,
            };
            let needs_key = row.operation.kind == VaultOperationKind::StartRecovery
                && !self.has_recovery_keys(wallet, status)?
                && peak.is_some_and(|(peak, _)| {
                    vault_operation_step(launcher_id, &row, &status.history, peak, unix_time())
                        == VaultOperationStep::Sign
                });

            if needs_key {
                VaultOperationState::NeedsKey
            } else if is_waiting {
                VaultOperationState::Waiting
            } else {
                VaultOperationState::Pending
            }
        };

        let target = if row.operation.kind == VaultOperationKind::Create {
            None
        } else {
            match db.vault_layout(row.operation.inner_puzzle_hash).await? {
                Some(VaultLayout::Active(target)) => Some(vault_setup(&target, keys)?),
                Some(VaultLayout::Recovering(recovery)) => {
                    Some(vault_setup(&recovery.target, keys)?)
                }
                None => None,
            }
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
            target,
            fee: Amount::u64(row.operation.fee),
            payer: row.operation.payer,
            confirmations,
            required_confirmations: VAULT_FINAL_BLOCKS,
            error: row.error,
        }))
    }

    /// The keys that Sage has for the open vault, but that the vault has no use for anymore. Until
    /// that's final, there are none.
    pub(super) async fn former_vault_keys(
        &self,
        db: &Database,
        status: &VaultStatus,
        keys: &[VaultKey],
    ) -> Result<Vec<u32>> {
        let is_known = status.layout.is_some() && status.config.is_some();

        if !is_known
            || db
                .vault_operations()
                .await?
                .iter()
                .any(|row| !row.is_failed)
        {
            return Ok(Vec::new());
        }

        let current = status
            .history
            .current()
            .and_then(|current| current.inner_puzzle_hash);
        let replaced_height = status
            .history
            .coins
            .iter()
            .rfind(|coin| coin.inner_puzzle_hash != current)
            .and_then(|coin| coin.spent_height);
        let peak = self.peer_state.lock().await.peak();

        let is_final = replaced_height
            .zip(peak)
            .is_some_and(|(height, (peak, _))| peak >= height.saturating_add(VAULT_FINAL_BLOCKS));

        if !is_final {
            return Ok(Vec::new());
        }

        let used = vault_bls_keys(status.config.as_ref(), status.layout.as_ref());

        // A key that's derived from a wallet's doesn't take up any space of its own.
        let former_keys = keys
            .iter()
            .filter(|key| key.derivation_index.is_none())
            .filter(|key| {
                !used
                    .iter()
                    .any(|used| used.to_bytes() == key.public_key.to_bytes())
            })
            .map(|key| key.fingerprint)
            .collect_vec();

        // The user is about to delete them, so one peer's word isn't enough.
        if former_keys.is_empty() || !self.is_vault_change_final(&status.history).await {
            return Ok(Vec::new());
        }

        Ok(former_keys)
    }

    /// Whether every peer that answers has the vault's newest coin, and agrees that what the vault
    /// was before is long gone.
    async fn is_vault_change_final(&self, history: &VaultHistory) -> bool {
        let Some(current) = history.current() else {
            return false;
        };
        let Some(replaced) = history
            .coins
            .iter()
            .rfind(|coin| coin.inner_puzzle_hash != current.inner_puzzle_hash)
        else {
            return false;
        };
        let ids = [replaced.coin.coin_id(), current.coin.coin_id()];
        let genesis_challenge = self.network().genesis_challenge;
        let peers = self.peer_state.lock().await.peers_with_heights();

        do_peers_agree(&peers, |peer, peak_height| async move {
            let coins = peer.fetch_coins(ids.to_vec(), genesis_challenge).await?;
            let coin = |id| {
                coins
                    .iter()
                    .find(|state| state.coin.coin_id() == id)
                    .copied()
            };

            Ok(is_finally_spent(coin(ids[0]), peak_height)
                && coin(ids[1]).is_some_and(|state| {
                    state.created_height.is_some() && state.spent_height.is_none()
                }))
        })
        .await
    }
}

/// Keeps going with whatever is being done to the open vault, for as long as Sage is there. Signing
/// needs the keychain, so syncing the wallet can't do this by itself.
pub async fn run_vault_operations(sage: Weak<RwLock<Sage>>) {
    let mut last_error = None;

    while let Some(sage) = Weak::upgrade(&sage) {
        let interval = {
            let sage = sage.read().await;

            // The same thing usually keeps going wrong.
            let error = async {
                sage.sign_missing_markers().await?;
                sage.forget_entered_keys().await?;
                sage.continue_vault_operation().await
            }
            .await
            .err()
            .map(|error| error.to_string());

            if let Some(error) = &error
                && last_error.as_ref() != Some(error)
            {
                warn!("Failed to continue what's being done to the vault: {error}");
            }

            last_error = error;

            if sage.test {
                TEST_SIGN_INTERVAL
            } else {
                SIGN_INTERVAL
            }
        };

        drop::<Arc<_>>(sage);
        sleep(interval).await;
    }
}

async fn build_vault_operation(
    wallet: &Wallet,
    status: &VaultStatus,
    plan: &PlannedOperation,
    payer: Option<&Wallet>,
    fee: u64,
    coin_ids: &[Bytes32],
    excluded_coin_ids: &[Bytes32],
) -> Result<MadeVaultOperation> {
    let expires_at = plan
        .expires_at
        .or(wallet.transaction_expires_at()?)
        .ok_or(WalletError::from(VaultSafetyError::NoExpiration))?;
    let vault_coin_id = status
        .history
        .current()
        .ok_or(WalletError::from(VaultSafetyError::NotSynced))?
        .coin
        .coin_id();
    let public_keys = plan.keys.iter().map(SecretKey::public_key).collect_vec();

    // The vault's own first spend leaves them otherwise. Starting a recovery doesn't have one, so
    // they have to wait if nobody pays for it.
    let is_recovery = matches!(
        plan.kind,
        VaultOperationKind::StartRecovery | VaultOperationKind::FinishRecovery
    );
    let (payer_markers, vault_markers) = if is_recovery && payer.is_some() && fee > 0 {
        (plan.markers.as_slice(), [].as_slice())
    } else {
        ([].as_slice(), plan.markers.as_slice())
    };

    let mut ctx = SpendContext::new();

    let payment_coin_ids = match payer {
        Some(payer) => {
            payer
                .pay_for_vault(
                    &mut ctx,
                    VaultPayment {
                        vault_coin_id,
                        fee,
                        expires_at: Some(expires_at),
                        coin_ids,
                        excluded_coin_ids,
                        markers: payer_markers,
                    },
                )
                .await?
        }
        // The recovery side can't spend anything that the vault has.
        None if is_recovery && fee > 0 => return Err(Error::NoVaultPayer),
        None => Vec::new(),
    };

    let mut does_expire = true;

    let layout = match plan.kind {
        VaultOperationKind::Create => return Err(Error::VaultNotPending),
        VaultOperationKind::ChangeKeys | VaultOperationKind::StopRecovery => {
            let (vault_fee, vault_coin_ids) = if payer.is_some() {
                (0, [].as_slice())
            } else {
                (fee, coin_ids)
            };

            wallet
                .replace_vault_keys(
                    &mut ctx,
                    status,
                    VaultReplacement {
                        target: &plan.target,
                        keys: &public_keys,
                        markers: vault_markers,
                        expires_at,
                    },
                    vault_fee,
                    vault_coin_ids,
                )
                .await?;
            VaultLayout::Active(plan.target.clone())
        }
        VaultOperationKind::StartRecovery => {
            let start = VaultRecoveryStart {
                target: &plan.target,
                keys: &public_keys,
                expires_at,
            };
            let recovery = wallet.start_vault_recovery(&mut ctx, status, start)?;
            VaultLayout::Recovering(Box::new(recovery))
        }
        VaultOperationKind::FinishRecovery => {
            let first_spend = plan.target.everyday.can_sign_with(&public_keys).then_some(
                VaultRecoveryFirstSpend {
                    keys: &public_keys,
                    markers: vault_markers,
                    expires_at,
                },
            );
            does_expire = first_spend.is_some() || !payment_coin_ids.is_empty();
            wallet.finish_vault_recovery(&mut ctx, status, first_spend)?;
            VaultLayout::Active(plan.target.clone())
        }
    };

    Ok(MadeVaultOperation {
        coin_spends: ctx.take(),
        payment_coin_ids,
        expires_at: does_expire.then_some(expires_at),
        layout,
    })
}

/// Keeps the coins that pay for an operation from being used for anything else.
async fn hold_payment(
    launcher_id: Bytes32,
    payer: Option<&Wallet>,
    made: &MadeVaultOperation,
) -> Result<()> {
    if let Some(payer) = payer {
        let mut tx = payer.db.tx().await?;
        tx.hold_coins(launcher_id, &made.payment_coin_ids).await?;
        tx.commit().await?;
    }

    Ok(())
}

/// Only one thing can be done to a vault at a time.
pub(super) async fn ensure_not_changing(db: &Database) -> Result<()> {
    match pending_operation(db).await {
        Ok(_) => Err(Error::VaultAlreadyChanging),
        Err(Error::VaultNotPending) => Ok(()),
        Err(error) => Err(error),
    }
}

/// How the vault is set up, if its everyday keys can change that now.
pub(super) fn replaceable_config(status: &VaultStatus) -> Result<&VaultConfig> {
    if status.history.current().is_none() {
        return Err(WalletError::from(VaultSafetyError::NotSynced).into());
    }

    if status.recovery.is_some() {
        return Err(WalletError::from(VaultSafetyError::Recovering).into());
    }

    match &status.layout {
        Some(VaultLayout::Active(config)) => Ok(config),
        _ => Err(Error::UnknownVaultSetup),
    }
}

/// Whether the vault was set up exactly like this at any point.
pub(super) fn has_had(status: &VaultStatus, config: &VaultConfig) -> Result<bool> {
    let hashes = vault_hashes(config).map_err(WalletError::from)?;
    Ok(status.history.has_had(hashes.inner_puzzle_hash.into()))
}

/// One side of a vault with other keys, or how many of them have to sign. The keys have to be given if
/// the current ones aren't known.
pub(super) fn replace_signers(
    current: Option<&VaultSigners>,
    keys: Option<&[CreatedKey]>,
    threshold: Option<u32>,
    member: fn(PublicKey) -> VaultMember,
) -> Result<VaultSigners> {
    let threshold = threshold.map(usize::try_from).transpose()?;

    if let Some(keys) = keys {
        return Ok(VaultSigners {
            members: keys.iter().map(|key| member(key.public_key())).collect(),
            threshold: threshold.unwrap_or(1),
        });
    }

    let current = current.ok_or(Error::UnknownVaultSetup)?;

    Ok(VaultSigners {
        members: current.members.clone(),
        threshold: threshold.unwrap_or(current.threshold),
    })
}
