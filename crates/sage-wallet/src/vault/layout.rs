//! How a vault's inner puzzle is made, and the CHIP-0043 memos which describe it.
//!
//! ```text
//! vault singleton
//! └─ 1 of 2
//!    ├─ custody: a member, or an M of N of members
//!    └─ recovery: a member, or an M of N of members
//!       restricted to moving to the recovery state
//! recovery state
//! └─ 1 of 2
//!    ├─ custody: unchanged, so it can stop the recovery
//!    └─ finish, after the wait: 2 of 2
//!       ├─ become exactly the target vault
//!       └─ nothing else, by only accepting an empty delegated puzzle
//! ```
//!
//! This is the layout that Chia Cloud Wallet's vaults have on chain. Every nonce is 0, and the
//! members of an M of N are sorted by their hashes. There are three versions of it:
//!
//! 1. The original.
//! 2. Starting a recovery must recreate the vault with the same amount.
//! 3. Like the second, but vaults that are members are messaged by puzzle hash. That's stored with
//!    each member, and a vault that only has keys is the same in both versions.
//!
//! Finishing a recovery needs no signature, so the finish side has to rule out anything beyond the
//! target. Recoveries that other apps started may not do that, which is read but never written.

#[cfg(test)]
mod tests;

use chia_wallet_sdk::{
    chia::{
        consensus::opcodes::{
            CREATE_COIN_ANNOUNCEMENT, CREATE_PUZZLE_ANNOUNCEMENT, RECEIVE_MESSAGE, SEND_MESSAGE,
        },
        puzzle_types::Memos,
    },
    clvm_traits::{FromClvm, FromClvmError, ToClvm, ToClvmError, clvm_quote},
    clvm_utils::{ToTreeHash, TreeHash, tree_hash},
    clvmr::{Allocator, NodePtr, error::EvalErr, serde::node_from_bytes},
    driver::{
        InnerPuzzleMemo, MemberMemo, MemoKind, MipsMemo, MipsMemoContext, MofN, MofNMemo,
        P2Singleton, ParsedMember, ParsedRestriction, ParsedWrapper, Restriction, RestrictionKind,
        RestrictionMemo, VAULT_FAST_FORWARD_MESSAGE_MODE, VaultVersion, WrapperMemo,
        mips_puzzle_hash,
    },
    prelude::*,
    puzzles::PREVENT_MULTIPLE_CREATE_COINS_HASH,
    types::{
        Condition, Mod,
        puzzles::{
            BlsMember, BlsMemberPuzzleAssert, FORCE_SINGLETON_RECREATION_HASH, FixedPuzzleMember,
            Force1of2RestrictedVariable, K1Member, K1MemberPuzzleAssert, PasskeyMember,
            PasskeyMemberPuzzleAssert, PreventConditionOpcode, R1Member, R1MemberPuzzleAssert,
            SingletonMember, SingletonMemberWithMode, Timelock,
        },
    },
};
use sage_database::{VaultConfig, VaultLayout, VaultMember, VaultRecoveryConfig, VaultSigners};
use thiserror::Error;

/// Enough for a vault with hundreds of members, without decoding arbitrarily large memos.
pub const MAX_VAULT_MEMO_SIZE: usize = 65_536;

/// The most members that one side of a vault can have when it's read from a memo or a kit.
pub const MAX_VAULT_MEMBERS: usize = 256;

/// The conditions that starting a recovery can't use, in order.
pub(crate) const PREVENTED_RECOVERY_OPCODES: [u16; 4] = [
    CREATE_COIN_ANNOUNCEMENT,
    CREATE_PUZZLE_ANNOUNCEMENT,
    SEND_MESSAGE,
    RECEIVE_MESSAGE,
];

#[derive(Debug, Error)]
pub enum VaultLayoutError {
    #[error(
        "Each side of a vault needs at least one member, and a threshold between 1 and its number of members"
    )]
    InvalidSigners,

    #[error("One side of a vault can't have the same member more than once")]
    DuplicateMember,

    #[error("The recovery wait is too long")]
    InvalidWait,

    #[error("A vault's amount must be odd")]
    InvalidAmount,

    #[error("The vault's memo is too large")]
    MemoTooLarge,

    #[error("The vault's memo doesn't describe a layout that Sage knows")]
    UnsupportedMemo,

    #[error("The vault's memo doesn't rebuild its puzzle")]
    HashMismatch,

    #[error("Driver error: {0}")]
    Driver(#[from] DriverError),

    #[error("CLVM encoding error: {0}")]
    ToClvm(#[from] ToClvmError),

    #[error("CLVM decoding error: {0}")]
    FromClvm(#[from] FromClvmError),

    #[error("CLVM error: {0}")]
    Clvm(#[from] EvalErr),
}

/// The hash of a vault's inner puzzle, and of its two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultHashes {
    /// The vault singleton's inner puzzle hash.
    pub inner_puzzle_hash: TreeHash,
    /// The left side, which can spend the vault now.
    pub custody_side_hash: TreeHash,
    /// The right side, which starts a recovery, or finishes one if it has started.
    pub recovery_hash: TreeHash,
}

impl VaultHashes {
    pub(crate) fn new(custody_side_hash: TreeHash, recovery_hash: TreeHash) -> Self {
        Self {
            inner_puzzle_hash: mips_puzzle_hash(
                0,
                vec![],
                MofN::new(1, vec![custody_side_hash, recovery_hash]).inner_puzzle_hash(),
                true,
            ),
            custody_side_hash,
            recovery_hash,
        }
    }
}

/// A vault's hashes along with the memo that describes them.
#[derive(Debug, Clone, Copy)]
pub struct BuiltVault {
    pub hashes: VaultHashes,
    /// The memos of the vault coin, which are a list with one CHIP-0043 memo.
    pub memos: NodePtr,
}

/// What finishes a recovery.
#[derive(Debug, Clone, Copy)]
pub struct BuiltFinish {
    /// The quoted conditions which turn the vault into the target.
    pub conditions: NodePtr,
    pub conditions_hash: TreeHash,
    /// The puzzle hash of the finish side without its wait, which starting a recovery reveals.
    pub member_hash: TreeHash,
    pub is_sealed: bool,
}

impl BuiltFinish {
    /// The two members of a sealed finish, in order.
    pub fn sealed_items(&self) -> Vec<TreeHash> {
        sealed_items(self.conditions_hash)
    }
}

/// The puzzle hash of the vault's address with a nonce. It doesn't depend on the vault's keys.
pub fn vault_p2_puzzle_hash(launcher_id: Bytes32, nonce: u32) -> Bytes32 {
    P2Singleton::new(launcher_id, nonce as usize)
        .tree_hash()
        .into()
}

pub fn vault_hashes(config: &VaultConfig) -> Result<VaultHashes, VaultLayoutError> {
    validate_wait(config.wait)?;

    let custody_side_hash = signers_hash(&config.custody, vec![])?;
    let recovery_hash = signers_hash(
        &config.recovery,
        recovery_restrictions(custody_side_hash, config.wait, config.version),
    )?;

    Ok(VaultHashes::new(custody_side_hash, recovery_hash))
}

/// The hashes of either state of a vault.
pub fn vault_layout_hashes(layout: &VaultLayout) -> Result<VaultHashes, VaultLayoutError> {
    match layout {
        VaultLayout::Active(config) => vault_hashes(config),
        VaultLayout::Recovering(config) => Ok(build_vault_recovery(&mut Allocator::new(), config)?
            .0
            .hashes),
    }
}

pub fn build_vault(
    allocator: &mut Allocator,
    config: &VaultConfig,
) -> Result<BuiltVault, VaultLayoutError> {
    let hashes = vault_hashes(config)?;

    let custody = signers_memo(allocator, &config.custody, vec![])?;
    let wait = RestrictionMemo::timelock(allocator, config.wait, true)?;

    let mut wrappers = vec![WrapperMemo::force_1_of_2_restricted_variable(
        allocator,
        hashes.custody_side_hash.into(),
        0,
        vec![wait],
    )?];

    for opcode in PREVENTED_RECOVERY_OPCODES {
        wrappers.push(WrapperMemo::prevent_condition_opcode(
            allocator, opcode, true,
        )?);
    }

    wrappers.push(WrapperMemo::prevent_multiple_create_coins());

    if config.version == VaultVersion::ForceSingletonRecreation {
        wrappers.push(WrapperMemo::force_singleton_recreation());
    }

    let restriction = RestrictionMemo::enforce_delegated_puzzle_wrappers(allocator, &wrappers)?;
    let recovery = signers_memo(allocator, &config.recovery, vec![restriction])?;

    build_memos(allocator, hashes, custody, recovery)
}

/// Builds the recovery state, and what finishes it.
pub fn build_vault_recovery(
    allocator: &mut Allocator,
    config: &VaultRecoveryConfig,
) -> Result<(BuiltVault, BuiltFinish), VaultLayoutError> {
    let target = build_vault(allocator, &config.target)?;
    let finish = build_finish(allocator, config, &target)?;

    let hashes = VaultHashes::new(
        signers_hash(&config.custody, vec![])?,
        mips_puzzle_hash(
            0,
            vec![wait_restriction(config.wait)],
            finish.member_hash,
            false,
        ),
    );

    let custody = signers_memo(allocator, &config.custody, vec![])?;
    let wait = RestrictionMemo::timelock(allocator, config.wait, true)?;
    let become_target = MemberMemo::new(finish.conditions_hash.into(), finish.conditions);

    let kind = if finish.is_sealed {
        let nothing_else = MemberMemo::fixed_puzzle(allocator, empty_puzzle_hash(), true)?;

        let mut items: Vec<InnerPuzzleMemo> = [nothing_else, become_target]
            .into_iter()
            .map(|member| InnerPuzzleMemo::new(0, vec![], MemoKind::Member(member)))
            .collect();

        items.sort_by_cached_key(|item| item.inner_puzzle_hash(false));

        MemoKind::MofN(MofNMemo::new(2, items))
    } else {
        MemoKind::Member(become_target)
    };

    let built = build_memos(
        allocator,
        hashes,
        custody,
        InnerPuzzleMemo::new(0, vec![wait], kind),
    )?;

    Ok((built, finish))
}

/// How much a vault is worth once its recovery is finished. The original version always finishes with
/// a single mojo, and the rest goes to the fee.
pub(super) fn amount_after_recovery(version: VaultVersion, amount: u64) -> u64 {
    match version {
        VaultVersion::Legacy => 1,
        VaultVersion::ForceSingletonRecreation => amount,
    }
}

/// Builds the step that finishes a recovery. Its conditions include the target's memos, since
/// nothing else on chain says what the recovery leads to.
fn build_finish(
    allocator: &mut Allocator,
    config: &VaultRecoveryConfig,
    target: &BuiltVault,
) -> Result<BuiltFinish, VaultLayoutError> {
    validate_wait(config.wait)?;

    // A vault coin with an even amount can't exist.
    if config.amount.is_multiple_of(2)
        || config.amount != amount_after_recovery(config.version, config.amount)
    {
        return Err(VaultLayoutError::InvalidAmount);
    }

    let mut conditions = Conditions::new()
        .create_coin(
            target.hashes.inner_puzzle_hash.into(),
            config.amount,
            Memos::Some(target.memos),
        )
        .assert_seconds_relative(config.wait);

    if config.version == VaultVersion::ForceSingletonRecreation {
        conditions = conditions.assert_my_amount(config.amount);
    }

    let conditions = clvm_quote!(conditions).to_clvm(allocator)?;
    let conditions_hash = tree_hash(allocator, conditions);

    Ok(BuiltFinish {
        conditions,
        conditions_hash,
        member_hash: if config.is_sealed {
            MofN::new(2, sealed_items(conditions_hash)).inner_puzzle_hash()
        } else {
            conditions_hash
        },
        is_sealed: config.is_sealed,
    })
}

fn sealed_items(conditions_hash: TreeHash) -> Vec<TreeHash> {
    let mut items = vec![
        mips_puzzle_hash(
            0,
            vec![],
            FixedPuzzleMember::new(empty_puzzle_hash()).curry_tree_hash(),
            false,
        ),
        mips_puzzle_hash(0, vec![], conditions_hash, false),
    ];
    items.sort();
    items
}

/// The hash of the only delegated puzzle that a sealed finish accepts, which does nothing.
pub(crate) fn empty_puzzle_hash() -> Bytes32 {
    ().tree_hash().into()
}

fn build_memos(
    allocator: &mut Allocator,
    hashes: VaultHashes,
    custody: InnerPuzzleMemo,
    recovery: InnerPuzzleMemo,
) -> Result<BuiltVault, VaultLayoutError> {
    let memo = MipsMemo::new(InnerPuzzleMemo::new(
        0,
        vec![],
        MemoKind::MofN(MofNMemo::new(1, vec![custody, recovery])),
    ));

    // The memo and the hashes are built separately, so this catches them disagreeing.
    if !memo.verify(hashes.inner_puzzle_hash) {
        return Err(VaultLayoutError::HashMismatch);
    }

    Ok(BuiltVault {
        hashes,
        memos: vec![memo].to_clvm(allocator)?,
    })
}

/// The restrictions on starting a recovery, in order.
pub fn recovery_restrictions(
    custody_side_hash: TreeHash,
    wait: u64,
    version: VaultVersion,
) -> Vec<Restriction> {
    let mut wrappers = vec![force_recovery_state(custody_side_hash, wait).curry_tree_hash()];

    wrappers.extend(
        PREVENTED_RECOVERY_OPCODES
            .into_iter()
            .map(|opcode| PreventConditionOpcode::new(opcode).curry_tree_hash()),
    );

    wrappers.push(PREVENT_MULTIPLE_CREATE_COINS_HASH.into());

    if version == VaultVersion::ForceSingletonRecreation {
        wrappers.push(FORCE_SINGLETON_RECREATION_HASH.into());
    }

    wrappers
        .into_iter()
        .map(|puzzle_hash| Restriction {
            kind: RestrictionKind::DelegatedPuzzleWrapper,
            puzzle_hash,
        })
        .collect()
}

/// Forces a recovery to keep the custody side and to wait before it finishes.
pub(crate) fn force_recovery_state(
    custody_side_hash: TreeHash,
    wait: u64,
) -> Force1of2RestrictedVariable {
    Force1of2RestrictedVariable::new(
        custody_side_hash.into(),
        0,
        vec![Timelock::new(wait).curry_tree_hash()]
            .tree_hash()
            .into(),
        ().tree_hash().into(),
    )
}

/// The wait on the finish side, which starts when the vault coin it's on is created.
pub(crate) fn wait_restriction(wait: u64) -> Restriction {
    Restriction {
        kind: RestrictionKind::MemberCondition,
        puzzle_hash: Timelock::new(wait).curry_tree_hash(),
    }
}

fn validate_signers(signers: &VaultSigners) -> Result<(), VaultLayoutError> {
    let count = signers.members.len();

    if count > MAX_VAULT_MEMBERS || !(1..=count).contains(&signers.threshold) {
        return Err(VaultLayoutError::InvalidSigners);
    }

    // A repeated member would count more than once towards the threshold.
    for (index, member) in signers.members.iter().enumerate() {
        if signers.members[..index].contains(member) {
            return Err(VaultLayoutError::DuplicateMember);
        }
    }

    Ok(())
}

/// Waits are stored as signed integers.
fn validate_wait(wait: u64) -> Result<(), VaultLayoutError> {
    if wait == 0 || i64::try_from(wait).is_err() {
        return Err(VaultLayoutError::InvalidWait);
    }

    Ok(())
}

/// The hash of a member's puzzle, without its nonce and restrictions.
pub(crate) fn member_puzzle_hash(member: VaultMember) -> TreeHash {
    match member {
        VaultMember::Bls {
            public_key,
            puzzle_signed: true,
        } => BlsMemberPuzzleAssert::new(public_key).curry_tree_hash(),
        VaultMember::Bls { public_key, .. } => BlsMember::new(public_key).curry_tree_hash(),
        VaultMember::Secp256r1 {
            public_key,
            puzzle_signed: true,
        } => R1MemberPuzzleAssert::new(public_key).curry_tree_hash(),
        VaultMember::Secp256r1 { public_key, .. } => R1Member::new(public_key).curry_tree_hash(),
        VaultMember::Secp256k1 {
            public_key,
            puzzle_signed: true,
        } => K1MemberPuzzleAssert::new(public_key).curry_tree_hash(),
        VaultMember::Secp256k1 { public_key, .. } => K1Member::new(public_key).curry_tree_hash(),
        VaultMember::Passkey {
            public_key,
            puzzle_signed: true,
        } => PasskeyMemberPuzzleAssert::new(public_key).curry_tree_hash(),
        VaultMember::Passkey { public_key, .. } => PasskeyMember::new(public_key).curry_tree_hash(),
        VaultMember::Singleton {
            launcher_id,
            puzzle_signed: true,
        } => SingletonMemberWithMode::new(launcher_id, VAULT_FAST_FORWARD_MESSAGE_MODE)
            .curry_tree_hash(),
        VaultMember::Singleton { launcher_id, .. } => {
            SingletonMember::new(launcher_id).curry_tree_hash()
        }
    }
}

/// The members of a side with more than one, along with their hashes, in order.
pub(crate) fn sorted_members(signers: &VaultSigners) -> Vec<(TreeHash, VaultMember)> {
    let mut members: Vec<(TreeHash, VaultMember)> = signers
        .members
        .iter()
        .map(|&member| {
            (
                mips_puzzle_hash(0, vec![], member_puzzle_hash(member), false),
                member,
            )
        })
        .collect();

    members.sort_by_key(|(hash, _)| *hash);
    members
}

pub(crate) fn signers_hash(
    signers: &VaultSigners,
    restrictions: Vec<Restriction>,
) -> Result<TreeHash, VaultLayoutError> {
    validate_signers(signers)?;

    let inner = if let [member] = signers.members.as_slice() {
        member_puzzle_hash(*member)
    } else {
        let items = sorted_members(signers)
            .into_iter()
            .map(|(hash, _)| hash)
            .collect();
        MofN::new(signers.threshold, items).inner_puzzle_hash()
    };

    Ok(mips_puzzle_hash(0, restrictions, inner, false))
}

fn member_memo(
    allocator: &mut Allocator,
    member: VaultMember,
) -> Result<MemberMemo, VaultLayoutError> {
    Ok(match member {
        VaultMember::Bls {
            public_key,
            puzzle_signed,
        } => MemberMemo::bls(allocator, public_key, puzzle_signed, false, true)?,
        VaultMember::Secp256r1 {
            public_key,
            puzzle_signed,
        } => MemberMemo::r1(allocator, public_key, puzzle_signed, true)?,
        VaultMember::Secp256k1 {
            public_key,
            puzzle_signed,
        } => MemberMemo::k1(allocator, public_key, puzzle_signed, true)?,
        VaultMember::Passkey {
            public_key,
            puzzle_signed,
        } => MemberMemo::passkey(allocator, public_key, puzzle_signed, true)?,
        VaultMember::Singleton {
            launcher_id,
            puzzle_signed,
        } => MemberMemo::singleton(allocator, launcher_id, puzzle_signed, true)?,
    })
}

fn signers_memo(
    allocator: &mut Allocator,
    signers: &VaultSigners,
    restrictions: Vec<RestrictionMemo>,
) -> Result<InnerPuzzleMemo, VaultLayoutError> {
    validate_signers(signers)?;

    if let [member] = signers.members.as_slice() {
        let member = member_memo(allocator, *member)?;
        return Ok(InnerPuzzleMemo::new(
            0,
            restrictions,
            MemoKind::Member(member),
        ));
    }

    let items = sorted_members(signers)
        .into_iter()
        .map(|(_, member)| {
            Ok(InnerPuzzleMemo::new(
                0,
                vec![],
                MemoKind::Member(member_memo(allocator, member)?),
            ))
        })
        .collect::<Result<Vec<_>, VaultLayoutError>>()?;

    Ok(InnerPuzzleMemo::new(
        0,
        restrictions,
        MemoKind::MofN(MofNMemo::new(signers.threshold, items)),
    ))
}

/// Reads a vault coin's memos, and accepts them only if they rebuild its inner puzzle hash. Anyone
/// can write a memo, so nothing it says can be trusted otherwise.
pub fn read_vault_memos(
    allocator: &mut Allocator,
    memos: NodePtr,
    inner_puzzle_hash: Bytes32,
) -> Result<VaultLayout, VaultLayoutError> {
    let memo = parse_memo(allocator, memos)?;

    if !memo.verify(inner_puzzle_hash.into()) {
        return Err(VaultLayoutError::HashMismatch);
    }

    let (custody, recovery) = top_level_sides(&memo)?;
    let ctx = MipsMemoContext::default();

    let [restriction] = recovery.restrictions.as_slice() else {
        return Err(VaultLayoutError::UnsupportedMemo);
    };

    let is_recovering = matches!(
        restriction.parse(allocator, &ctx),
        Some(ParsedRestriction::Timelock(..))
    );

    let layout = if is_recovering {
        VaultLayout::Recovering(Box::new(read_recovery(allocator, custody, recovery)?))
    } else {
        VaultLayout::Active(read_active(allocator, custody, recovery)?)
    };

    // Whatever was left out above, or misread, changes the hash.
    if vault_layout_hashes(&layout)?.inner_puzzle_hash != inner_puzzle_hash.into() {
        return Err(VaultLayoutError::HashMismatch);
    }

    Ok(layout)
}

/// Like [`read_vault_memos`], for memos which are still serialized.
pub fn read_vault_memo_bytes(
    allocator: &mut Allocator,
    memos: &[u8],
    inner_puzzle_hash: Bytes32,
) -> Result<VaultLayout, VaultLayoutError> {
    if memos.len() > MAX_VAULT_MEMO_SIZE {
        return Err(VaultLayoutError::MemoTooLarge);
    }

    let memos = node_from_bytes(allocator, memos)?;
    read_vault_memos(allocator, memos, inner_puzzle_hash)
}

/// The inner puzzle hash that a vault coin's memos are for. It's only a claim, for finding the
/// layout of a coin whose inner puzzle hasn't been revealed. The coin's puzzle hash has to match.
pub fn claimed_inner_puzzle_hash(allocator: &Allocator, memos: NodePtr) -> Option<Bytes32> {
    parse_memo(allocator, memos)
        .ok()?
        .try_inner_puzzle_hash()
        .ok()
        .map(Into::into)
}

fn parse_memo(allocator: &Allocator, memos: NodePtr) -> Result<MipsMemo, VaultLayoutError> {
    let (memo, _) = <(NodePtr, NodePtr)>::from_clvm(allocator, memos)?;
    Ok(MipsMemo::from_clvm_bounded(allocator, memo)?)
}

fn top_level_sides(
    memo: &MipsMemo,
) -> Result<(&InnerPuzzleMemo, &InnerPuzzleMemo), VaultLayoutError> {
    let top = &memo.inner_puzzle;

    if let MemoKind::MofN(sides) = &top.kind
        && let [custody, recovery] = sides.items.as_slice()
        && sides.required == 1
        && top.nonce == 0
        && top.restrictions.is_empty()
        && custody.restrictions.is_empty()
        && recovery.nonce == 0
    {
        Ok((custody, recovery))
    } else {
        Err(VaultLayoutError::UnsupportedMemo)
    }
}

fn read_active(
    allocator: &Allocator,
    custody: &InnerPuzzleMemo,
    recovery: &InnerPuzzleMemo,
) -> Result<VaultConfig, VaultLayoutError> {
    let ctx = MipsMemoContext::default();

    let [restriction] = recovery.restrictions.as_slice() else {
        return Err(VaultLayoutError::UnsupportedMemo);
    };

    let Some(ParsedRestriction::EnforceDelegatedPuzzleWrappers(_, wrappers)) =
        restriction.parse(allocator, &ctx)
    else {
        return Err(VaultLayoutError::UnsupportedMemo);
    };

    let mut wait = None;
    let mut version = VaultVersion::Legacy;

    for wrapper in wrappers {
        match wrapper.parse(allocator, &ctx) {
            Some(ParsedWrapper::Force1of2RestrictedVariable(_, restrictions)) => {
                let [restriction] = restrictions.as_slice() else {
                    return Err(VaultLayoutError::UnsupportedMemo);
                };

                let Some(ParsedRestriction::Timelock(timelock)) =
                    restriction.parse(allocator, &ctx)
                else {
                    return Err(VaultLayoutError::UnsupportedMemo);
                };

                if wait.replace(timelock.seconds).is_some() {
                    return Err(VaultLayoutError::UnsupportedMemo);
                }
            }
            Some(ParsedWrapper::ForceSingletonRecreation) => {
                version = VaultVersion::ForceSingletonRecreation;
            }
            // The rest are always the same, which rebuilding the hash checks.
            _ => {}
        }
    }

    Ok(VaultConfig {
        custody: read_signers(allocator, custody)?,
        recovery: read_signers(allocator, recovery)?,
        wait: wait.ok_or(VaultLayoutError::UnsupportedMemo)?,
        version,
    })
}

fn read_recovery(
    allocator: &mut Allocator,
    custody: &InnerPuzzleMemo,
    finish: &InnerPuzzleMemo,
) -> Result<VaultRecoveryConfig, VaultLayoutError> {
    let (conditions, is_sealed) = match &finish.kind {
        MemoKind::Member(member) => (quoted_conditions(allocator, member)?, false),
        MemoKind::MofN(m_of_n) => (sealed_conditions(allocator, m_of_n)?, true),
    };

    let (quote, conditions) = <(u8, Vec<Condition<NodePtr>>)>::from_clvm(allocator, conditions)?;

    if quote != 1 {
        return Err(VaultLayoutError::UnsupportedMemo);
    }

    let mut create_coin = None;
    let mut wait = None;
    let mut asserted_amount = None;

    // Anything unexpected would happen when the recovery finishes, so it can't be ignored.
    for condition in conditions {
        match condition {
            Condition::CreateCoin(condition) if create_coin.is_none() => {
                create_coin = Some(condition);
            }
            Condition::AssertSecondsRelative(condition) if wait.is_none() => {
                wait = Some(condition.seconds);
            }
            Condition::AssertMyAmount(condition) if asserted_amount.is_none() => {
                asserted_amount = Some(condition.amount);
            }
            _ => return Err(VaultLayoutError::UnsupportedMemo),
        }
    }

    let (Some(create_coin), Some(wait)) = (create_coin, wait) else {
        return Err(VaultLayoutError::UnsupportedMemo);
    };

    let Memos::Some(memos) = create_coin.memos else {
        return Err(VaultLayoutError::UnsupportedMemo);
    };

    let memo = parse_memo(allocator, memos)?;

    if !memo.verify(create_coin.puzzle_hash.into()) {
        return Err(VaultLayoutError::HashMismatch);
    }

    let (target_custody, target_recovery) = top_level_sides(&memo)?;

    Ok(VaultRecoveryConfig {
        custody: read_signers(allocator, custody)?,
        wait,
        version: if asserted_amount.is_some() {
            VaultVersion::ForceSingletonRecreation
        } else {
            VaultVersion::Legacy
        },
        target: read_active(allocator, target_custody, target_recovery)?,
        amount: create_coin.amount,
        is_sealed,
    })
}

/// The member that turns the vault into the target, next to the one that rules out anything else.
fn sealed_conditions(
    allocator: &Allocator,
    m_of_n: &MofNMemo,
) -> Result<NodePtr, VaultLayoutError> {
    let ctx = MipsMemoContext::default();
    let mut conditions = None;
    let mut is_sealed = false;

    if m_of_n.required != 2 || m_of_n.items.len() != 2 {
        return Err(VaultLayoutError::UnsupportedMemo);
    }

    for item in &m_of_n.items {
        let MemoKind::Member(member) = &item.kind else {
            return Err(VaultLayoutError::UnsupportedMemo);
        };

        if let Some(ParsedMember::FixedPuzzle(fixed)) = member.parse(allocator, &ctx) {
            is_sealed = fixed == FixedPuzzleMember::new(empty_puzzle_hash());
        } else {
            conditions = Some(quoted_conditions(allocator, member)?);
        }
    }

    conditions
        .filter(|_| is_sealed)
        .ok_or(VaultLayoutError::UnsupportedMemo)
}

/// A member whose memo is its whole puzzle.
fn quoted_conditions(
    allocator: &Allocator,
    member: &MemberMemo,
) -> Result<NodePtr, VaultLayoutError> {
    match member.parse(allocator, &MipsMemoContext::default()) {
        Some(ParsedMember::Custom(puzzle)) => Ok(puzzle),
        _ => Err(VaultLayoutError::UnsupportedMemo),
    }
}

/// Reads the members of a side. Its restrictions are left to the caller.
fn read_signers(
    allocator: &Allocator,
    memo: &InnerPuzzleMemo,
) -> Result<VaultSigners, VaultLayoutError> {
    if memo.nonce != 0 {
        return Err(VaultLayoutError::UnsupportedMemo);
    }

    let m_of_n = match &memo.kind {
        MemoKind::Member(member) => {
            return Ok(VaultSigners::single(read_member(allocator, member)?));
        }
        MemoKind::MofN(m_of_n) => m_of_n,
    };

    if !(2..=MAX_VAULT_MEMBERS).contains(&m_of_n.items.len()) {
        return Err(VaultLayoutError::UnsupportedMemo);
    }

    let members = m_of_n
        .items
        .iter()
        .map(|item| match &item.kind {
            MemoKind::Member(member) if item.nonce == 0 && item.restrictions.is_empty() => {
                read_member(allocator, member)
            }
            _ => Err(VaultLayoutError::UnsupportedMemo),
        })
        .collect::<Result<_, _>>()?;

    Ok(VaultSigners::new(members, m_of_n.required))
}

fn read_member(
    allocator: &Allocator,
    member: &MemberMemo,
) -> Result<VaultMember, VaultLayoutError> {
    Ok(match member.parse(allocator, &MipsMemoContext::default()) {
        Some(ParsedMember::Bls(member)) => VaultMember::Bls {
            public_key: member.public_key,
            puzzle_signed: false,
        },
        Some(ParsedMember::BlsPuzzleAssert(member)) => VaultMember::Bls {
            public_key: member.public_key,
            puzzle_signed: true,
        },
        Some(ParsedMember::R1(member)) => VaultMember::Secp256r1 {
            public_key: member.public_key,
            puzzle_signed: false,
        },
        Some(ParsedMember::R1PuzzleAssert(member)) => VaultMember::Secp256r1 {
            public_key: member.public_key,
            puzzle_signed: true,
        },
        Some(ParsedMember::K1(member)) => VaultMember::Secp256k1 {
            public_key: member.public_key,
            puzzle_signed: false,
        },
        Some(ParsedMember::K1PuzzleAssert(member)) => VaultMember::Secp256k1 {
            public_key: member.public_key,
            puzzle_signed: true,
        },
        Some(ParsedMember::Passkey(member)) => VaultMember::Passkey {
            public_key: member.public_key,
            puzzle_signed: false,
        },
        Some(ParsedMember::PasskeyPuzzleAssert(member)) => VaultMember::Passkey {
            public_key: member.public_key,
            puzzle_signed: true,
        },
        Some(ParsedMember::Singleton(member)) => VaultMember::Singleton {
            launcher_id: member.singleton_struct.launcher_id,
            puzzle_signed: false,
        },
        Some(ParsedMember::SingletonWithMode(member))
            if member.mode == VAULT_FAST_FORWARD_MESSAGE_MODE =>
        {
            VaultMember::Singleton {
                launcher_id: member.singleton_struct.launcher_id,
                puzzle_signed: true,
            }
        }
        _ => return Err(VaultLayoutError::UnsupportedMemo),
    })
}
