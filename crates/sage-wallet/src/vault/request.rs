//! Transactions that somebody else made, such as a connected app.

use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{
    clvm_traits::FromClvm,
    clvmr::NodePtr,
    driver::{
        ClearSigningAsset, Layer, ParsedAsset, Puzzle, Reveals, SingletonLayer, VaultTransaction,
        parse_vault_transaction,
    },
    prelude::*,
    types::puzzles::DelegatedPuzzleFeederSolution,
};

use crate::{
    CheckedVaultSpends, ChildKind, PendingVaultSpend, Transaction, VaultCheck, VaultSafetyError,
    WalletError,
};

/// How long a transaction that Sage didn't make can be valid for, in seconds. Until then, whoever
/// has it can submit it, and the coins that it spends can't be used for anything else.
pub const MAX_REQUEST_DURATION: u64 = 7 * 24 * 60 * 60;

impl VaultCheck<'_> {
    /// Checks a transaction that Sage didn't make. On top of the usual rules, the SDK's parser has
    /// to account for everything that it does. The nonces are those of the vault's addresses, and
    /// `now` is the current timestamp.
    ///
    /// The vault only decides what its own coins do. Anything else in the transaction can be left
    /// out once it's signed, so none of what's shown to the user can depend on it.
    pub fn check_request(
        &self,
        coin_spends: Vec<CoinSpend>,
        nonces: impl IntoIterator<Item = u32>,
        now: u64,
    ) -> Result<(CheckedVaultSpends, VaultTransaction), WalletError> {
        let checked = self.check(coin_spends)?;

        let expires_at = PendingVaultSpend::find(self.launcher_id, checked.coin_spends())
            .and_then(|pending| pending.expires_at)
            .ok_or(VaultSafetyError::NoExpiration)?;

        if expires_at > now.saturating_add(MAX_REQUEST_DURATION) {
            return Err(VaultSafetyError::LateExpiration.into());
        }

        let transaction = self
            .parse_request(checked.coin_spends(), nonces)
            .map_err(|error| VaultSafetyError::Unverifiable(error.to_string()))?;

        check_left_over(&transaction)?;
        check_payments(checked.coin_spends(), &transaction)?;

        Ok((checked, transaction))
    }

    fn parse_request(
        &self,
        coin_spends: &[CoinSpend],
        nonces: impl IntoIterator<Item = u32>,
    ) -> Result<VaultTransaction, WalletError> {
        let current = self
            .status
            .history
            .current()
            .ok_or(VaultSafetyError::NotSynced)?;
        let inner_puzzle_hash = current
            .inner_puzzle_hash
            .ok_or(VaultSafetyError::UnknownLayout)?;

        let mut ctx = SpendContext::new();

        let vault_spend = coin_spends
            .iter()
            .find(|spend| spend.coin == current.coin)
            .ok_or(VaultSafetyError::NoVaultSpend)?;
        let solution = ctx.alloc(&vault_spend.solution)?;
        let inner_solution =
            SingletonLayer::<Puzzle>::parse_solution(&ctx, solution)?.inner_solution;
        let feeder = DelegatedPuzzleFeederSolution::<NodePtr, NodePtr, NodePtr>::from_clvm(
            &ctx,
            inner_solution,
        )?;

        let mut reveals = Reveals::from_coin_spends(&mut ctx, coin_spends)?;
        reveals.reveal_signing_vault(inner_puzzle_hash, Some(current.coin));

        for nonce in nonces {
            reveals.reveal_vault_nonce(nonce as usize);
        }

        Ok(parse_vault_transaction(
            reveals,
            &mut ctx,
            self.launcher_id,
            Spend::new(feeder.delegated_puzzle, feeder.delegated_solution),
        )?)
    }
}

/// Whatever the vault's coins don't create or pay as a fee goes to whoever submits the transaction,
/// which could be with other spends than the ones that were shown.
///
/// This doesn't use the parser's own totals, since those also subtract payments that others make.
fn check_left_over(transaction: &VaultTransaction) -> Result<(), VaultSafetyError> {
    let mut left_over = HashMap::<Option<Bytes32>, i128>::new();

    for spend in &transaction.spends {
        let created: i128 = spend
            .children
            .iter()
            .map(|child| i128::from(child.asset.coin().amount))
            .sum();

        *left_over.entry(parsed_asset_id(&spend.asset)).or_default() +=
            i128::from(spend.asset.coin().amount) - created;
    }

    // Issuing a token takes XCH, and melting it gives XCH back.
    for issuance in &transaction.issuances {
        let issued = i128::from(issuance.extra_delta);

        if issuance.verified {
            *left_over.entry(Some(issuance.asset_id)).or_default() += issued;
        }

        if issuance.verified || issued < 0 {
            *left_over.entry(None).or_default() -= issued;
        }
    }

    let drop_coins: i128 = transaction
        .drop_coins
        .iter()
        .map(|coin| i128::from(coin.amount))
        .sum();

    *left_over.entry(None).or_default() -= drop_coins + i128::from(transaction.reserved_fee);

    if left_over.into_values().any(|amount| amount > 0) {
        return Err(VaultSafetyError::LeftOver);
    }

    Ok(())
}

/// Every payment to the vault which is shown has to be one that the vault insists on, or one
/// from its own coins.
fn check_payments(
    coin_spends: &[CoinSpend],
    transaction: &VaultTransaction,
) -> Result<(), WalletError> {
    let certain_spends: HashSet<Bytes32> = transaction
        .spends
        .iter()
        .map(|spend| spend.asset.coin().coin_id())
        .collect();

    let mut certain_payments: Vec<_> = transaction
        .received_payments
        .iter()
        .map(|received| {
            (
                asset_id(&received.asset),
                received.payment.puzzle_hash,
                received.payment.amount,
            )
        })
        .collect();

    for input in Transaction::from_coin_spends(coin_spends.to_vec())?.inputs {
        if certain_spends.contains(&input.coin_spend.coin.coin_id()) {
            continue;
        }

        for output in input.outputs {
            let p2_puzzle_hash = output
                .kind
                .receiver_custody_p2_puzzle_hash()
                .unwrap_or(output.coin.puzzle_hash);

            if !transaction.p2_puzzle_hashes.contains(&p2_puzzle_hash) {
                continue;
            }

            let payment = (
                child_asset_id(&output.kind),
                p2_puzzle_hash,
                output.coin.amount,
            );

            let index = certain_payments
                .iter()
                .position(|certain| *certain == payment)
                .ok_or(VaultSafetyError::UncertainPayment)?;

            certain_payments.swap_remove(index);
        }
    }

    Ok(())
}

/// The asset or launcher ID, or [`None`] for XCH.
fn asset_id(asset: &ClearSigningAsset) -> Option<Bytes32> {
    match asset {
        ClearSigningAsset::Xch => None,
        ClearSigningAsset::Cat { asset_id, .. } => Some(*asset_id),
        ClearSigningAsset::Nft { launcher_id, .. } => Some(*launcher_id),
    }
}

fn parsed_asset_id(asset: &ParsedAsset) -> Option<Bytes32> {
    match asset {
        ParsedAsset::Xch(_) | ParsedAsset::Bulletin(_) => None,
        ParsedAsset::Cat(cat) => Some(cat.info.asset_id),
        ParsedAsset::Nft(nft) => Some(nft.info.launcher_id),
    }
}

fn child_asset_id(kind: &ChildKind) -> Option<Bytes32> {
    match kind.asset() {
        ChildKind::Cat { info, .. } => Some(info.asset_id),
        ChildKind::Nft { info, .. } => Some(info.launcher_id),
        ChildKind::Did { info, .. } => Some(info.launcher_id),
        ChildKind::Option { info, .. } => Some(info.launcher_id),
        ChildKind::PartialOffer { cat, .. } => cat.as_ref().map(|(info, _)| info.asset_id),
        _ => None,
    }
}
