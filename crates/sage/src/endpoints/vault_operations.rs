//! Changing who controls the open vault, and how that's going.

use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

use chia_wallet_sdk::{driver::VaultVersion, prelude::*};
use itertools::Itertools;
use sage_api::{
    Amount, ChangeVaultKeys, ChangeVaultKeysResponse, NewVaultKey, RaiseVaultOperationFee,
    RaiseVaultOperationFeeResponse, VaultOperationInfo, VaultOperationState, VaultPayer,
};
use sage_config::VaultKey;
use sage_database::{
    Database, DatabaseTx, SignedVaultStop, VaultConfig, VaultConfigSource, VaultLayout,
    VaultMember, VaultOperation, VaultOperationKind, VaultOperationRow, VaultRecoveryOrigin,
    VaultRecoveryRow, VaultSigners,
};
use sage_wallet::{
    KeychainVaultSigner, PendingVaultSpend, VAULT_FINAL_BLOCKS, VaultAction, VaultCheck,
    VaultMarker, VaultOperationStep, VaultPayment, VaultRecoveryFirstSpend, VaultRecoveryStart,
    VaultReplacement, VaultSafetyError, VaultStatus, Wallet, WalletError, insert_vault_layout,
    is_fully_signed, is_vault_operation_waiting, missing_vault_markers, sign_vault_spends,
    vault_hashes, vault_layout_hashes, vault_operation_step, vault_transaction_coin_ids,
    vault_transaction_hash,
};
use tokio::{
    sync::RwLock,
    time::{Duration, Instant, sleep},
};
use tracing::{info, warn};

use crate::{
    Error, Result, Sage, build_with_fee, check_separate_vault_keys, find_vault_key, parse_amount,
    unix_time, vault_bls_keys, vault_setup,
};

use super::vault_creation::{
    CreatedKey, MAX_PAYMENT_ATTEMPTS, check_recovery_wait, pending_operation, vault_payer_balance,
    vault_payer_info,
};

/// How often to check whether something has to be signed again.
const SIGN_INTERVAL: Duration = Duration::from_secs(3);

/// The same, for the simulator.
const TEST_SIGN_INTERVAL: Duration = Duration::from_millis(100);

/// How often to check whether the open wallet can use the coins again that it held for vaults, which
/// takes opening their databases.
const RELEASE_INTERVAL: Duration = Duration::from_mins(1);

/// How long to wait after the first time that signing something again fails. This doubles each time.
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(30);

const LAST_RETRY_DELAY: Duration = Duration::from_secs(300);

/// The same, for the simulator.
const TEST_RETRY_DELAY: Duration = Duration::from_millis(500);

/// What decides whether an operation can be signed again. If any of it changes, that's worth trying
/// right away.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OperationAttempt {
    transaction_id: Bytes32,
    vault_coin_id: Option<Bytes32>,
    vault_keys: usize,
    needs_recovery_keys: bool,
    has_payer: bool,
}

/// When to look at an operation again that something is wrong with. Each time takes the keychain and
/// other wallets, and usually fails for the same reason.
#[derive(Debug, Default)]
pub struct OperationRetry {
    last: Option<(OperationAttempt, Instant, Duration)>,
}

impl OperationRetry {
    fn is_due(&self, attempt: &OperationAttempt, now: Instant) -> bool {
        self.last
            .as_ref()
            .is_none_or(|(last, at, delay)| last != attempt || now >= *at + *delay)
    }

    fn postpone(&mut self, attempt: OperationAttempt, now: Instant, first_delay: Duration) {
        let delay = match &self.last {
            Some((last, _, delay)) if *last == attempt => (*delay * 2).min(LAST_RETRY_DELAY),
            _ => first_delay,
        };
        self.last = Some((attempt, now, delay));
    }
}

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
    /// The transaction that this one replaces, if nodes may already have it.
    pub(super) replaced: &'a [CoinSpend],
    /// The coins that have to be spent.
    pub(super) coin_ids: Vec<Bytes32>,
}

/// How an operation is paid for, and whether it's meant to happen yet.
pub(super) struct OperationRequest {
    /// The fingerprint of the wallet that pays, unless the vault does.
    pub(super) payer: Option<u32>,
    pub(super) fee: u64,
    pub(super) fee_per_cost: Option<f64>,
    /// The keys that Sage has to keep for it.
    pub(super) new_keys: Vec<CreatedKey>,
    /// Whether it's signed and submitted, rather than only shown.
    pub(super) auto_submit: bool,
}

/// What an operation costs.
pub(super) struct DoneOperation {
    pub(super) fee: u64,
    pub(super) payer: Option<VaultPayer>,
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
        let earlier_keys = known_custody_keys(&wallet.db).await?;
        let mut custody_keys = req
            .custody_keys
            .as_deref()
            .map(|keys| self.new_custody_keys(keys, &earlier_keys))
            .transpose()?;

        let mut target = VaultConfig {
            custody: replace_signers(
                Some(&config.custody),
                custody_keys.as_deref(),
                req.custody_threshold,
                VaultMember::custody,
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

        let replaces_custody_key = has_had(&status, &target)?;

        if replaces_custody_key {
            // Choosing a key for the user is only reasonable if they didn't choose any themselves,
            // and there's nobody else who would have to agree to it.
            if custody_keys.is_some() || config.custody.members.len() != 1 {
                return Err(Error::EarlierVaultKeys);
            }

            let new_keys = self.new_custody_keys(&[NewVaultKey::New], &earlier_keys)?;
            target.custody = replace_signers(
                Some(&config.custody),
                Some(&new_keys),
                None,
                VaultMember::custody,
            )?;
            custody_keys = Some(new_keys);
        }

        check_separate_vault_keys(&target)?;

        let custody_keys = custody_keys.unwrap_or_default();
        let recovery_keys = recovery_keys.unwrap_or_default();

        let plan = PlannedOperation {
            kind: VaultOperationKind::ChangeKeys,
            keys: self
                .vault_secret_keys(&keys, &[&config.custody, &target.custody])?
                .into_iter()
                .chain(custody_keys.iter().map(|key| key.secret_key.clone()))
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

        let mut new_keys = custody_keys;

        if req.save_recovery_keys {
            new_keys.extend(recovery_keys);
        }

        let done = self
            .do_vault_operation(
                &wallet,
                &status,
                &plan,
                OperationRequest {
                    payer: req.payer,
                    fee: parse_amount(req.fee)?,
                    fee_per_cost: req.fee_per_cost,
                    new_keys,
                    auto_submit: req.auto_submit,
                },
            )
            .await?;

        Ok(ChangeVaultKeysResponse {
            fee: Amount::u64(done.fee),
            payer: done.payer,
            replaces_custody_key,
        })
    }

    /// Makes the transaction for an operation. If it's meant to be submitted, it's signed and saved
    /// along with the new keys, and the open wallet's queue submits it from there on.
    pub(super) async fn do_vault_operation(
        &mut self,
        wallet: &Wallet,
        status: &VaultStatus,
        plan: &PlannedOperation,
        request: OperationRequest,
    ) -> Result<DoneOperation> {
        let launcher_id = wallet.launcher_id()?;
        let (payer, payer_info) = self.operation_payer(request.payer).await?;
        let _payer_guard = match &payer {
            Some(payer) => Some(payer.lock_spends().await),
            None => None,
        };

        // Whatever the paying wallet still holds coins for spends the same coin of the vault, or an
        // earlier one. So it can't happen anymore once this does.
        let coin_ids = match &payer {
            Some(payer) => payer.db.held_coin_ids(launcher_id).await?,
            None => Vec::new(),
        };

        let made = self
            .make_vault_operation(
                wallet,
                status,
                plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee: request.fee,
                    fee_per_cost: request.fee_per_cost,
                    replaced: &[],
                    coin_ids,
                },
            )
            .await?;
        let done = DoneOperation {
            fee: self.cost_rules().await?.fee(&made.coin_spends)?,
            payer: payer_info,
        };

        if !request.auto_submit {
            return Ok(done);
        }

        let spend_bundle = self
            .sign_vault_operation(wallet, status, plan, payer.as_deref(), &made)
            .await?;

        // Once it's submitted, the new keys could be the only ones that control the vault.
        if !request.new_keys.is_empty() {
            self.save_vault_keys(&request.new_keys)?;
            self.add_vault_keys(
                wallet.fingerprint,
                request.new_keys.iter().map(|key| key.key),
            );
            self.save_config()?;
        }

        self.insert_vault_operation(
            wallet,
            plan,
            payer.as_deref(),
            &made,
            spend_bundle,
            done.fee,
        )
        .await?;

        // The open wallet has to know the new keys.
        if !request.new_keys.is_empty() {
            self.switch_wallet().await?;
        }

        Ok(done)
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
        let balance = vault_payer_balance(&payer.db, self.open_vault_id()).await?;
        let info = self
            .wallet_entry(fingerprint)
            .map(|wallet| vault_payer_info(wallet, balance));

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
                true,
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

        if !matches!(step, VaultOperationStep::Sign | VaultOperationStep::Submit) {
            return Ok(());
        }

        // Until then, it would only expire or become invalid again.
        if is_vault_operation_waiting(&wallet.db, &status, row.operation.kind).await? {
            return Ok(());
        }

        // If Sage turns out to have a custody key, the recovery is stopped instead.
        if row.operation.kind == VaultOperationKind::FinishRecovery
            && (!self.is_open_vault_searched().await? || self.should_stop_instead().await?)
        {
            return Ok(());
        }

        let is_signed = step == VaultOperationStep::Submit;

        // What pays for it is held by now, so nothing else here uses that.
        if is_signed && row.is_ready && row.error.is_none() {
            return Ok(());
        }

        let needs_recovery_keys = self.needs_recovery_keys(&wallet, &status, &row)?;
        let attempt = OperationAttempt {
            transaction_id: row.operation.spend_bundle.name(),
            vault_coin_id: status
                .history
                .current()
                .map(|current| current.coin.coin_id()),
            vault_keys: self.open_vault(&wallet)?.1.len(),
            needs_recovery_keys,
            has_payer: row
                .operation
                .payer
                .is_some_and(|fingerprint| self.is_vault_payer(fingerprint)),
        };

        if !self
            .vault_operation_retry
            .lock()
            .expect("the lock isn't poisoned")
            .is_due(&attempt, Instant::now())
        {
            return Ok(());
        }

        let result: Result<()> = async {
            let has_to_sign = if is_signed {
                self.has_lost_payment(launcher_id, &row).await?
            } else {
                !needs_recovery_keys
            };

            if has_to_sign {
                info!("Signing what's being done to vault {launcher_id} again");
                self.remake_vault_operation(&wallet, &row, row.operation.fee, None, false, true)
                    .await?;
            } else if is_signed && !row.is_ready {
                let mut tx = wallet.db.tx().await?;
                tx.set_vault_operation_ready(row.id, true).await?;
                tx.commit().await?;
            }

            Ok(())
        }
        .await;

        // If it's signed again, that's another attempt.
        if result.is_err() || row.error.is_some() {
            let first_delay = if self.test {
                TEST_RETRY_DELAY
            } else {
                FIRST_RETRY_DELAY
            };
            self.vault_operation_retry
                .lock()
                .expect("the lock isn't poisoned")
                .postpone(attempt, Instant::now(), first_delay);
        }

        if let Err(error) = result {
            let mut tx = wallet.db.tx().await?;
            tx.set_vault_operation_progress(&row, None, false, Some(&error.to_string()))
                .await?;
            tx.commit().await?;
            return Err(error);
        }

        Ok(())
    }

    /// Whether what another wallet pays with was spent on something else, so the transaction can't be
    /// confirmed anymore. Finishing a recovery only keeps it once the wait is over, which this does if
    /// it's still there.
    async fn has_lost_payment(
        &self,
        launcher_id: Bytes32,
        row: &VaultOperationRow,
    ) -> Result<bool> {
        let Some(payer) = row.operation.payer else {
            return Ok(false);
        };
        let is_kept = row.operation.kind != VaultOperationKind::FinishRecovery;

        // Nothing else here uses it if it's kept, but the wallet can also be on another device.
        if is_kept && row.error.is_none() {
            return Ok(false);
        }

        // Without the wallet, nothing else here can use its coins.
        if !self.is_vault_payer(payer) {
            return Ok(false);
        }

        let payer = self.vault_payer(payer).await?;
        let _guard = payer.lock_spends().await;
        let held = payer.db.held_coin_ids(launcher_id).await?;
        let mut coin_ids = Vec::new();

        for spend in &row.operation.spend_bundle.coin_spends {
            let coin_id = spend.coin.coin_id();

            if payer.db.coin_kind(coin_id).await?.is_some() {
                coin_ids.push(coin_id);
            }
        }

        if is_kept {
            let vault_coin_id =
                PendingVaultSpend::find(launcher_id, &row.operation.spend_bundle.coin_spends)
                    .map(|spend| spend.coin.coin_id());
            let spent = self
                .spent_payments(&coin_ids.iter().copied().chain(vault_coin_id).collect_vec())
                .await?;

            // If the vault's coin was spent too, that could have been this transaction.
            return Ok(!spent.is_empty() && vault_coin_id.is_some_and(|id| !spent.contains(&id)));
        }

        // Nothing else uses them once they're held, unless they were part of an offer. They could have
        // been held for something that expires before this does.
        if row.error.is_none() && coin_ids.iter().all(|coin_id| held.contains(coin_id)) {
            let mut tx = payer.db.tx().await?;
            tx.hold_coins(launcher_id, &coin_ids, row.operation.expiration_timestamp)
                .await?;
            tx.commit().await?;

            return Ok(false);
        }

        for &coin_id in &coin_ids {
            let is_held_for_another = payer
                .db
                .held_coin_launcher_id(coin_id)
                .await?
                .is_some_and(|holder| holder != launcher_id);

            if is_held_for_another || payer.db.is_being_spent(coin_id).await? {
                return Ok(true);
            }
        }

        if !self.spent_payments(&coin_ids).await?.is_empty() {
            return Ok(true);
        }

        let mut tx = payer.db.tx().await?;
        tx.hold_coins(launcher_id, &coin_ids, row.operation.expiration_timestamp)
            .await?;
        tx.commit().await?;

        Ok(false)
    }

    /// Makes another transaction for the same operation, and returns its fee. If it's supposed to
    /// replace one that nodes may already have, it has to spend the same coins and pay more.
    async fn remake_vault_operation(
        &self,
        wallet: &Wallet,
        row: &VaultOperationRow,
        fee: u64,
        fee_per_cost: Option<f64>,
        is_replacement: bool,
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
                self.vault_secret_keys(&keys, &[&target.custody])?
            }
            VaultOperationKind::Create
            | VaultOperationKind::ChangeKeys
            | VaultOperationKind::StopRecovery => {
                let side = status.custody_side().ok_or(Error::UnknownVaultSetup)?;
                self.vault_secret_keys(&keys, &[&side.signers, &target.custody])?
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
                .filter(|&expires_at| is_replacement && expires_at > unix_time()),
        };

        // If the paying wallet is gone, it's still better to go on than to do nothing. The user didn't
        // agree to pay with another one, so there's no fee.
        let is_payer_gone = !is_replacement
            && row
                .operation
                .payer
                .is_some_and(|fingerprint| !self.is_vault_payer(fingerprint));
        let fee = if is_payer_gone { 0 } else { fee };

        let payer = match row.operation.payer {
            Some(fingerprint) if !is_payer_gone => Some(self.vault_payer(fingerprint).await?),
            _ => None,
        };
        let _payer_guard = match &payer {
            Some(payer) => Some(payer.lock_spends().await),
            None => None,
        };

        let coin_ids = match &payer {
            Some(payer) => payer.db.held_coin_ids(launcher_id).await?,
            None if is_replacement => {
                vault_transaction_coin_ids(launcher_id, &row.operation.spend_bundle.coin_spends)?
            }
            None => Vec::new(),
        };

        let made = self
            .make_vault_operation(
                wallet,
                &status,
                &plan,
                OperationPayment {
                    payer: payer.as_deref(),
                    fee,
                    fee_per_cost,
                    replaced: if is_replacement {
                        &row.operation.spend_bundle.coin_spends
                    } else {
                        &[]
                    },
                    coin_ids,
                },
            )
            .await?;
        let fee = self.cost_rules().await?.fee(&made.coin_spends)?;

        if is_saved {
            let spend_bundle = self
                .sign_vault_operation(wallet, &status, &plan, payer.as_deref(), &made)
                .await?;

            let is_waiting =
                is_vault_operation_waiting(&wallet.db, &status, row.operation.kind).await?;

            // Until a recovery's wait is over, the paying wallet can use its coins for something else.
            if !is_waiting || row.operation.kind != VaultOperationKind::FinishRecovery {
                hold_payment(launcher_id, payer.as_deref(), &made).await?;
            }

            let mut tx = wallet.db.tx().await?;
            tx.update_vault_operation(
                row.id,
                &spend_bundle,
                payer.as_ref().map(|payer| payer.fingerprint),
                fee,
                made.expires_at,
            )
            .await?;
            tx.set_vault_operation_ready(row.id, !is_waiting).await?;

            if plan.kind == VaultOperationKind::StopRecovery {
                remember_vault_stop(
                    &mut tx,
                    launcher_id,
                    &spend_bundle.coin_spends,
                    row.operation.inner_puzzle_hash,
                    made.expires_at,
                )
                .await?;
            }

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
            replaced,
            mut coin_ids,
        } = payment;
        let mut excluded_coin_ids = Vec::new();

        for _ in 0..MAX_PAYMENT_ATTEMPTS {
            let made = build_with_fee!(
                self,
                fee,
                fee_per_cost,
                replacing replaced,
                |fee| build_vault_operation(
                    wallet,
                    status,
                    plan,
                    payer,
                    fee,
                    &coin_ids,
                    &excluded_coin_ids,
                )
                .await?
            );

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
        let action = match (plan.kind, &made.layout) {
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
        };

        self.sign_checked(
            wallet.launcher_id()?,
            status,
            action,
            &plan.keys,
            &made.coin_spends,
            payer,
        )
        .await
    }

    /// Signs what's done to a vault itself with these keys, once it's been checked, and then for the
    /// paying wallet if there is one.
    pub(super) async fn sign_checked(
        &self,
        launcher_id: Bytes32,
        status: &VaultStatus,
        action: VaultAction<'_>,
        keys: &[SecretKey],
        coin_spends: &[CoinSpend],
        payer: Option<&Wallet>,
    ) -> Result<SpendBundle> {
        let agg_sig_constants = AggSigConstants::new(self.network().agg_sig_me());
        let public_keys = keys.iter().map(SecretKey::public_key).collect_vec();

        let checked = VaultCheck {
            launcher_id,
            status,
            keys: &public_keys,
            agg_sig_constants: &agg_sig_constants,
            genesis_challenge: self.network().genesis_challenge,
            action,
        }
        .check(coin_spends.to_vec())?;

        let mut spend_bundle = sign_vault_spends(
            &KeychainVaultSigner::new(keys.to_vec()),
            checked,
            vault_transaction_hash(coin_spends),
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
        // If the rest isn't saved, these are released once this would have expired.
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
                custody_side_hash: hashes.custody_side_hash.into(),
                finish_hash: hashes.recovery_hash.into(),
                origin: VaultRecoveryOrigin::Sage,
            })
            .await?;
        }

        // Nor does it if the user stops one.
        if plan.kind == VaultOperationKind::StopRecovery {
            remember_vault_stop(
                &mut tx,
                wallet.launcher_id()?,
                &spend_bundle.coin_spends,
                inner_puzzle_hash,
                made.expires_at,
            )
            .await?;
        }

        for marker in &plan.markers {
            tx.insert_vault_marker(marker.recovery_key, &marker.signature)
                .await?;
        }

        let id = tx
            .insert_vault_operation(&VaultOperation {
                kind: plan.kind,
                inner_puzzle_hash,
                spend_bundle,
                payer: payer.map(|payer| payer.fingerprint),
                fee,
                expiration_timestamp: made.expires_at,
            })
            .await?;

        if plan.is_for_later {
            tx.set_vault_operation_ready(id, false).await?;
        }

        // It takes the place of whatever was cancelled or didn't work out before.
        for row in earlier {
            if row.confirmed_height.is_none() && row.operation.kind != VaultOperationKind::Create {
                tx.delete_vault_operation(row.id).await?;
            }
        }

        tx.commit().await?;

        Ok(())
    }

    /// The latest thing that Sage is doing to the open vault itself, unless that's final. If there
    /// are several, such as after a reorg, `pending_operation` goes by the latest one as well.
    pub(super) async fn vault_operation_info(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
        keys: &[VaultKey],
        row: VaultOperationRow,
    ) -> Result<VaultOperationInfo> {
        let db = &wallet.db;
        let launcher_id = wallet.launcher_id()?;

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
        } else if peak.is_some_and(|(peak, _)| {
            vault_operation_step(launcher_id, &row, &status.history, peak, unix_time())
                == VaultOperationStep::Sign
        }) && self.needs_recovery_keys(wallet, status, &row)?
        {
            VaultOperationState::NeedsKey
        } else if is_vault_operation_waiting(db, status, row.operation.kind).await? {
            VaultOperationState::Waiting
        } else {
            VaultOperationState::Pending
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

        Ok(VaultOperationInfo {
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
            started_at: row.inserted_timestamp,
        })
    }

    /// The keys that Sage has for the open vault, but that the vault has no use for anymore. Until
    /// that's final, there are none.
    pub(super) async fn former_vault_keys(
        &self,
        wallet: &Wallet,
        status: &VaultStatus,
        keys: &[VaultKey],
    ) -> Result<Vec<u32>> {
        let is_known = status.layout.is_some() && status.config.is_some();

        if !is_known
            || wallet
                .db
                .vault_operations()
                .await?
                .iter()
                .any(|row| !row.is_failed)
        {
            return Ok(Vec::new());
        }

        // What the vault was before would still need them if a reorg brought it back.
        if !status
            .history
            .current()
            .is_some_and(|current| current.is_settled)
        {
            return Ok(Vec::new());
        }

        // One of them could turn out to be what a current key is derived from, or what another vault
        // needs.
        let Some(needed_elsewhere) = self.keys_of_closed_vaults().await? else {
            return Ok(Vec::new());
        };

        // The vault can also use a key that's derived from one that it doesn't use anymore.
        let used: HashSet<u32> = vault_bls_keys(status.config.as_ref(), status.layout.as_ref())
            .into_iter()
            .filter_map(|public_key| find_vault_key(keys, public_key))
            .map(|key| key.fingerprint)
            .collect();

        // Deleting a key takes it away from every wallet that uses it. One that's derived from a
        // wallet's key can't be deleted by itself.
        Ok(keys
            .iter()
            .filter(|key| key.derivation_index.is_none())
            .filter(|key| {
                PublicKey::from_bytes(&key.public_key.to_bytes())
                    .is_ok_and(|public_key| !needed_elsewhere.contains(&public_key))
            })
            .map(|key| key.fingerprint)
            .filter(|fingerprint| !used.contains(fingerprint))
            .filter(|&key| {
                self.wallets_using_key(key)
                    .all(|other| other.fingerprint == wallet.fingerprint)
            })
            .collect())
    }
}

/// Keeps going with whatever is being done to the open vault, for as long as Sage is there. Signing
/// needs the keychain, so syncing the wallet can't do this by itself.
pub async fn run_vault_operations(sage: Weak<RwLock<Sage>>) {
    let mut last_error = None;
    let mut release_at = Instant::now();

    while let Some(sage) = Weak::upgrade(&sage) {
        let interval = {
            let linked = Sage::link_vault_keys(&sage).await;
            let others = Sage::link_keys_of_closed_vaults(&sage).await;
            let reconsidered = Sage::reconsider_finishing_if_needed(&sage).await;
            let sage = sage.read().await;

            let released = if Instant::now() >= release_at {
                release_at = Instant::now()
                    + if sage.test {
                        TEST_SIGN_INTERVAL
                    } else {
                        RELEASE_INTERVAL
                    };
                sage.release_payments().await
            } else {
                Ok(())
            };

            // None of these keeps the others from being done. The same thing usually keeps going wrong.
            let error = [
                linked,
                others,
                reconsidered,
                sage.sign_missing_markers().await,
                sage.forget_entered_keys().await,
                sage.continue_vault_operation().await,
                released,
            ]
            .into_iter()
            .find_map(Result::err)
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

/// Remembers what stops the running recovery, so that it isn't mistaken for somebody else doing that.
async fn remember_vault_stop(
    tx: &mut DatabaseTx<'_>,
    launcher_id: Bytes32,
    coin_spends: &[CoinSpend],
    inner_puzzle_hash: Bytes32,
    expires_at: Option<u64>,
) -> Result<()> {
    let spend = PendingVaultSpend::find(launcher_id, coin_spends);

    if let Some((spend, expiration_timestamp)) = spend.zip(expires_at) {
        tx.insert_signed_vault_stop(SignedVaultStop {
            coin_id: spend.coin.coin_id(),
            inner_puzzle_hash,
            expiration_timestamp,
        })
        .await?;
    }

    Ok(())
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
            let first_spend = plan.target.custody.can_sign_with(&public_keys).then_some(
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
        tx.hold_coins(launcher_id, &made.payment_coin_ids, made.expires_at)
            .await?;
        tx.commit().await?;
    }

    Ok(())
}

/// Every custody key that the vault is known to have had, including the ones that a recovery leads
/// to.
pub(super) async fn known_custody_keys(db: &Database) -> Result<HashSet<PublicKey>> {
    let mut tx = db.tx().await?;
    let mut keys = HashSet::new();

    for inner_puzzle_hash in tx.vault_config_inner_puzzle_hashes().await? {
        match tx.vault_layout(inner_puzzle_hash).await? {
            Some(VaultLayout::Active(config)) => keys.extend(config.custody.bls_keys()),
            Some(VaultLayout::Recovering(recovery)) => {
                keys.extend(recovery.custody.bls_keys());
                keys.extend(recovery.target.custody.bls_keys());
            }
            None => {}
        }
    }

    Ok(keys)
}

/// Only one thing can be done to a vault at a time.
pub(super) async fn ensure_not_changing(db: &Database) -> Result<()> {
    match pending_operation(db).await {
        Ok(_) => Err(Error::VaultAlreadyChanging),
        Err(Error::VaultNotPending) => Ok(()),
        Err(error) => Err(error),
    }
}

/// How the vault is set up, if its custody keys can change that now.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_operation_retry() {
        let attempt = OperationAttempt {
            transaction_id: Bytes32::new([1; 32]),
            vault_coin_id: Some(Bytes32::new([2; 32])),
            vault_keys: 1,
            needs_recovery_keys: true,
            has_payer: true,
        };
        let with_key = OperationAttempt {
            vault_keys: 2,
            ..attempt.clone()
        };
        let mut retry = OperationRetry::default();
        let mut now = Instant::now();
        assert!(retry.is_due(&attempt, now));

        for seconds in [30, 60, 120, 240, 300, 300] {
            retry.postpone(attempt.clone(), now, FIRST_RETRY_DELAY);
            assert!(!retry.is_due(&attempt, now + Duration::from_secs(seconds - 1)));
            assert!(retry.is_due(&with_key, now));
            now += Duration::from_secs(seconds);
            assert!(retry.is_due(&attempt, now));
        }

        retry.postpone(with_key.clone(), now, FIRST_RETRY_DELAY);
        assert!(retry.is_due(&with_key, now + FIRST_RETRY_DELAY));
    }
}
