//! What Sage checks before it signs anything for a vault.
//!
//! A vault's custody key signs for the vault's puzzle rather than one of its coins, so a signature
//! stays valid for as long as the vault has the same keys, unless what it signs rules that out.
//! These are the rules that do:
//!
//! 1. The vault only runs quoted lists of conditions, so there's no solution to change later.
//! 2. Every spend works once. It either sends a message to a coin that's spent with it, or names
//!    its own coin. Every message goes to a coin whose spend is in the transaction, and approves
//!    exactly what that spend does, which has to be quoted too. That spend can't take any message
//!    that's from another transaction. All conditions are ones that Sage knows, and are written the
//!    usual way, so that a node reads them the same way.
//! 3. Spends that change the vault's keys, or that are the first with new ones, name their coin.
//! 4. Everything expires, except for creating a vault and offers that are meant to last.
//! 5. Other than that, the vault only recreates itself. The coins it can create are recovery
//!    markers and launchers, and then it names its own coin. Anything else is for its coins to do.
//! 6. The vault never gets keys that it had before, except by stopping a recovery.
//!
//! The seventh rule is about retries, which depends on more than one transaction, so it's up to
//! whatever makes them. The eighth is that there's no way around this check: a signer only accepts
//! [`CheckedVaultSpends`], which can't be made any other way.
//!
//! 9. If somebody else can spend one of the coins too, such as one that can be taken back, nothing
//!    but that coin depends on it. All of its value has to go into coins that it creates, and it
//!    can't be what insists on something that the rest of the transaction needs.

mod shared;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{
    chia::{
        puzzle_types::{cat::CatSolution, singleton::SingletonArgs},
        sha2::Sha256,
        traits::Streamable,
    },
    clvm_traits::{FromClvm, ToClvm, match_quote},
    clvm_utils::{
        TreeCache, TreeHash, tree_hash, tree_hash_atom, tree_hash_cached, tree_hash_pair,
    },
    clvmr::{Allocator, NodePtr, SExp},
    driver::{
        Cat, Layer, Puzzle, SingletonLayer, get_extra_delta_message,
        vault_recovery_delegated_puzzle_hash,
    },
    prelude::*,
    puzzles::SINGLETON_LAUNCHER_HASH,
    types::{
        Mod, announcement_id,
        puzzles::{AddDelegatedPuzzleWrapper, DelegatedPuzzleFeederSolution, OneOfNSolution},
        run_puzzle,
    },
};
use itertools::Itertools;
use sage_database::{VaultConfig, VaultLayout, VaultMember, VaultRecoveryConfig, VaultSigners};
use thiserror::Error;

use crate::{
    VaultCustodySide, VaultMarker, VaultStatus, WalletError, is_placeholder_spend,
    parse_vault_coin_spend, vault_hashes, vault_layout_hashes, vault_marker_puzzle_hash,
};

use super::{
    layout::amount_after_recovery,
    token_rules::{are_vault_rules, token_rules},
};

/// The mode of a message from the vault's puzzle to one coin.
pub const VAULT_MESSAGE_MODE: u8 = 0x17;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VaultSafetyError {
    #[error("the vault has been closed")]
    Closed,

    #[error("the vault hasn't finished syncing")]
    NotSynced,

    #[error("Sage doesn't know how the vault is set up")]
    UnknownLayout,

    #[error("the vault is being recovered")]
    Recovering,

    #[error("the vault isn't being recovered")]
    NotRecovering,

    #[error("the vault isn't part of the transaction")]
    NoVaultSpend,

    #[error("the transaction uses a vault coin that isn't the current one")]
    NotCurrent,

    #[error("the transaction spends the vault more often than it should")]
    ExtraVaultSpend,

    #[error("the coin with ID {0} is spent more than once")]
    DuplicateSpend(Bytes32),

    #[error("the puzzle of the coin with ID {0} is wrong")]
    WrongPuzzle(Bytes32),

    #[error("the vault is spent in a way that isn't expected")]
    UnexpectedSide,

    #[error("what the vault does isn't fixed")]
    NotQuoted,

    #[error("nothing stops it from being used again")]
    Reusable,

    #[error("it doesn't say which vault coin it's for")]
    CoinNotNamed,

    #[error("it's for a different vault coin")]
    WrongCoinNamed,

    #[error("it doesn't expire")]
    NoExpiration,

    #[error("the vault does something that it shouldn't")]
    UnexpectedCondition,

    #[error(
        "the coin with ID {0} has a condition that isn't known, or isn't written the usual way"
    )]
    UnusualCondition(Bytes32),

    #[error("the vault sends a message that isn't to one specific coin")]
    UnsupportedMessage,

    #[error("the coin with ID {0} is approved, but its spend is missing")]
    MissingSpend(Bytes32),

    #[error("what's approved for the coin with ID {0} isn't what its spend does")]
    WrongApproval(Bytes32),

    #[error("the coin with ID {0} might be spent by somebody else, but other coins depend on it")]
    SharedCoin(Bytes32),

    #[error("the token of the coin with ID {0} has its own rules, which could do something else")]
    UnknownTokenRules(Bytes32),

    #[error("the vault creates a coin that it shouldn't")]
    UnexpectedCoin,

    #[error("it would close the vault")]
    Melted,

    #[error("it would change the vault's keys")]
    KeysChanged,

    #[error("the vault wouldn't end up with the keys that were chosen")]
    WrongKeys,

    #[error("the vault wouldn't say what its keys are")]
    MissingMemo,

    #[error("the vault has had these keys before")]
    EarlierKeys,

    #[error("the vault's history isn't complete, so its earlier keys aren't known")]
    IncompleteHistory,

    #[error("the new keys haven't been used yet")]
    MissingFirstSpend,

    #[error("the recovery could be added to once it's finished")]
    UnsealedRecovery,

    #[error("it asks one of the vault's keys to sign something else")]
    UnexpectedSignature,

    #[error("it isn't what was confirmed")]
    NotConfirmed,

    #[error("it can be used for too long")]
    LateExpiration,

    #[error("some of what the vault spends could go to anyone")]
    LeftOver,

    #[error("the fee that it shows is less than what the vault pays")]
    WrongFee,

    #[error("something else that the vault signed already counts on the same payment")]
    RepeatedPayment,

    #[error("nothing makes sure that the vault gets everything that it's shown to")]
    UncertainPayment,

    #[error("whoever submits it could change who gets what the vault sends")]
    UncertainRecipient,

    #[error("the coin with ID {0} has to be spent, but it could be spent differently")]
    UncertainSpend(Bytes32),

    #[error("the coin with ID {0} is at an address that Sage doesn't know yet")]
    UnknownAddress(Bytes32),

    #[error("somebody else could take back what the vault is shown to get")]
    Retractable,

    #[error("Sage can't tell everything that it does ({0})")]
    Unverifiable(String),
}

/// What a transaction is meant to do to a vault. Anything beyond that isn't signed.
#[derive(Debug, Clone, Copy)]
pub enum VaultAction<'a> {
    /// Uses what the vault has, without changing the vault itself.
    Spend {
        /// Whether it may be valid forever, which only an offer can be.
        can_last_forever: bool,
    },
    Create {
        target: &'a VaultConfig,
    },
    ChangeKeys {
        target: &'a VaultConfig,
    },
    /// The target is either what the vault was before the recovery, or something new.
    StopRecovery {
        target: &'a VaultConfig,
    },
    StartRecovery {
        recovery: &'a VaultRecoveryConfig,
    },
    /// The target is what the running recovery is expected to lead to.
    FinishRecovery {
        target: &'a VaultConfig,
    },
}

/// Everything that decides whether a transaction is safe to sign for a vault.
#[derive(Debug, Clone, Copy)]
pub struct VaultCheck<'a> {
    pub launcher_id: Bytes32,
    /// The vault as it was last synced, which is empty if it's being created.
    pub status: &'a VaultStatus,
    /// The keys that Sage has for the vault. They can't be asked to sign anything else.
    pub keys: &'a [PublicKey],
    pub agg_sig_constants: &'a AggSigConstants,
    /// The network that markers are for.
    pub genesis_challenge: Bytes32,
    pub action: VaultAction<'a>,
}

/// A signature that one of a vault's keys has to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultSignatureRequest {
    pub public_key: PublicKey,
    pub message: Vec<u8>,
}

/// A transaction that's safe to sign for a vault. Only [`VaultCheck::check`] makes one, and it
/// can't be changed.
#[derive(Debug, Clone)]
pub struct CheckedVaultSpends {
    coin_spends: Vec<CoinSpend>,
    requests: Vec<VaultSignatureRequest>,
    needs_other_signatures: bool,
}

impl CheckedVaultSpends {
    pub fn coin_spends(&self) -> &[CoinSpend] {
        &self.coin_spends
    }

    pub fn into_coin_spends(self) -> Vec<CoinSpend> {
        self.coin_spends
    }

    /// What the vault's keys have to sign.
    pub fn requests(&self) -> &[VaultSignatureRequest] {
        &self.requests
    }

    /// Whether somebody else has to sign too, such as the wallet that pays the fee.
    pub fn needs_other_signatures(&self) -> bool {
        self.needs_other_signatures
    }

    pub fn hash(&self) -> Bytes32 {
        vault_transaction_hash(&self.coin_spends)
    }
}

/// Identifies a transaction before it's signed, so that what's signed is what was confirmed.
pub fn vault_transaction_hash(coin_spends: &[CoinSpend]) -> Bytes32 {
    let mut hasher = Sha256::new();
    coin_spends.to_vec().update_digest(&mut hasher);
    hasher.finalize().into()
}

/// A vault coin in the middle of a transaction.
#[derive(Debug, Clone)]
struct VaultPoint {
    coin: Coin,
    side: VaultCustodySide,
    /// `None` if it's in a recovery that leads to something unknown.
    layout: Option<VaultLayout>,
}

impl VaultPoint {
    fn new(coin: Coin, layout: VaultLayout) -> Result<Self, WalletError> {
        Ok(Self {
            coin,
            side: VaultCustodySide::new(&layout)?,
            layout: Some(layout),
        })
    }

    fn inner_puzzle_hash(&self) -> Bytes32 {
        self.side.hashes.inner_puzzle_hash.into()
    }
}

/// What a spend by the custody side has to do.
#[derive(Debug, Clone, Copy)]
struct CustodyRules<'a> {
    /// The vault's inner puzzle hash afterwards.
    inner_puzzle_hash: Bytes32,
    /// Whoever can recover the vault afterwards, who can have markers.
    recovery: &'a VaultSigners,
    names_coin: bool,
    expires: bool,
}

/// A vault spend, taken apart.
#[derive(Debug, Clone, Copy)]
struct OpenedSpend {
    side_hash: TreeHash,
    delegated_puzzle: NodePtr,
}

/// What a message from the vault approves.
#[derive(Debug, Clone, Copy)]
struct Approval {
    coin_id: Bytes32,
    /// The conditions that the coin's spend outputs, unless it's the amount of a token.
    conditions: Option<NodePtr>,
    /// Whether everything that the coin's spend does is known.
    is_fixed: bool,
}

type Spends<'a> = HashMap<Bytes32, &'a CoinSpend>;

impl VaultCheck<'_> {
    /// Checks a finished transaction, which is the only way to get it signed.
    pub fn check(&self, coin_spends: Vec<CoinSpend>) -> Result<CheckedVaultSpends, WalletError> {
        let spends = index_spends(&coin_spends)?;
        let mut vault_coin_ids = HashSet::new();
        let mut requests = Vec::new();

        let point = if let VaultAction::Create { target } = self.action {
            self.check_launcher(&spends, target)?
        } else {
            let point = self.current_point()?;
            let coin_id = point.coin.coin_id();

            let spend = *spends.get(&coin_id).ok_or_else(|| {
                if self.has_vault_spend(&coin_spends) {
                    VaultSafetyError::NotCurrent
                } else {
                    VaultSafetyError::NoVaultSpend
                }
            })?;

            vault_coin_ids.insert(coin_id);
            let next = self.check_action(&spends, &point, spend, &mut requests)?;

            match next {
                Some(next) => next,
                None => return self.finish_check(coin_spends, &vault_coin_ids, requests),
            }
        };

        // The first spend with the resulting keys, which proves that they work.
        let coin_id = point.coin.coin_id();

        if let Some(spend) = spends.get(&coin_id) {
            vault_coin_ids.insert(coin_id);

            let Some(VaultLayout::Active(config)) = &point.layout else {
                return Err(VaultSafetyError::Recovering.into());
            };

            let rules = CustodyRules {
                inner_puzzle_hash: point.inner_puzzle_hash(),
                recovery: &config.recovery,
                names_coin: true,
                expires: !matches!(self.action, VaultAction::Create { .. }),
            };

            self.check_custody(&spends, &point, spend, rules, &mut requests)?;
        } else if !matches!(self.action, VaultAction::FinishRecovery { .. }) {
            return Err(VaultSafetyError::MissingFirstSpend.into());
        }

        self.finish_check(coin_spends, &vault_coin_ids, requests)
    }

    /// Checks what the action itself does to the vault, and returns what it turns the vault into if
    /// that has to be spent as well.
    fn check_action(
        &self,
        spends: &Spends<'_>,
        point: &VaultPoint,
        spend: &CoinSpend,
        requests: &mut Vec<VaultSignatureRequest>,
    ) -> Result<Option<VaultPoint>, WalletError> {
        match (self.action, &point.layout) {
            (VaultAction::Create { .. }, _) => Err(VaultSafetyError::ExtraVaultSpend.into()),
            (VaultAction::Spend { can_last_forever }, Some(VaultLayout::Active(config))) => {
                let rules = CustodyRules {
                    inner_puzzle_hash: point.inner_puzzle_hash(),
                    recovery: &config.recovery,
                    names_coin: false,
                    expires: !can_last_forever,
                };

                self.check_custody(spends, point, spend, rules, requests)?;
                Ok(None)
            }
            (VaultAction::ChangeKeys { target }, Some(VaultLayout::Active(_)))
            | (VaultAction::StopRecovery { target }, Some(VaultLayout::Recovering(_)) | None) => {
                let target_hash = self.check_target(target)?;
                let rules = CustodyRules {
                    inner_puzzle_hash: target_hash,
                    recovery: &target.recovery,
                    names_coin: true,
                    expires: true,
                };

                self.check_custody(spends, point, spend, rules, requests)?;
                let layout = VaultLayout::Active(target.clone());
                self.next_point(spend, layout, spend.coin.amount, true)
                    .map(Some)
            }
            (VaultAction::StartRecovery { recovery }, Some(VaultLayout::Active(config))) => {
                self.check_start(point, spend, config, recovery, requests)?;
                Ok(None)
            }
            (VaultAction::FinishRecovery { target }, Some(VaultLayout::Recovering(recovery))) => {
                if recovery.target != *target {
                    return Err(VaultSafetyError::WrongKeys.into());
                }

                let opened = open_vault_spend(&mut Allocator::new(), spend)?;

                if opened.side_hash != point.side.hashes.recovery_hash {
                    return Err(VaultSafetyError::UnexpectedSide.into());
                }

                // It was all decided when the recovery started, and nobody has to sign it.
                let layout = VaultLayout::Active(target.clone());
                self.next_point(spend, layout, recovery.amount, false)
                    .map(Some)
            }
            (
                VaultAction::StopRecovery { .. } | VaultAction::FinishRecovery { .. },
                Some(VaultLayout::Active(_)),
            ) => Err(VaultSafetyError::NotRecovering.into()),
            // Whatever finishing it does wasn't checked by anyone.
            (VaultAction::FinishRecovery { .. }, None) => {
                Err(VaultSafetyError::UnknownLayout.into())
            }
            (_, Some(VaultLayout::Recovering(_)) | None) => {
                Err(VaultSafetyError::Recovering.into())
            }
        }
    }

    /// Checks everything that isn't about one spend of the vault.
    fn finish_check(
        &self,
        coin_spends: Vec<CoinSpend>,
        vault_coin_ids: &HashSet<Bytes32>,
        requests: Vec<VaultSignatureRequest>,
    ) -> Result<CheckedVaultSpends, WalletError> {
        let mut vault_keys = self.keys.to_vec();
        vault_keys.extend(requests.iter().map(|request| request.public_key));

        if let Some(side) = self.status.custody_side() {
            vault_keys.extend(side.signers.bls_keys());
        }

        for config in self.status.config.iter().chain(self.target()) {
            vault_keys.extend(config.custody.bls_keys());
            vault_keys.extend(config.recovery.bls_keys());
        }

        let mut needs_other_signatures = false;
        let mut allocator = Allocator::new();

        for spend in &coin_spends {
            if is_placeholder_spend(spend) || vault_coin_ids.contains(&spend.coin.coin_id()) {
                continue;
            }

            if self.is_vault_spend(spend) {
                return Err(VaultSafetyError::ExtraVaultSpend.into());
            }

            for required in
                RequiredSignature::from_coin_spend(&mut allocator, spend, self.agg_sig_constants)?
            {
                if let RequiredSignature::Bls(required) = &required
                    && vault_keys.contains(&required.public_key)
                {
                    return Err(VaultSafetyError::UnexpectedSignature.into());
                }

                needs_other_signatures = true;
            }
        }

        Ok(CheckedVaultSpends {
            coin_spends,
            requests,
            needs_other_signatures,
        })
    }

    /// What the vault's keys are meant to become, if they're meant to change.
    fn target(&self) -> Option<&VaultConfig> {
        match self.action {
            VaultAction::Create { target }
            | VaultAction::ChangeKeys { target }
            | VaultAction::StopRecovery { target }
            | VaultAction::FinishRecovery { target } => Some(target),
            VaultAction::StartRecovery { recovery } => Some(&recovery.target),
            VaultAction::Spend { .. } => None,
        }
    }

    fn current_point(&self) -> Result<VaultPoint, VaultSafetyError> {
        if self.status.history.is_melted() {
            return Err(VaultSafetyError::Closed);
        }

        let current = self
            .status
            .history
            .current()
            .ok_or(VaultSafetyError::NotSynced)?;
        let inner_puzzle_hash = current
            .inner_puzzle_hash
            .ok_or(VaultSafetyError::UnknownLayout)?;
        let side = self
            .status
            .custody_side()
            .ok_or(VaultSafetyError::UnknownLayout)?;

        let is_known = side.hashes.inner_puzzle_hash == inner_puzzle_hash.into()
            && vault_puzzle_hash(self.launcher_id, inner_puzzle_hash) == current.coin.puzzle_hash;

        if !is_known {
            return Err(VaultSafetyError::UnknownLayout);
        }

        Ok(VaultPoint {
            coin: current.coin,
            side,
            layout: self.status.layout.clone(),
        })
    }

    /// The point after a spend that creates the vault, or changes what it is.
    fn next_point(
        &self,
        spend: &CoinSpend,
        layout: VaultLayout,
        amount: u64,
        needs_memo: bool,
    ) -> Result<VaultPoint, WalletError> {
        let child = parse_vault_coin_spend(self.launcher_id, spend)?
            .child
            .ok_or(VaultSafetyError::Melted)?;
        let inner_puzzle_hash: Bytes32 = vault_layout_hashes(&layout)?.inner_puzzle_hash.into();

        if child.coin.puzzle_hash != vault_puzzle_hash(self.launcher_id, inner_puzzle_hash)
            || child.coin.amount != amount
        {
            return Err(VaultSafetyError::WrongKeys.into());
        }

        // Without a memo, nobody could find out what the vault's keys are from the chain alone.
        if needs_memo && child.layout.as_ref() != Some(&layout) {
            return Err(VaultSafetyError::MissingMemo.into());
        }

        VaultPoint::new(child.coin, layout)
    }

    fn check_launcher(
        &self,
        spends: &Spends<'_>,
        target: &VaultConfig,
    ) -> Result<VaultPoint, WalletError> {
        let spend = spends
            .get(&self.launcher_id)
            .ok_or(VaultSafetyError::NoVaultSpend)?;

        // A new vault has no current coin, so if there is one, it isn't new.
        if !self.status.history.coins.is_empty() {
            return Err(VaultSafetyError::ExtraVaultSpend.into());
        }

        self.next_point(spend, VaultLayout::Active(target.clone()), 1, true)
    }

    /// Checks that the vault never had these keys before, and returns its inner puzzle hash.
    fn check_target(&self, target: &VaultConfig) -> Result<Bytes32, WalletError> {
        let hash: Bytes32 = vault_hashes(target)?.inner_puzzle_hash.into();

        // Stopping a recovery is meant to go back to what the vault was before it.
        if matches!(self.action, VaultAction::StopRecovery { .. })
            && self.status.hash_before_recovery() == Some(hash)
        {
            return Ok(hash);
        }

        if !self.status.history.is_complete() {
            return Err(VaultSafetyError::IncompleteHistory.into());
        }

        if self.status.history.has_had(hash) {
            return Err(VaultSafetyError::EarlierKeys.into());
        }

        Ok(hash)
    }

    /// Checks a spend that the custody keys sign.
    fn check_custody(
        &self,
        spends: &Spends<'_>,
        point: &VaultPoint,
        spend: &CoinSpend,
        rules: CustodyRules<'_>,
        requests: &mut Vec<VaultSignatureRequest>,
    ) -> Result<(), WalletError> {
        let mut allocator = Allocator::new();
        let opened = open_vault_spend(&mut allocator, spend)?;

        if opened.side_hash != point.side.hashes.custody_side_hash {
            return Err(VaultSafetyError::UnexpectedSide.into());
        }

        let conditions = quoted_conditions(&mut allocator, opened.delegated_puzzle)?;
        let coin_id = point.coin.coin_id();

        let mut is_recreated = false;
        let mut names_coin = false;
        let mut expires = false;
        let mut creates_coins = false;
        let mut launchers = Vec::new();
        let mut approvals = Vec::new();

        for condition in conditions {
            match condition {
                Condition::CreateCoin(coin) if coin.amount % 2 == 1 => {
                    if is_recreated
                        || coin.puzzle_hash != rules.inner_puzzle_hash
                        || coin.amount != point.coin.amount
                    {
                        return Err(VaultSafetyError::KeysChanged.into());
                    }
                    is_recreated = true;
                }
                Condition::CreateCoin(coin)
                    if coin.puzzle_hash == SINGLETON_LAUNCHER_HASH.into() =>
                {
                    creates_coins = true;
                    launchers.push(Coin::new(coin_id, coin.puzzle_hash, coin.amount));
                }
                Condition::CreateCoin(coin) => {
                    creates_coins = true;
                    if !self.is_marker(&allocator, &coin, rules.recovery) {
                        return Err(VaultSafetyError::UnexpectedCoin.into());
                    }
                }
                Condition::SendMessage(message) => {
                    approvals.push(self.check_message(&mut allocator, spends, &message)?);
                }
                Condition::AssertMyCoinId(condition) => {
                    if condition.coin_id != coin_id {
                        return Err(VaultSafetyError::WrongCoinNamed.into());
                    }
                    names_coin = true;
                }
                Condition::AssertBeforeSecondsAbsolute(_) => expires = true,
                Condition::MeltSingleton(_) => return Err(VaultSafetyError::Melted.into()),
                _ => return Err(VaultSafetyError::UnexpectedCondition.into()),
            }
        }

        if !is_recreated {
            return Err(VaultSafetyError::Melted.into());
        }

        if approvals.is_empty() && !names_coin {
            return Err(VaultSafetyError::Reusable.into());
        }

        let is_fixed = |approval: &Approval| {
            approval.is_fixed
                || approvals
                    .iter()
                    .any(|other| other.coin_id == approval.coin_id && other.is_fixed)
        };

        if !approvals.iter().all(is_fixed) {
            return Err(VaultSafetyError::NotQuoted.into());
        }

        if (rules.names_coin || creates_coins) && !names_coin {
            return Err(VaultSafetyError::CoinNotNamed.into());
        }

        if rules.expires && !expires {
            return Err(VaultSafetyError::NoExpiration.into());
        }

        check_received_messages(spends, &approvals)?;

        let only_vault = self.check_shared_coins(&mut allocator, spends, &approvals)?;
        approvals.retain(|approval| only_vault.contains(&approval.coin_id));

        for launcher in launchers {
            check_launcher_spend(&mut allocator, spends, launcher, &approvals)?;
        }

        requests.extend(self.vault_requests(
            spend,
            &point.side.signers,
            tree_hash(&allocator, opened.delegated_puzzle).into(),
        )?);

        Ok(())
    }

    /// Checks that a message approves exactly what the spend of one coin in the transaction does.
    fn check_message(
        &self,
        allocator: &mut Allocator,
        spends: &Spends<'_>,
        message: &SendMessage<NodePtr>,
    ) -> Result<Approval, WalletError> {
        let [receiver] = message.data.as_slice() else {
            return Err(VaultSafetyError::UnsupportedMessage.into());
        };

        if message.mode != VAULT_MESSAGE_MODE {
            return Err(VaultSafetyError::UnsupportedMessage.into());
        }

        let coin_id = Bytes32::from_clvm(allocator, *receiver)
            .map_err(|_| VaultSafetyError::UnsupportedMessage)?;

        // The vault's coins need no signature of their own. If the spend was missing, whoever has
        // the transaction could add it later, without it ever having been shown.
        let spend = spends
            .get(&coin_id)
            .ok_or(VaultSafetyError::MissingSpend(coin_id))?;

        // The solution can have more in it than what the coin's puzzle uses.
        let receives_message = run_usual_conditions(spend)?
            .ok_or(VaultSafetyError::UnusualCondition(coin_id))?
            .into_iter()
            .any(|condition| {
                matches!(condition, Condition::ReceiveMessage(received)
                    if received.mode == message.mode && received.message == message.message)
            });

        if !receives_message {
            return Err(VaultSafetyError::WrongApproval(coin_id).into());
        }

        if let Ok(hash) = Bytes32::try_from(message.message.as_ref()) {
            let solution = spend.solution.to_clvm(allocator)?;
            let puzzle = find_by_hash(allocator, solution, hash.into())
                .ok_or(VaultSafetyError::WrongApproval(coin_id))?;

            let (_, conditions) = <match_quote!(NodePtr)>::from_clvm(allocator, puzzle)
                .map_err(|_| VaultSafetyError::NotQuoted)?;

            return Ok(Approval {
                coin_id,
                conditions: Some(conditions),
                is_fixed: true,
            });
        }

        match self.issued_amount(allocator, spend)? {
            Some((amount, is_fixed)) if amount == message.message.as_ref() => Ok(Approval {
                coin_id,
                conditions: None,
                is_fixed,
            }),
            _ => Err(VaultSafetyError::WrongApproval(coin_id).into()),
        }
    }

    /// What the message has to be to approve the amount of a token that this spend issues or melts,
    /// if it's a token that the vault issues. Also returns whether the puzzle that asks for it can
    /// only do one thing, which it doesn't have to if that's approved separately.
    fn issued_amount(
        &self,
        allocator: &mut Allocator,
        spend: &CoinSpend,
    ) -> Result<Option<(Vec<u8>, bool)>, WalletError> {
        let puzzle = spend.puzzle_reveal.to_clvm(allocator)?;
        let puzzle = Puzzle::parse(allocator, puzzle);
        let solution = spend.solution.to_clvm(allocator)?;

        let Some(cat) = Cat::parse(allocator, spend.coin, puzzle, solution)? else {
            return Ok(None);
        };

        let extra_delta = CatSolution::<NodePtr>::from_clvm(allocator, solution)?.extra_delta;
        let rules = token_rules(allocator, spend.coin, puzzle, solution)?;

        let [rules] = rules.as_slice() else {
            return Ok(None);
        };

        if !are_vault_rules(allocator, self.launcher_id, *rules) {
            return Ok(None);
        }

        let is_fixed = <match_quote!(NodePtr)>::from_clvm(allocator, cat.p2_puzzle.ptr()).is_ok();

        Ok(Some((
            get_extra_delta_message(extra_delta).to_vec(),
            is_fixed,
        )))
    }

    /// Whether a coin is a marker which lets one of the vault's recovery keys find it.
    fn is_marker(
        &self,
        allocator: &Allocator,
        coin: &CreateCoin<NodePtr>,
        recovery: &VaultSigners,
    ) -> bool {
        recovery.bls_keys().any(|key| {
            coin.puzzle_hash == vault_marker_puzzle_hash(key)
                && VaultMarker::from_create_coin(allocator, coin, key, self.genesis_challenge)
                    .is_some_and(|marker| marker.launcher_id == self.launcher_id)
        })
    }

    /// Checks the spend that starts a recovery.
    fn check_start(
        &self,
        point: &VaultPoint,
        spend: &CoinSpend,
        config: &VaultConfig,
        recovery: &VaultRecoveryConfig,
        requests: &mut Vec<VaultSignatureRequest>,
    ) -> Result<(), WalletError> {
        if !recovery.is_sealed {
            return Err(VaultSafetyError::UnsealedRecovery.into());
        }

        self.check_target(&recovery.target)?;

        let hashes = vault_hashes(config)?;
        let mut allocator = Allocator::new();
        let opened = open_vault_spend(&mut allocator, spend)?;

        if opened.side_hash != hashes.recovery_hash {
            return Err(VaultSafetyError::UnexpectedSide.into());
        }

        let delegated_hash: Bytes32 = tree_hash(&allocator, opened.delegated_puzzle).into();
        let quoted = unwrap_delegated_puzzle(&allocator, opened.delegated_puzzle)?;

        // What's signed is the whole thing, so the wrappers have to be the usual ones.
        let expected = vault_recovery_delegated_puzzle_hash(
            tree_hash(&allocator, quoted).into(),
            hashes.custody_side_hash.into(),
            config.wait,
            config.version,
        );

        if delegated_hash != expected {
            return Err(VaultSafetyError::UnexpectedSide.into());
        }

        let layout = VaultLayout::Recovering(Box::new(recovery.clone()));
        let next_hash: Bytes32 = vault_layout_hashes(&layout)?.inner_puzzle_hash.into();

        let mut is_recreated = false;
        let mut names_coin = false;
        let mut expires = false;

        for condition in quoted_conditions(&mut allocator, quoted)? {
            match condition {
                Condition::CreateCoin(coin) => {
                    if is_recreated
                        || coin.puzzle_hash != next_hash
                        || coin.amount != point.coin.amount
                        || recovery.amount != amount_after_recovery(config.version, coin.amount)
                    {
                        return Err(VaultSafetyError::WrongKeys.into());
                    }
                    is_recreated = true;
                }
                Condition::AssertMyCoinId(condition) => {
                    if condition.coin_id != point.coin.coin_id() {
                        return Err(VaultSafetyError::WrongCoinNamed.into());
                    }
                    names_coin = true;
                }
                Condition::AssertMyAmount(condition) if condition.amount == point.coin.amount => {}
                Condition::AssertBeforeSecondsAbsolute(_) => expires = true,
                Condition::MeltSingleton(_) => return Err(VaultSafetyError::Melted.into()),
                _ => return Err(VaultSafetyError::UnexpectedCondition.into()),
            }
        }

        if !is_recreated {
            return Err(VaultSafetyError::Melted.into());
        }

        if !expires {
            return Err(VaultSafetyError::NoExpiration.into());
        }

        // Sage's recovery keys sign for one vault coin, but another app's may not.
        let is_coin_signed = !config
            .recovery
            .members
            .iter()
            .any(VaultMember::is_puzzle_signed);

        if !names_coin && !is_coin_signed {
            return Err(VaultSafetyError::CoinNotNamed.into());
        }

        self.next_point(spend, layout, spend.coin.amount, true)?;
        requests.extend(self.vault_requests(spend, &config.recovery, delegated_hash)?);

        Ok(())
    }

    /// What has to be signed for a spend of the vault, which can only be what was checked.
    fn vault_requests(
        &self,
        spend: &CoinSpend,
        signers: &VaultSigners,
        delegated_puzzle_hash: Bytes32,
    ) -> Result<Vec<VaultSignatureRequest>, WalletError> {
        let coin_id = spend.coin.coin_id();
        let mut requests = Vec::new();

        // This runs the puzzle, which fails if the spend doesn't have what it needs.
        for required in RequiredSignature::from_coin_spend(
            &mut Allocator::new(),
            spend,
            self.agg_sig_constants,
        )? {
            let RequiredSignature::Bls(required) = required else {
                return Err(VaultSafetyError::UnexpectedSignature.into());
            };

            let constants = self.agg_sig_constants;
            let is_expected = signers.bls_keys().any(|key| key == required.public_key)
                && required.raw_message.as_ref() == delegated_puzzle_hash.as_ref()
                && ((required.domain_string == Some(constants.puzzle())
                    && required.appended_info == spend.coin.puzzle_hash.as_ref())
                    || (required.domain_string == Some(constants.me())
                        && required.appended_info == coin_id.as_ref()));

            if !is_expected {
                return Err(VaultSafetyError::UnexpectedSignature.into());
            }

            requests.push(VaultSignatureRequest {
                public_key: required.public_key,
                message: required.message(),
            });
        }

        Ok(requests)
    }

    /// Whether any of the vault's coins are spent, no matter how old they are.
    pub fn has_vault_spend(&self, coin_spends: &[CoinSpend]) -> bool {
        coin_spends.iter().any(|spend| self.is_vault_spend(spend))
    }

    fn is_vault_spend(&self, spend: &CoinSpend) -> bool {
        let mut allocator = Allocator::new();

        let Ok(puzzle) = spend.puzzle_reveal.to_clvm(&mut allocator) else {
            return false;
        };

        let puzzle = Puzzle::parse(&allocator, puzzle);

        SingletonLayer::<Puzzle>::parse_puzzle(&allocator, puzzle)
            .ok()
            .flatten()
            .is_some_and(|singleton| singleton.launcher_id == self.launcher_id)
    }
}

fn vault_puzzle_hash(launcher_id: Bytes32, inner_puzzle_hash: Bytes32) -> Bytes32 {
    SingletonArgs::curry_tree_hash(launcher_id, inner_puzzle_hash.into()).into()
}

/// The spends of real coins by coin ID, once it's certain that each is a spend of its coin.
fn index_spends(coin_spends: &[CoinSpend]) -> Result<Spends<'_>, WalletError> {
    let mut spends = HashMap::new();

    for spend in coin_spends {
        if is_placeholder_spend(spend) {
            continue;
        }

        let coin_id = spend.coin.coin_id();
        let mut allocator = Allocator::new();
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;

        if tree_hash(&allocator, puzzle) != spend.coin.puzzle_hash.into() {
            return Err(VaultSafetyError::WrongPuzzle(coin_id).into());
        }

        if spends.insert(coin_id, spend).is_some() {
            return Err(VaultSafetyError::DuplicateSpend(coin_id).into());
        }
    }

    Ok(spends)
}

/// Takes apart the spend of a vault whose inner puzzle is known to be the usual 1 of 2.
fn open_vault_spend(
    allocator: &mut Allocator,
    spend: &CoinSpend,
) -> Result<OpenedSpend, WalletError> {
    let solution = spend.solution.to_clvm(allocator)?;
    let inner_solution =
        SingletonLayer::<Puzzle>::parse_solution(allocator, solution)?.inner_solution;
    let feeder = DelegatedPuzzleFeederSolution::<
        NodePtr,
        NodePtr,
        OneOfNSolution<NodePtr, NodePtr>,
    >::from_clvm(allocator, inner_solution)?;

    Ok(OpenedSpend {
        side_hash: tree_hash(allocator, feeder.inner_solution.member_puzzle),
        delegated_puzzle: feeder.delegated_puzzle,
    })
}

/// Reads a quoted list of conditions, which have to be written the usual way.
fn quoted_conditions(
    allocator: &mut Allocator,
    puzzle: NodePtr,
) -> Result<Vec<Condition>, VaultSafetyError> {
    let (_, output) = <match_quote!(NodePtr)>::from_clvm(allocator, puzzle)
        .map_err(|_| VaultSafetyError::NotQuoted)?;

    usual_conditions(allocator, output)?.ok_or(VaultSafetyError::UnexpectedCondition)
}

/// What a spend does, or nothing if any of its conditions aren't written the usual way.
pub(super) fn run_usual_conditions(
    spend: &CoinSpend,
) -> Result<Option<Vec<Condition>>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let solution = spend.solution.to_clvm(&mut allocator)?;
    let output = run_puzzle(&mut allocator, puzzle, solution)?;

    Ok(usual_conditions(&mut allocator, output)?)
}

/// Reads a list of conditions, or nothing if any of them aren't known, or aren't written the usual
/// way. Sage could read those differently than a node does.
fn usual_conditions(
    allocator: &mut Allocator,
    output: NodePtr,
) -> Result<Option<Vec<Condition>>, VaultSafetyError> {
    let Ok(conditions) = Vec::<Condition>::from_clvm(allocator, output) else {
        return Ok(None);
    };
    let rewritten = conditions
        .to_clvm(allocator)
        .map_err(|_| VaultSafetyError::UnexpectedCondition)?;

    // What a puzzle returns can share its parts, so that it's huge once it's written out.
    let mut cache = TreeCache::default();

    let is_usual = !conditions
        .iter()
        .any(|condition| matches!(condition, Condition::Other(_)))
        && tree_hash_cached(allocator, rewritten, &mut cache)
            == tree_hash_cached(allocator, output, &mut cache);

    Ok(is_usual.then_some(conditions))
}

/// Removes the wrappers which limit what a recovery key can do.
fn unwrap_delegated_puzzle(
    allocator: &Allocator,
    mut puzzle: NodePtr,
) -> Result<NodePtr, VaultSafetyError> {
    type Wrapper = AddDelegatedPuzzleWrapper<NodePtr, NodePtr>;

    while let Some(curried) = Puzzle::parse(allocator, puzzle)
        .as_curried()
        .filter(|curried| curried.mod_hash == Wrapper::mod_hash())
    {
        puzzle = Wrapper::from_clvm(allocator, curried.args)
            .map_err(|_| VaultSafetyError::UnexpectedSide)?
            .delegated_puzzle;
    }

    Ok(puzzle)
}

/// Finds whatever has this hash. Every part is only hashed once, so that a solution can't be made
/// to take forever.
fn find_by_hash(allocator: &Allocator, root: NodePtr, hash: TreeHash) -> Option<NodePtr> {
    let mut hashes = HashMap::<NodePtr, TreeHash>::new();
    let mut stack = vec![root];

    while let Some(&node) = stack.last() {
        if hashes.contains_key(&node) {
            stack.pop();
            continue;
        }

        let node_hash = match allocator.sexp(node) {
            SExp::Atom => tree_hash_atom(allocator.atom(node).as_ref()),
            SExp::Pair(first, rest) => {
                match (hashes.get(&first).copied(), hashes.get(&rest).copied()) {
                    (Some(first), Some(rest)) => tree_hash_pair(first, rest),
                    (first_hash, rest_hash) => {
                        if first_hash.is_none() {
                            stack.push(first);
                        }
                        if rest_hash.is_none() {
                            stack.push(rest);
                        }
                        continue;
                    }
                }
            }
        };

        if node_hash == hash {
            return Some(node);
        }

        hashes.insert(node, node_hash);
        stack.pop();
    }

    None
}

/// Checks that the coins only take what the vault approves here. If one of them also took what's
/// approved in another transaction, both could happen at once.
fn check_received_messages(spends: &Spends<'_>, approvals: &[Approval]) -> Result<(), WalletError> {
    for coin_id in approvals.iter().map(|approval| approval.coin_id).unique() {
        let spend = spends
            .get(&coin_id)
            .ok_or(VaultSafetyError::MissingSpend(coin_id))?;

        let received = run_usual_conditions(spend)?
            .ok_or(VaultSafetyError::UnusualCondition(coin_id))?
            .iter()
            .filter_map(Condition::as_receive_message)
            .filter(|received| received.mode == VAULT_MESSAGE_MODE)
            .count();

        let approved = approvals
            .iter()
            .filter(|approval| approval.coin_id == coin_id)
            .count();

        if received > approved {
            return Err(VaultSafetyError::WrongApproval(coin_id).into());
        }
    }

    Ok(())
}

/// Checks that a launcher can only be used for what's in the transaction. Anyone can spend one, so
/// one of the coins that only the vault can spend has to insist on how it's spent.
fn check_launcher_spend(
    allocator: &mut Allocator,
    spends: &Spends<'_>,
    launcher: Coin,
    approvals: &[Approval],
) -> Result<(), WalletError> {
    let coin_id = launcher.coin_id();
    let spend = spends
        .get(&coin_id)
        .ok_or(VaultSafetyError::MissingSpend(coin_id))?;

    let solution = spend.solution.to_clvm(allocator)?;
    let announcement_id = announcement_id(coin_id, tree_hash(allocator, solution));

    for conditions in approvals.iter().filter_map(|approval| approval.conditions) {
        let conditions = Vec::<Condition>::from_clvm(allocator, conditions)?;

        if conditions.iter().any(|condition| {
            matches!(condition, Condition::AssertCoinAnnouncement(assertion)
                if assertion.announcement_id == announcement_id)
        }) {
            return Ok(());
        }
    }

    Err(VaultSafetyError::WrongApproval(coin_id).into())
}
