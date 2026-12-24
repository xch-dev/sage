use chia_wallet_sdk::prelude::*;
use sage_api::{
    VaultFinishOption, VaultInfo, VaultKeyGroup, VaultKeyInfo, VaultKeyKind, VaultKeyRole,
    VaultRecoveryInfo, VaultSetup, VaultState,
};
use sage_config::VaultKey;
use sage_database::{VaultConfig, VaultLayout, VaultMember, VaultRecoveryOrigin, VaultSigners};

use crate::{Error, Result, encode_vault_id};

/// The path of the vault keys that are derived from a wallet's master key. Every step is hardened,
/// since a vault's keys end up on chain, and an unhardened one would lead to the wallet's addresses.
const VAULT_KEY_PATH: [u32; 3] = [12381, 8444, 12];

/// How many keys of each wallet are tried when looking for a vault's keys.
pub const VAULT_KEY_SEARCH_COUNT: u32 = 20;

/// An everyday key for a vault that's backed up by a wallet's words, without being the wallet's key.
pub fn derive_vault_key(master_sk: &SecretKey, index: u32) -> SecretKey {
    VAULT_KEY_PATH
        .into_iter()
        .chain([index])
        .fold(master_sk.clone(), |key, step| key.derive_hardened(step))
}

/// Finds the derivation index of whichever of the keys comes from this master key.
pub fn find_derived_vault_keys(
    master_sk: &SecretKey,
    public_keys: &[PublicKey],
) -> Vec<(u32, PublicKey)> {
    (0..VAULT_KEY_SEARCH_COUNT)
        .map(|index| (index, derive_vault_key(master_sk, index).public_key()))
        .filter(|(_, key)| public_keys.contains(key))
        .collect()
}

/// What Sage has for one of a vault's keys, if anything.
pub fn find_vault_key(keys: &[VaultKey], public_key: PublicKey) -> Option<&VaultKey> {
    keys.iter()
        .find(|key| key.public_key.to_bytes() == public_key.to_bytes())
}

/// Every BLS key that could sign for a vault, now or once a running recovery finishes.
pub fn vault_bls_keys(
    config: Option<&VaultConfig>,
    layout: Option<&VaultLayout>,
) -> Vec<PublicKey> {
    let mut keys = Vec::new();

    if let Some(config) = config {
        keys.extend(config.everyday.bls_keys());
        keys.extend(config.recovery.bls_keys());
    }

    if let Some(VaultLayout::Recovering(recovery)) = layout {
        keys.extend(recovery.everyday.bls_keys());
        keys.extend(recovery.target.everyday.bls_keys());
        keys.extend(recovery.target.recovery.bls_keys());
    }

    keys.sort_unstable_by_key(PublicKey::to_bytes);
    keys.dedup();
    keys
}

/// Makes sure that no key is on both sides of a vault, where it could either do more or less than it
/// seems to.
pub fn check_separate_vault_keys(config: &VaultConfig) -> Result<()> {
    if config
        .everyday
        .bls_keys()
        .any(|key| config.recovery.bls_keys().any(|other| other == key))
    {
        return Err(Error::SharedVaultKey);
    }

    Ok(())
}

/// What a key can do in a vault. A key that was only in it before isn't told apart from any other.
pub fn vault_key_role(
    config: Option<&VaultConfig>,
    layout: Option<&VaultLayout>,
    key: PublicKey,
) -> VaultKeyRole {
    let is_in = |signers: &VaultSigners| signers.bls_keys().any(|other| other == key);
    let target = match layout {
        Some(VaultLayout::Recovering(recovery)) => Some(&recovery.target),
        _ => None,
    };

    if config.is_some_and(|config| is_in(&config.everyday))
        || layout.is_some_and(|layout| is_in(layout.everyday()))
        || target.is_some_and(|target| is_in(&target.everyday))
    {
        VaultKeyRole::Everyday
    } else if target.is_some_and(|target| is_in(&target.recovery)) {
        VaultKeyRole::Recovery
    } else if config.is_some_and(|config| is_in(&config.recovery)) {
        if target.is_some() {
            VaultKeyRole::ReplacedRecovery
        } else {
            VaultKeyRole::Recovery
        }
    } else {
        VaultKeyRole::None
    }
}

fn vault_key_group(signers: &VaultSigners, keys: &[VaultKey]) -> Result<VaultKeyGroup> {
    let mut infos = Vec::new();
    let mut available = Vec::new();

    for member in &signers.members {
        let (kind, key, fingerprint) = match *member {
            VaultMember::Bls { public_key, .. } => {
                let fingerprint = find_vault_key(keys, public_key).map(|key| key.fingerprint);

                if fingerprint.is_some() {
                    available.push(public_key);
                }

                (
                    VaultKeyKind::Bls,
                    hex::encode(public_key.to_bytes()),
                    fingerprint,
                )
            }
            VaultMember::Secp256r1 { public_key, .. } => (
                VaultKeyKind::Secp256r1,
                hex::encode(public_key.to_bytes()),
                None,
            ),
            VaultMember::Secp256k1 { public_key, .. } => (
                VaultKeyKind::Secp256k1,
                hex::encode(public_key.to_bytes()),
                None,
            ),
            VaultMember::Passkey { public_key, .. } => (
                VaultKeyKind::Passkey,
                hex::encode(public_key.to_bytes()),
                None,
            ),
            VaultMember::Singleton { launcher_id, .. } => {
                (VaultKeyKind::Vault, encode_vault_id(launcher_id)?, None)
            }
        };

        infos.push(VaultKeyInfo {
            kind,
            key,
            is_puzzle_signed: member.is_puzzle_signed(),
            fingerprint,
        });
    }

    Ok(VaultKeyGroup {
        keys: infos,
        threshold: signers.threshold.try_into()?,
        can_sign: signers.can_sign_with(&available),
    })
}

pub fn vault_setup(config: &VaultConfig, keys: &[VaultKey]) -> Result<VaultSetup> {
    Ok(VaultSetup {
        everyday: vault_key_group(&config.everyday, keys)?,
        recovery: vault_key_group(&config.recovery, keys)?,
        recovery_wait: config.wait,
    })
}

/// What's known about a vault on chain, however it was found out.
#[derive(Debug, Clone, Copy)]
pub struct VaultFacts<'a> {
    pub launcher_id: Bytes32,
    /// This says that a recovery is running even if what it leads to isn't known.
    pub state: VaultState,
    pub layout: Option<&'a VaultLayout>,
    /// The layout that the vault has, or had before the recovery.
    pub config: Option<&'a VaultConfig>,
    /// When the newest coin was created.
    pub coin_timestamp: Option<u64>,
    /// Who started the running recovery, if the wallet keeps track of that.
    pub origin: Option<VaultRecoveryOrigin>,
    /// Whether the running recovery can be finished, if that can be told.
    pub is_wait_over: Option<bool>,
}

/// Describes a vault, other than how it makes offers, which only matters if it's open.
pub fn vault_info(facts: VaultFacts<'_>, keys: &[VaultKey]) -> Result<VaultInfo> {
    let recovery = if facts.state == VaultState::Recovering {
        let known = match facts.layout {
            Some(VaultLayout::Recovering(recovery)) => Some(recovery),
            _ => None,
        };
        let wait = known
            .map(|recovery| recovery.wait)
            .or(facts.config.map(|config| config.wait));

        Some(VaultRecoveryInfo {
            started_at: facts.coin_timestamp,
            finishes_at: facts
                .coin_timestamp
                .zip(wait)
                .and_then(|(started_at, wait)| started_at.checked_add(wait)),
            target: known
                .map(|recovery| vault_setup(&recovery.target, keys))
                .transpose()?,
            is_sealed: known.is_some_and(|recovery| recovery.is_sealed),
            is_expected: facts
                .origin
                .is_some_and(|origin| origin != VaultRecoveryOrigin::Unknown),
            is_wait_over: facts.is_wait_over,
            can_stop: known
                .map(|recovery| &recovery.everyday)
                .or(facts.config.map(|config| &config.everyday))
                .is_some_and(|everyday| can_sign_side(everyday, keys)),
            finish: vault_finish_option(facts.layout, facts.config, facts.origin, keys),
        })
    } else {
        None
    };

    Ok(VaultInfo {
        vault_id: encode_vault_id(facts.launcher_id)?,
        launcher_id: hex::encode(facts.launcher_id),
        state: facts.state,
        setup: facts
            .config
            .map(|config| vault_setup(config, keys))
            .transpose()?,
        recovery,
        offer_mode: None,
        operation: None,
        former_keys: Vec::new(),
        stopped_recovery: None,
        can_be_found: None,
    })
}

fn can_sign_side(signers: &VaultSigners, keys: &[VaultKey]) -> bool {
    let available: Vec<PublicKey> = signers
        .bls_keys()
        .filter(|&public_key| find_vault_key(keys, public_key).is_some())
        .collect();

    signers.can_sign_with(&available)
}

/// Whether other keys could sign for this side without any of these.
fn can_others_sign(signers: &VaultSigners, keys: &[VaultKey]) -> bool {
    let ours = signers
        .bls_keys()
        .filter(|&public_key| find_vault_key(keys, public_key).is_some())
        .count();

    signers.members.len() - ours >= signers.threshold
}

/// What finishing the running recovery means with these keys. `config` is what the vault was before
/// the recovery.
pub fn vault_finish_option(
    layout: Option<&VaultLayout>,
    config: Option<&VaultConfig>,
    origin: Option<VaultRecoveryOrigin>,
    keys: &[VaultKey],
) -> VaultFinishOption {
    let Some(VaultLayout::Recovering(recovery)) = layout else {
        return VaultFinishOption::Unknown;
    };

    let target = &recovery.target;
    let can_stop = can_sign_side(&recovery.everyday, keys);
    let can_use = can_sign_side(&target.everyday, keys);

    // Somebody else could have started it to get a key of their own into the vault, next to the ones
    // that Sage has.
    let is_shared = origin != Some(VaultRecoveryOrigin::Sage)
        && (can_others_sign(&target.everyday, keys)
            || config.is_none_or(|config| {
                target.recovery != config.recovery || target.wait < config.wait
            }));
    let is_expected = origin.is_some_and(|origin| origin != VaultRecoveryOrigin::Unknown);

    // Whoever finishes a recovery that isn't sealed decides what else happens, so having the new keys
    // isn't enough to be safe.
    if can_stop && !(can_use && recovery.is_sealed && is_expected && !is_shared) {
        VaultFinishOption::StopInstead
    } else if can_use && is_shared {
        VaultFinishOption::SharedControl
    } else if can_use {
        VaultFinishOption::Available
    } else if can_sign_side(&recovery.target.recovery, keys) {
        VaultFinishOption::RecoverAgain
    } else {
        VaultFinishOption::UnknownKeys
    }
}

#[cfg(test)]
mod tests {
    use bip39::Mnemonic;
    use chia_wallet_sdk::chia::protocol::Bytes48;

    use super::*;

    /// Keys that are already in vaults have to be found again, so neither the path nor how it's
    /// derived can change once vaults use it.
    #[test]
    fn test_derived_vault_keys() -> Result<()> {
        let mnemonic = Mnemonic::from_entropy(&[7; 32])?;
        let master_sk = SecretKey::from_seed(&mnemonic.to_seed(""));

        let keys = [0, 3].map(|index| derive_vault_key(&master_sk, index).public_key());
        assert_eq!(
            keys.map(|key| hex::encode(key.to_bytes())),
            [
                "8a3f180072d0ff7d0f3e20336b8c3577c044ae9b720aa38ef6ee1519283afbe9d3d823ad5568bb26970af2282d8b2b43",
                "ab5020edd9438856e187cc4da32469d9c7e04700122799e4cb6f9c2786823341269c6bfc724202df1b57d24a610cd7d0",
            ]
        );

        assert_eq!(
            find_derived_vault_keys(&master_sk, &keys),
            [(0, keys[0]), (3, keys[1])]
        );
        assert_eq!(
            find_derived_vault_keys(&master_sk, &[master_sk.public_key()]),
            []
        );

        Ok(())
    }

    fn public_key(byte: u8) -> PublicKey {
        SecretKey::from_seed(&[byte; 32]).public_key()
    }

    /// The vault has the everyday key 1 and the recovery key 2 before the recovery.
    fn finish_option(
        target: VaultConfig,
        is_sealed: bool,
        origin: VaultRecoveryOrigin,
        keys: &[u8],
    ) -> VaultFinishOption {
        let config = VaultConfig::new(public_key(1), public_key(2), 60);
        let layout = VaultLayout::Recovering(Box::new(sage_database::VaultRecoveryConfig {
            everyday: config.everyday.clone(),
            wait: config.wait,
            version: config.version,
            target,
            amount: 1,
            is_sealed,
        }));
        let keys: Vec<VaultKey> = keys
            .iter()
            .map(|&byte| VaultKey {
                fingerprint: byte.into(),
                public_key: Bytes48::new(public_key(byte).to_bytes()),
                derivation_index: None,
            })
            .collect();
        vault_finish_option(Some(&layout), Some(&config), Some(origin), &keys)
    }

    #[test]
    fn test_finish_options() {
        use VaultFinishOption::{Available, RecoverAgain, StopInstead, UnknownKeys};
        use VaultRecoveryOrigin::{Acknowledged, Sage, Unknown};

        let option = |is_sealed, origin, keys: &[u8]| {
            let target = VaultConfig::new(public_key(3), public_key(2), 60);
            finish_option(target, is_sealed, origin, keys)
        };

        for origin in [Sage, Acknowledged, Unknown] {
            for (keys, sealed, unsealed) in [
                (
                    [1, 2, 3].as_slice(),
                    // Only the user knows whether the recovery was meant to happen.
                    if origin == Unknown {
                        StopInstead
                    } else {
                        Available
                    },
                    StopInstead,
                ),
                (&[1, 2], StopInstead, StopInstead),
                (&[2, 3], Available, Available),
                (&[2], RecoverAgain, RecoverAgain),
                (&[], UnknownKeys, UnknownKeys),
            ] {
                assert_eq!(option(true, origin, keys), sealed, "{origin:?} {keys:?}");
                assert_eq!(option(false, origin, keys), unsealed, "{origin:?} {keys:?}");
            }
        }

        let config = VaultConfig::new(public_key(1), public_key(2), 60);
        assert_eq!(
            vault_finish_option(None, Some(&config), None, &[]),
            VaultFinishOption::Unknown
        );
    }

    /// Somebody else could start a recovery to the user's own new key and one of theirs.
    #[test]
    fn test_finish_option_with_shared_control() {
        use VaultFinishOption::{Available, SharedControl, StopInstead};
        use VaultRecoveryOrigin::{Acknowledged, Sage, Unknown};

        let mut shared = VaultConfig::new(public_key(3), public_key(2), 60);
        shared.everyday.members.extend(
            VaultConfig::new(public_key(9), public_key(2), 60)
                .everyday
                .members,
        );

        // It takes the user's key as well, so nothing happens without it.
        let mut both = shared.clone();
        both.everyday.threshold = 2;
        assert_eq!(finish_option(both, true, Unknown, &[3, 9]), Available);

        let other_recovery_key = VaultConfig::new(public_key(3), public_key(9), 60);
        let shorter_wait = VaultConfig::new(public_key(3), public_key(2), 59);
        let longer_wait = VaultConfig::new(public_key(3), public_key(2), 61);
        assert_eq!(finish_option(longer_wait, true, Unknown, &[3]), Available);

        for target in [shared, other_recovery_key, shorter_wait] {
            for origin in [Acknowledged, Unknown] {
                let option = |keys| finish_option(target.clone(), true, origin, keys);
                assert_eq!(option(&[3]), SharedControl, "{origin:?} {target:?}");
                assert_eq!(option(&[1, 3]), StopInstead, "{origin:?} {target:?}");
            }

            let option = |keys| finish_option(target.clone(), true, Sage, keys);
            assert_eq!(option(&[3]), Available, "{target:?}");
            assert_eq!(option(&[1, 3]), Available, "{target:?}");
        }
    }

    #[test]
    fn test_key_roles_during_a_recovery() {
        let key = |byte: u8| SecretKey::from_seed(&[byte; 32]).public_key();
        let config = VaultConfig::new(key(1), key(2), 60);
        let role = |layout, byte| vault_key_role(Some(&config), Some(layout), key(byte));

        let active = VaultLayout::Active(config.clone());
        assert_eq!(role(&active, 1), VaultKeyRole::Everyday);
        assert_eq!(role(&active, 2), VaultKeyRole::Recovery);
        assert_eq!(role(&active, 3), VaultKeyRole::None);

        let recovering = |target| {
            VaultLayout::Recovering(Box::new(sage_database::VaultRecoveryConfig {
                everyday: config.everyday.clone(),
                wait: config.wait,
                version: config.version,
                target,
                amount: 1,
                is_sealed: true,
            }))
        };

        // The recovery key usually stays the same.
        let layout = recovering(VaultConfig::new(key(3), key(2), 60));
        assert_eq!(role(&layout, 1), VaultKeyRole::Everyday);
        assert_eq!(role(&layout, 2), VaultKeyRole::Recovery);
        assert_eq!(role(&layout, 3), VaultKeyRole::Everyday);

        let layout = recovering(VaultConfig::new(key(3), key(4), 60));
        assert_eq!(role(&layout, 2), VaultKeyRole::ReplacedRecovery);
        assert_eq!(role(&layout, 4), VaultKeyRole::Recovery);
    }
}
