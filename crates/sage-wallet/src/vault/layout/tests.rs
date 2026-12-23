//! `vectors.json` has the layouts that other wallets use, made with the JavaScript build of the
//! Wallet SDK rather than this code. Each vault's keys are in [`fixture`].

use chia_wallet_sdk::{
    clvmr::serde::node_to_bytes,
    driver::{P2ConditionsOrSingleton, vault_recovery_delegated_puzzle_hash},
    test::BlsPair,
    types::puzzles::AddDelegatedPuzzleWrapper,
};
use hex_literal::hex;
use serde::Deserialize;

use super::*;

const VERSIONS: [&str; 3] = [
    "LEGACY",
    "FORCE_SINGLETON_RECREATION",
    "FAST_FORWARD_SINGLETON_MEMBERS",
];

const R1_A: [u8; 33] = hex!("036caa4b6d2d53dc40179e97eeaeb837086d3c22d9aaf0ad73588629c411fc425b");
const R1_B: [u8; 33] = hex!("0341d9d28026325677be1fdaafb0bca8108181e412db9d694ff39e85f0a82664da");
const PASSKEY: [u8; 33] =
    hex!("039a3f08c5f2fa6628afc86382bf519cbdcc26a47261e2b5c45c5f9470e5e20c0e");
const K1: [u8; 33] = hex!("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798");
const BLS_A: [u8; 48] = hex!(
    "91c6ab26e047e4235d1cce5d09b536da5501297e9ccbc146a794612e6a3bb880cc4d3ad79a7760ae35b34324cc255dc4"
);
const BLS_B: [u8; 48] = hex!(
    "97f1d3a73197d7942695638c4fa9ac0fc3688c4f9774b905a14e3a3f171bac586c55e83ff97a1aeffb3af00adb22c6bb"
);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vectors {
    launcher_id: String,
    vaults: Vec<VaultVector>,
    p2_singletons: Vec<P2SingletonVector>,
    p2_conditions_or_singleton: P2ConditionsOrSingletonVector,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultVector {
    name: String,
    version: String,
    state: String,
    #[serde(default)]
    sealed: bool,
    amount: Option<String>,
    inner_puzzle_hash: String,
    memo: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct P2SingletonVector {
    nonce: u32,
    puzzle_hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct P2ConditionsOrSingletonVector {
    nonce: usize,
    fixed_conditions_hash: String,
    puzzle_hash: String,
}

fn vectors() -> Vectors {
    serde_json::from_str(include_str!("vectors.json")).expect("invalid vectors")
}

fn bytes32(hex: &str) -> Bytes32 {
    Bytes32::new(hex::decode(hex).unwrap().try_into().unwrap())
}

fn bls(bytes: [u8; 48], puzzle_signed: bool) -> VaultMember {
    VaultMember::Bls {
        public_key: PublicKey::from_bytes(&bytes).unwrap(),
        puzzle_signed,
    }
}

fn r1(bytes: [u8; 33]) -> VaultMember {
    VaultMember::Secp256r1 {
        public_key: R1PublicKey::from_bytes(&bytes).unwrap(),
        puzzle_signed: true,
    }
}

fn k1(bytes: [u8; 33]) -> VaultMember {
    VaultMember::Secp256k1 {
        public_key: K1PublicKey::from_bytes(&bytes).unwrap(),
        puzzle_signed: true,
    }
}

fn passkey() -> VaultMember {
    VaultMember::Passkey {
        public_key: R1PublicKey::from_bytes(&PASSKEY).unwrap(),
        puzzle_signed: true,
    }
}

fn fixture(name: &str, version: &str) -> VaultConfig {
    let recovery_key = bls(BLS_A, false);
    let vault = |byte| VaultMember::Singleton {
        launcher_id: Bytes32::new([byte; 32]),
        puzzle_signed: version == "FAST_FORWARD_SINGLETON_MEMBERS",
    };

    let (everyday, recovery, wait) = match name {
        "oneOfOne" => (
            VaultSigners::single(r1(R1_A)),
            VaultSigners::single(recovery_key),
            3600,
        ),
        "mixedMofN" => (
            VaultSigners::new(vec![r1(R1_A), passkey(), vault(0x21)], 2),
            VaultSigners::new(vec![recovery_key, r1(R1_B), vault(0x22)], 2),
            7200,
        ),
        "nestedVaults" => (
            VaultSigners::new(vec![vault(0x31), vault(0x32)], 1),
            VaultSigners::single(vault(0x33)),
            10_800,
        ),
        "custodyWithPasskey" => (
            VaultSigners::single(passkey()),
            VaultSigners::single(recovery_key),
            86_400,
        ),
        "k1Custody" => (
            VaultSigners::new(vec![k1(K1), r1(R1_A)], 1),
            VaultSigners::single(k1(K1)),
            60,
        ),
        "sage" => (
            VaultSigners::single(bls(BLS_B, true)),
            VaultSigners::single(recovery_key),
            43_200,
        ),
        "sageTwoOfThree" => (
            VaultSigners::new(vec![bls(BLS_B, true), bls(BLS_A, true), r1(R1_A)], 2),
            VaultSigners::single(recovery_key),
            43_200,
        ),
        _ => panic!("unknown fixture {name}"),
    };

    VaultConfig {
        everyday,
        recovery,
        wait,
        version: match version {
            "LEGACY" => VaultVersion::Legacy,
            _ => VaultVersion::ForceSingletonRecreation,
        },
    }
}

fn recovering(name: &str, version: &str, is_sealed: bool) -> VaultRecoveryConfig {
    let config = fixture(name, version);

    VaultRecoveryConfig {
        everyday: config.everyday,
        wait: config.wait,
        version: config.version,
        target: fixture("mixedMofN", version),
        amount: 1,
        is_sealed,
    }
}

/// Memos list members in the order of their hashes.
fn sorted_signers(signers: &VaultSigners) -> VaultSigners {
    VaultSigners::new(
        sorted_members(signers)
            .into_iter()
            .map(|(_, member)| member)
            .collect(),
        signers.threshold,
    )
}

fn sorted_config(config: &VaultConfig) -> VaultConfig {
    VaultConfig {
        everyday: sorted_signers(&config.everyday),
        recovery: sorted_signers(&config.recovery),
        ..config.clone()
    }
}

fn sorted_layout(layout: &VaultLayout) -> VaultLayout {
    match layout {
        VaultLayout::Active(config) => VaultLayout::Active(sorted_config(config)),
        VaultLayout::Recovering(config) => VaultLayout::Recovering(Box::new(VaultRecoveryConfig {
            everyday: sorted_signers(&config.everyday),
            target: sorted_config(&config.target),
            ..config.as_ref().clone()
        })),
    }
}

/// A layout's serialized memos and inner puzzle hash.
fn build(layout: &VaultLayout) -> Result<(Vec<u8>, Bytes32), VaultLayoutError> {
    let mut allocator = Allocator::new();

    let built = match layout {
        VaultLayout::Active(config) => build_vault(&mut allocator, config)?,
        VaultLayout::Recovering(config) => build_vault_recovery(&mut allocator, config)?.0,
    };

    assert_eq!(built.hashes, vault_layout_hashes(layout)?);

    Ok((
        node_to_bytes(&allocator, built.memos)?,
        built.hashes.inner_puzzle_hash.into(),
    ))
}

fn read(memos: &[u8], inner_puzzle_hash: Bytes32) -> Result<VaultLayout, VaultLayoutError> {
    read_vault_memo_bytes(&mut Allocator::new(), memos, inner_puzzle_hash)
}

/// Reads a memo that was put together by hand, by the hash that it says it has.
fn read_memo(
    allocator: &mut Allocator,
    inner_puzzle: InnerPuzzleMemo,
) -> Result<VaultLayout, VaultLayoutError> {
    let memo = MipsMemo::new(inner_puzzle);
    let inner_puzzle_hash = memo.inner_puzzle_hash().into();
    let memos = vec![memo].to_clvm(allocator)?;
    read_vault_memos(allocator, memos, inner_puzzle_hash)
}

fn one_of_two(everyday: InnerPuzzleMemo, recovery: InnerPuzzleMemo) -> InnerPuzzleMemo {
    InnerPuzzleMemo::new(
        0,
        vec![],
        MemoKind::MofN(MofNMemo::new(1, vec![everyday, recovery])),
    )
}

#[test]
fn test_vault_vectors() -> anyhow::Result<()> {
    let vectors = vectors();
    assert_eq!(vectors.vaults.len(), 39);

    for vector in vectors.vaults {
        let name = format!(
            "{} {} {} sealed={}",
            vector.name, vector.version, vector.state, vector.sealed
        );

        let layout = match vector.state.as_str() {
            "active" => VaultLayout::Active(fixture(&vector.name, &vector.version)),
            "recovering" => VaultLayout::Recovering(Box::new(VaultRecoveryConfig {
                amount: vector.amount.expect("missing amount").parse()?,
                ..recovering(&vector.name, &vector.version, vector.sealed)
            })),
            state => panic!("unknown state {state}"),
        };

        let (memos, inner_puzzle_hash) = build(&layout)?;
        assert_eq!(
            inner_puzzle_hash,
            bytes32(&vector.inner_puzzle_hash),
            "{name}"
        );
        assert_eq!(hex::encode(&memos), vector.memo, "{name}");

        let layout = sorted_layout(&layout);
        assert_eq!(read(&memos, inner_puzzle_hash)?, layout, "{name}");
        assert_eq!(build(&layout)?, (memos, inner_puzzle_hash), "{name}");
    }

    Ok(())
}

#[test]
fn test_address_vectors() {
    let vectors = vectors();
    let launcher_id = bytes32(&vectors.launcher_id);

    for vector in vectors.p2_singletons {
        assert_eq!(
            vault_p2_puzzle_hash(launcher_id, vector.nonce),
            bytes32(&vector.puzzle_hash)
        );
    }

    let vector = vectors.p2_conditions_or_singleton;
    let p2 = P2ConditionsOrSingleton::new(
        launcher_id,
        vector.nonce,
        bytes32(&vector.fixed_conditions_hash),
    );
    assert_eq!(p2.tree_hash(), bytes32(&vector.puzzle_hash).into());
}

#[test]
fn test_member_order_does_not_matter() -> anyhow::Result<()> {
    let config = fixture("mixedMofN", "LEGACY");
    let mut reversed = config.clone();
    reversed.everyday.members.reverse();
    reversed.recovery.members.reverse();

    // The chain has them in an order of its own, so the config that's read from it has to be equal.
    assert_ne!(config.everyday.members, reversed.everyday.members);
    assert_eq!(config, reversed);

    reversed.everyday.members[0] = reversed.everyday.members[1];
    assert_ne!(config, reversed);
    reversed.everyday = config.everyday.clone();

    assert_eq!(
        build(&VaultLayout::Active(config))?,
        build(&VaultLayout::Active(reversed))?
    );

    Ok(())
}

/// The recovery key signs a delegated puzzle that's wrapped in these.
#[test]
fn test_recovery_restrictions_match_the_sdk() {
    let delegated_puzzle_hash = Bytes32::new([7; 32]);
    let everyday_hash = TreeHash::new([8; 32]);

    for version in [VaultVersion::Legacy, VaultVersion::ForceSingletonRecreation] {
        let wrapped = recovery_restrictions(everyday_hash, 100, version)
            .into_iter()
            .rev()
            .fold(
                TreeHash::from(delegated_puzzle_hash),
                |wrapped, restriction| {
                    AddDelegatedPuzzleWrapper::new(restriction.puzzle_hash, wrapped)
                        .curry_tree_hash()
                },
            );

        assert_eq!(
            Bytes32::from(wrapped),
            vault_recovery_delegated_puzzle_hash(
                delegated_puzzle_hash,
                everyday_hash.into(),
                100,
                version,
            )
        );
    }
}

/// Finishing needs no signature, so what it can do has to be decided by the layout.
#[test]
fn test_sealing_changes_the_layout() -> anyhow::Result<()> {
    for version in VERSIONS {
        let mut allocator = Allocator::new();
        let (sealed, sealed_finish) =
            build_vault_recovery(&mut allocator, &recovering("sage", version, true))?;
        let (open, open_finish) =
            build_vault_recovery(&mut allocator, &recovering("sage", version, false))?;

        assert_eq!(sealed_finish.conditions_hash, open_finish.conditions_hash);
        assert_eq!(open_finish.member_hash, open_finish.conditions_hash);
        assert_eq!(
            sealed_finish.member_hash,
            MofN::new(2, sealed_finish.sealed_items()).inner_puzzle_hash()
        );
        assert_ne!(sealed.hashes, open.hashes);
    }

    Ok(())
}

#[test]
fn test_claimed_inner_puzzle_hash() -> anyhow::Result<()> {
    let mut allocator = Allocator::new();
    let built = build_vault(&mut allocator, &fixture("sage", "LEGACY"))?;

    assert_eq!(
        claimed_inner_puzzle_hash(&allocator, built.memos),
        Some(built.hashes.inner_puzzle_hash.into())
    );
    assert_eq!(claimed_inner_puzzle_hash(&allocator, NodePtr::NIL), None);

    Ok(())
}

#[test]
fn test_memos_for_another_vault_are_rejected() -> anyhow::Result<()> {
    let (memos, _) = build(&VaultLayout::Active(fixture("mixedMofN", "LEGACY")))?;

    for (name, version) in [
        ("oneOfOne", "LEGACY"),
        ("mixedMofN", "FORCE_SINGLETON_RECREATION"),
        ("mixedMofN", "FAST_FORWARD_SINGLETON_MEMBERS"),
    ] {
        let (_, other) = build(&VaultLayout::Active(fixture(name, version)))?;
        assert!(matches!(
            read(&memos, other),
            Err(VaultLayoutError::HashMismatch)
        ));
    }

    Ok(())
}

/// Each part of a memo has its own puzzle hash next to what it reveals, so a memo can have the right
/// hash and still lie about its keys.
#[test]
fn test_tampered_memos_are_rejected() -> anyhow::Result<()> {
    let (memos, inner_puzzle_hash) = build(&VaultLayout::Active(fixture("oneOfOne", "LEGACY")))?;
    let memos = hex::encode(&memos);

    for (name, tampered) in [
        (
            "everyday key",
            memos.replace(&hex::encode(R1_A), &hex::encode(R1_B)),
        ),
        (
            "recovery key",
            memos.replace(&hex::encode(BLS_A), &hex::encode(BLS_B)),
        ),
        ("wait", memos.replace("ff820e1080", "ff820e1180")),
        (
            "nonce",
            memos.replacen("ffff80ff80ff01", "ffff01ff80ff01", 1),
        ),
    ] {
        assert_ne!(tampered, memos, "{name}");
        assert!(
            read(&hex::decode(tampered)?, inner_puzzle_hash).is_err(),
            "{name}"
        );
    }

    Ok(())
}

#[test]
fn test_malformed_memos_are_rejected() -> anyhow::Result<()> {
    let mut allocator = Allocator::new();

    let hint = vec![Bytes32::new([0x99; 32])].to_clvm(&mut allocator)?;
    let garbage = vec![("CHIP-0043".to_string(), (1, (2, 3)))].to_clvm(&mut allocator)?;

    for memos in [NodePtr::NIL, hint, garbage] {
        assert!(read_vault_memos(&mut allocator, memos, Bytes32::new([1; 32])).is_err());
    }

    assert!(matches!(
        read(&vec![0x80; MAX_VAULT_MEMO_SIZE + 1], Bytes32::default()),
        Err(VaultLayoutError::MemoTooLarge)
    ));

    let mut inner_puzzle = InnerPuzzleMemo::new(
        0,
        vec![],
        MemoKind::Member(MemberMemo::new(Bytes32::default(), NodePtr::NIL)),
    );

    for _ in 0..100 {
        inner_puzzle = InnerPuzzleMemo::new(
            0,
            vec![],
            MemoKind::MofN(MofNMemo::new(1, vec![inner_puzzle])),
        );
    }

    assert!(matches!(
        read_memo(&mut allocator, inner_puzzle),
        Err(VaultLayoutError::Driver(DriverError::MipsMemoTooDeep))
    ));

    Ok(())
}

/// A recovery that leads to another recovery isn't something Sage can show or finish.
#[test]
fn test_recovery_to_a_recovery_is_rejected() -> anyhow::Result<()> {
    let mut allocator = Allocator::new();
    let config = recovering("oneOfOne", "LEGACY", true);
    let (target, _) = build_vault_recovery(&mut allocator, &config)?;
    let finish = build_finish(&mut allocator, &config, &target)?;

    let everyday = signers_memo(&mut allocator, &config.everyday, vec![])?;
    let wait = RestrictionMemo::timelock(&mut allocator, config.wait, true)?;
    let finish = MemberMemo::new(finish.conditions_hash.into(), finish.conditions);
    let recovery = InnerPuzzleMemo::new(0, vec![wait], MemoKind::Member(finish));

    assert!(matches!(
        read_memo(&mut allocator, one_of_two(everyday, recovery)),
        Err(VaultLayoutError::UnsupportedMemo)
    ));

    Ok(())
}

/// A finish that does anything besides become the target would do it without anyone's signature.
#[test]
fn test_finish_with_more_conditions_is_rejected() -> anyhow::Result<()> {
    let mut allocator = Allocator::new();
    let config = recovering("sage", "FORCE_SINGLETON_RECREATION", false);
    let target = build_vault(&mut allocator, &config.target)?;

    let conditions = Conditions::new()
        .create_coin(
            target.hashes.inner_puzzle_hash.into(),
            1,
            Memos::Some(target.memos),
        )
        .assert_seconds_relative(config.wait)
        .assert_my_amount(1);

    for (conditions, is_accepted) in [
        (conditions.clone(), true),
        (
            conditions
                .clone()
                .create_coin(Bytes32::default(), 0, Memos::None),
            false,
        ),
        (conditions.clone().reserve_fee(1), false),
        (
            conditions.send_message(0x17, Bytes::default(), vec![]),
            false,
        ),
    ] {
        let everyday = signers_memo(&mut allocator, &config.everyday, vec![])?;
        let wait = RestrictionMemo::timelock(&mut allocator, config.wait, true)?;
        let puzzle = clvm_quote!(conditions).to_clvm(&mut allocator)?;
        let finish = MemberMemo::new(tree_hash(&allocator, puzzle).into(), puzzle);
        let recovery = InnerPuzzleMemo::new(0, vec![wait], MemoKind::Member(finish));

        let result = read_memo(&mut allocator, one_of_two(everyday, recovery));
        assert_eq!(result.is_ok(), is_accepted, "{result:?}");
    }

    Ok(())
}

/// A memo can be honest about a puzzle that isn't quite a vault's.
#[test]
fn test_other_layouts_are_rejected() -> anyhow::Result<()> {
    let mut allocator = Allocator::new();
    let config = fixture("mixedMofN", "FORCE_SINGLETON_RECREATION");
    let hashes = vault_hashes(&config)?;

    // Starting a recovery could send messages.
    let everyday = signers_memo(&mut allocator, &config.everyday, vec![])?;
    let wait = RestrictionMemo::timelock(&mut allocator, config.wait, true)?;
    let wrappers = vec![
        WrapperMemo::force_1_of_2_restricted_variable(
            &mut allocator,
            hashes.everyday_hash.into(),
            0,
            vec![wait],
        )?,
        WrapperMemo::prevent_multiple_create_coins(),
        WrapperMemo::force_singleton_recreation(),
    ];
    let restriction =
        RestrictionMemo::enforce_delegated_puzzle_wrappers(&mut allocator, &wrappers)?;
    let recovery = signers_memo(&mut allocator, &config.recovery, vec![restriction])?;

    assert!(matches!(
        read_memo(&mut allocator, one_of_two(everyday.clone(), recovery)),
        Err(VaultLayoutError::HashMismatch)
    ));

    // The recovery side isn't restricted at all.
    let recovery = signers_memo(&mut allocator, &config.recovery, vec![])?;
    assert!(matches!(
        read_memo(&mut allocator, one_of_two(everyday, recovery)),
        Err(VaultLayoutError::UnsupportedMemo)
    ));

    // There's no recovery side.
    let everyday = signers_memo(&mut allocator, &config.everyday, vec![])?;
    assert!(matches!(
        read_memo(&mut allocator, everyday),
        Err(VaultLayoutError::UnsupportedMemo)
    ));

    Ok(())
}

#[test]
fn test_invalid_configs() {
    let config = fixture("mixedMofN", "LEGACY");

    for threshold in [0, 4] {
        let mut config = config.clone();
        config.everyday.threshold = threshold;
        assert!(matches!(
            vault_hashes(&config),
            Err(VaultLayoutError::InvalidSigners)
        ));
    }

    let many = (0..=MAX_VAULT_MEMBERS as u64)
        .map(|index| VaultMember::everyday(BlsPair::new(index).pk))
        .collect();

    for members in [vec![], many] {
        let config = VaultConfig {
            recovery: VaultSigners::new(members, 1),
            ..config.clone()
        };
        assert!(matches!(
            vault_hashes(&config),
            Err(VaultLayoutError::InvalidSigners)
        ));
    }

    // One key would be enough for a 2 of 2.
    let repeated = VaultConfig {
        everyday: VaultSigners::new(vec![bls(BLS_A, true), bls(BLS_A, true)], 2),
        ..config.clone()
    };
    assert!(matches!(
        vault_hashes(&repeated),
        Err(VaultLayoutError::DuplicateMember)
    ));

    for wait in [0, u64::MAX] {
        assert!(matches!(
            vault_hashes(&VaultConfig {
                wait,
                ..config.clone()
            }),
            Err(VaultLayoutError::InvalidWait)
        ));
    }

    // Only the original version is tied to a single mojo.
    for (version, amount, is_valid) in [
        ("LEGACY", 1, true),
        ("LEGACY", 3, false),
        ("FORCE_SINGLETON_RECREATION", 3, true),
        ("FORCE_SINGLETON_RECREATION", 2, false),
        ("FORCE_SINGLETON_RECREATION", 0, false),
    ] {
        let layout = VaultLayout::Recovering(Box::new(VaultRecoveryConfig {
            amount,
            ..recovering("sage", version, true)
        }));
        assert_eq!(vault_layout_hashes(&layout).is_ok(), is_valid);
    }
}
