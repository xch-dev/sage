//! Spending a vault through each of its sides.
//!
//! These only build the puzzles and solutions. Whether a spend is safe to sign is up to the caller,
//! since what a signature allows depends on the whole transaction.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    clvm_utils::TreeHash,
    clvmr::NodePtr,
    driver::{InnerPuzzleSpend, MipsSpend, Restriction, VaultVersion, mips_puzzle_hash},
    prelude::*,
    types::{
        Mod,
        puzzles::{
            BlsMember, BlsMemberPuzzleAssert, FixedPuzzleMember,
            Force1of2RestrictedVariableSolution, ForceSingletonRecreationMod,
            PreventConditionOpcode, PreventMultipleCreateCoinsMod, Timelock,
        },
    },
};
use sage_database::{VaultConfig, VaultLayout, VaultMember, VaultRecoveryConfig, VaultSigners};

use crate::{
    PREVENTED_RECOVERY_OPCODES, VaultHashes, VaultLayoutError, WalletError, build_vault_recovery,
    empty_puzzle_hash, force_recovery_state, recovery_restrictions, signers_hash, sorted_members,
    vault_hashes, vault_layout_hashes, wait_restriction,
};

use super::layout::amount_after_recovery;

/// What it takes to spend a vault with its custody keys. This can be known even if what a running
/// recovery leads to isn't.
#[derive(Debug, Clone)]
pub struct VaultCustodySide {
    pub hashes: VaultHashes,
    pub signers: VaultSigners,
}

impl VaultCustodySide {
    pub fn new(layout: &VaultLayout) -> Result<Self, VaultLayoutError> {
        Ok(Self {
            hashes: vault_layout_hashes(layout)?,
            signers: layout.custody().clone(),
        })
    }

    /// Spends a vault with its custody keys, which is also how a recovery is stopped.
    pub fn spend(
        &self,
        ctx: &mut SpendContext,
        delegated: Spend,
        keys: &[PublicKey],
    ) -> Result<MipsSpend, WalletError> {
        let mut spend = MipsSpend::new(delegated);

        insert_sides(&mut spend, self.hashes);
        insert_signers(ctx, &mut spend, &self.signers, &[], keys)?;

        Ok(spend)
    }
}

pub fn spend_custody_side(
    ctx: &mut SpendContext,
    layout: &VaultLayout,
    delegated: Spend,
    keys: &[PublicKey],
) -> Result<MipsSpend, WalletError> {
    VaultCustodySide::new(layout)?.spend(ctx, delegated, keys)
}

/// Spends a vault with its recovery keys, which moves it to the recovery state. Nothing else is
/// possible, so there's no way to pay a fee from the vault's coins. `conditions` can limit when it's
/// valid.
pub fn spend_recovery_side(
    ctx: &mut SpendContext,
    config: &VaultConfig,
    target: VaultConfig,
    amount: u64,
    conditions: Conditions,
    keys: &[PublicKey],
) -> Result<(MipsSpend, VaultRecoveryConfig), WalletError> {
    let hashes = vault_hashes(config)?;

    let recovery = VaultRecoveryConfig {
        custody: config.custody.clone(),
        wait: config.wait,
        version: config.version,
        target,
        amount: amount_after_recovery(config.version, amount),
        is_sealed: true,
    };
    let (built, finish) = build_vault_recovery(ctx, &recovery)?;

    let conditions = Conditions::new()
        .create_coin(
            built.hashes.inner_puzzle_hash.into(),
            amount,
            Memos::Some(built.memos),
        )
        .assert_my_amount(amount)
        .extend(conditions);

    let mut spend = MipsSpend::new(ctx.delegated_spend(conditions)?);

    insert_sides(&mut spend, hashes);
    insert_signers(
        ctx,
        &mut spend,
        &config.recovery,
        &recovery_restrictions(hashes.custody_side_hash, config.wait, config.version),
        keys,
    )?;

    // The only thing that isn't fixed about the recovery state is what finishes it.
    let force = force_recovery_state(hashes.custody_side_hash, config.wait);
    let puzzle = ctx.curry(force)?;
    let solution = ctx.alloc(&Force1of2RestrictedVariableSolution::new(
        finish.member_hash.into(),
    ))?;
    spend
        .restrictions
        .insert(force.curry_tree_hash(), Spend::new(puzzle, solution));

    for opcode in PREVENTED_RECOVERY_OPCODES {
        let wrapper = PreventConditionOpcode::new(opcode);
        let puzzle = ctx.curry(wrapper)?;
        spend
            .restrictions
            .insert(wrapper.curry_tree_hash(), Spend::new(puzzle, NodePtr::NIL));
    }

    let puzzle = ctx.alloc_mod::<PreventMultipleCreateCoinsMod>()?;
    spend.restrictions.insert(
        PreventMultipleCreateCoinsMod::mod_hash(),
        Spend::new(puzzle, NodePtr::NIL),
    );

    if config.version == VaultVersion::ForceSingletonRecreation {
        let puzzle = ctx.alloc_mod::<ForceSingletonRecreationMod>()?;
        spend.restrictions.insert(
            ForceSingletonRecreationMod::mod_hash(),
            Spend::new(puzzle, NodePtr::NIL),
        );
    }

    Ok((spend, recovery))
}

/// Finishes a recovery once its wait is over, which takes no signature. The delegated puzzle is
/// empty, which is the only one that a sealed recovery accepts. Everything that happens comes from
/// the conditions that were fixed when the recovery started.
pub fn spend_finish_side(
    ctx: &mut SpendContext,
    recovery: &VaultRecoveryConfig,
) -> Result<MipsSpend, WalletError> {
    let (built, finish) = build_vault_recovery(ctx, recovery)?;
    let finish_hash = built.hashes.recovery_hash;
    let wait = wait_restriction(recovery.wait);

    let nothing = Spend::new(NodePtr::NIL, NodePtr::NIL);
    let become_target = Spend::new(finish.conditions, NodePtr::NIL);

    let mut spend = MipsSpend::new(nothing);

    insert_sides(&mut spend, built.hashes);

    if finish.is_sealed {
        spend.members.insert(
            finish_hash,
            InnerPuzzleSpend::m_of_n(0, vec![wait], 2, finish.sealed_items()),
        );
        spend.members.insert(
            mips_puzzle_hash(0, vec![], finish.conditions_hash, false),
            InnerPuzzleSpend::new(0, vec![], become_target),
        );

        let nothing_else = FixedPuzzleMember::new(empty_puzzle_hash());
        let puzzle = ctx.curry(nothing_else)?;
        spend.members.insert(
            mips_puzzle_hash(0, vec![], nothing_else.curry_tree_hash(), false),
            InnerPuzzleSpend::new(0, vec![], Spend::new(puzzle, NodePtr::NIL)),
        );
    } else {
        spend.members.insert(
            finish_hash,
            InnerPuzzleSpend::new(0, vec![wait], become_target),
        );
    }

    let puzzle = ctx.curry(Timelock::new(recovery.wait))?;
    spend
        .restrictions
        .insert(wait.puzzle_hash, Spend::new(puzzle, NodePtr::NIL));

    Ok(spend)
}

/// The 1 of 2 that's the top level of either state. Whichever side is also inserted is spent.
fn insert_sides(spend: &mut MipsSpend, hashes: VaultHashes) {
    spend.members.insert(
        hashes.inner_puzzle_hash,
        InnerPuzzleSpend::m_of_n(
            0,
            vec![],
            1,
            vec![hashes.custody_side_hash, hashes.recovery_hash],
        ),
    );
}

/// Inserts one side of a vault, spent by as many of the keys as it needs.
fn insert_signers(
    ctx: &mut SpendContext,
    spend: &mut MipsSpend,
    signers: &VaultSigners,
    restrictions: &[Restriction],
    keys: &[PublicKey],
) -> Result<(), WalletError> {
    if !signers.can_sign_with(keys) {
        return Err(WalletError::ViewOnlyVault);
    }

    let side_hash: TreeHash = signers_hash(signers, restrictions.to_vec())?;

    if let [member] = signers.members.as_slice() {
        let member_spend = member_spend(ctx, *member, keys)?.ok_or(WalletError::ViewOnlyVault)?;
        spend.members.insert(
            side_hash,
            InnerPuzzleSpend::new(0, restrictions.to_vec(), member_spend),
        );
        return Ok(());
    }

    let members = sorted_members(signers);

    spend.members.insert(
        side_hash,
        InnerPuzzleSpend::m_of_n(
            0,
            restrictions.to_vec(),
            signers.threshold,
            members.iter().map(|(hash, _)| *hash).collect(),
        ),
    );

    for (hash, member) in members {
        if let Some(member_spend) = member_spend(ctx, member, keys)? {
            spend
                .members
                .insert(hash, InnerPuzzleSpend::new(0, vec![], member_spend));
        }
    }

    Ok(())
}

/// Only BLS keys can sign for now, and only the ones that are given.
fn member_spend(
    ctx: &mut SpendContext,
    member: VaultMember,
    keys: &[PublicKey],
) -> Result<Option<Spend>, WalletError> {
    let VaultMember::Bls {
        public_key,
        puzzle_signed,
    } = member
    else {
        return Ok(None);
    };

    if !keys.contains(&public_key) {
        return Ok(None);
    }

    let puzzle = if puzzle_signed {
        ctx.curry(BlsMemberPuzzleAssert::new(public_key))?
    } else {
        ctx.curry(BlsMember::new(public_key))?
    };

    Ok(Some(Spend::new(puzzle, NodePtr::NIL)))
}
