//! The recovery kit, a file that describes a vault in case its memos can't be read. It has no
//! secrets in it.
//!
//! ```json
//! {
//!   "launcherId": "0x…",
//!   "vaultPuzzleVersion": "FORCE_SINGLETON_RECREATION",
//!   "custody": {
//!     "threshold": 1,
//!     "members": [{ "type": "publicKey", "publicKey": "0x…", "curve": "BLS12_381" }]
//!   },
//!   "recovery": {
//!     "threshold": 1,
//!     "clawbackTimelock": 43200,
//!     "members": [{ "type": "vault", "launcherId": "0x…" }]
//!   }
//! }
//! ```
//!
//! These are the fields of Chia Cloud Wallet's vault config files, which chia-vault-recover's files
//! also have. They don't say which of its two forms each BLS key has, and may leave out the version,
//! so every possibility is tried and the vault's puzzle on chain decides.

use chia_wallet_sdk::{driver::VaultVersion, prelude::*};
use sage_database::{VaultConfig, VaultMember, VaultSigners};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{MAX_VAULT_MEMO_SIZE, vault_hashes};

/// The hex in a kit takes twice as much space as the bytes in a memo.
pub const MAX_VAULT_KIT_SIZE: usize = MAX_VAULT_MEMO_SIZE * 2;

/// Past this many BLS keys, trying both forms of each separately takes too long.
const MAX_MIXED_BLS_KEYS: usize = 8;

#[derive(Debug, Error)]
pub enum VaultKitError {
    #[error("The recovery kit is too large")]
    TooLarge,

    #[error("This isn't a recovery kit: {0}")]
    Json(#[from] serde_json::Error),

    #[error("The recovery kit has an invalid vault ID: {0}")]
    InvalidLauncherId(String),

    #[error("The recovery kit has an invalid public key: {0}")]
    InvalidPublicKey(String),
}

/// What a kit says about a vault. Only the vault on chain can confirm it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultKit {
    pub launcher_id: Bytes32,
    everyday: VaultSigners,
    recovery: VaultSigners,
    wait: u64,
}

impl VaultKit {
    pub fn parse(json: &str) -> Result<Self, VaultKitError> {
        if json.len() > MAX_VAULT_KIT_SIZE {
            return Err(VaultKitError::TooLarge);
        }

        let kit: KitJson = serde_json::from_str(json)?;

        Ok(Self {
            launcher_id: parse_launcher_id(&kit.launcher_id)?,
            everyday: parse_signers(kit.custody.threshold, &kit.custody.members)?,
            recovery: parse_signers(kit.recovery.threshold, &kit.recovery.members)?,
            wait: kit.recovery.clawback_timelock,
        })
    }

    /// Finds the layout the kit describes that has this inner puzzle hash. There's none if the
    /// vault's keys have changed since the kit was saved, or if the kit leaves some of them out.
    pub fn find_config(&self, inner_puzzle_hash: Bytes32) -> Option<VaultConfig> {
        self.hashed_configs()
            .into_iter()
            .find_map(|(hash, config)| (hash == inner_puzzle_hash).then_some(config))
    }

    /// Every layout that the kit could mean, by the inner puzzle hash that it has.
    pub fn hashed_configs(&self) -> Vec<(Bytes32, VaultConfig)> {
        self.configs()
            .filter_map(|config| {
                let hash = vault_hashes(&config).ok()?.inner_puzzle_hash.into();
                Some((hash, config))
            })
            .collect()
    }

    fn configs(&self) -> impl Iterator<Item = VaultConfig> + '_ {
        let everyday_keys = self.everyday.bls_keys().count();
        let bls_keys = everyday_keys + self.recovery.bls_keys().count();

        // Each bit is whether that BLS key is puzzle signed.
        let forms: Vec<u128> = if bls_keys <= MAX_MIXED_BLS_KEYS {
            (0..1 << bls_keys).collect()
        } else {
            vec![0b00, 0b01, 0b10, 0b11]
        };

        [
            (VaultVersion::ForceSingletonRecreation, false),
            (VaultVersion::ForceSingletonRecreation, true),
            (VaultVersion::Legacy, false),
        ]
        .into_iter()
        .flat_map(move |(version, puzzle_signed_vaults)| {
            forms.clone().into_iter().map(move |forms| {
                let is_puzzle_signed = move |side: usize, index: usize| {
                    let bit = if bls_keys <= MAX_MIXED_BLS_KEYS {
                        side * everyday_keys + index
                    } else {
                        side
                    };
                    forms >> bit & 1 == 1
                };

                VaultConfig {
                    everyday: with_forms(&self.everyday, puzzle_signed_vaults, |index| {
                        is_puzzle_signed(0, index)
                    }),
                    recovery: with_forms(&self.recovery, puzzle_signed_vaults, |index| {
                        is_puzzle_signed(1, index)
                    }),
                    wait: self.wait,
                    version,
                }
            })
        })
    }
}

/// Writes a vault's recovery kit.
pub fn write_vault_kit(
    launcher_id: Bytes32,
    config: &VaultConfig,
) -> Result<String, VaultKitError> {
    let has_puzzle_signed_vaults = config
        .everyday
        .members
        .iter()
        .chain(&config.recovery.members)
        .any(|member| matches!(member, VaultMember::Singleton { .. }) && member.is_puzzle_signed());

    let kit = KitJson {
        launcher_id: hex_string(&launcher_id),
        vault_puzzle_version: Some(match config.version {
            VaultVersion::Legacy => "LEGACY",
            VaultVersion::ForceSingletonRecreation if has_puzzle_signed_vaults => {
                "FAST_FORWARD_SINGLETON_MEMBERS"
            }
            VaultVersion::ForceSingletonRecreation => "FORCE_SINGLETON_RECREATION",
        }),
        custody: CustodyJson {
            threshold: config.everyday.threshold,
            members: config.everyday.members.iter().map(member_json).collect(),
        },
        recovery: RecoveryJson {
            threshold: config.recovery.threshold,
            clawback_timelock: config.wait,
            members: config.recovery.members.iter().map(member_json).collect(),
        },
    };

    Ok(serde_json::to_string_pretty(&kit)?)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KitJson {
    launcher_id: String,
    /// Not read, since the vault on chain is what decides. Some files leave it out, and others have
    /// a number instead.
    #[serde(skip_deserializing)]
    vault_puzzle_version: Option<&'static str>,
    custody: CustodyJson,
    recovery: RecoveryJson,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustodyJson {
    threshold: usize,
    /// Empty if whoever wrote the file didn't know them, in which case only the vault ID is useful.
    #[serde(default)]
    members: Vec<MemberJson>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryJson {
    threshold: usize,
    clawback_timelock: u64,
    members: Vec<MemberJson>,
}

/// The files can also say how the user holds a key, which doesn't affect the vault.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum MemberJson {
    #[serde(rename_all = "camelCase")]
    PublicKey { public_key: String, curve: Curve },
    #[serde(rename_all = "camelCase")]
    Vault { launcher_id: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum Curve {
    #[serde(rename = "BLS12_381")]
    Bls,
    #[serde(rename = "SECP256K1")]
    Secp256k1,
    #[serde(rename = "SECP256R1")]
    Secp256r1,
    #[serde(rename = "WEBAUTHN")]
    Passkey,
}

/// Sets the parts of each member that a kit doesn't say.
fn with_forms(
    signers: &VaultSigners,
    puzzle_signed_vaults: bool,
    is_bls_key_puzzle_signed: impl Fn(usize) -> bool,
) -> VaultSigners {
    let mut bls_keys = 0;

    let members = signers
        .members
        .iter()
        .map(|&member| match member {
            VaultMember::Bls { public_key, .. } => {
                bls_keys += 1;
                VaultMember::Bls {
                    public_key,
                    puzzle_signed: is_bls_key_puzzle_signed(bls_keys - 1),
                }
            }
            VaultMember::Singleton { launcher_id, .. } => VaultMember::Singleton {
                launcher_id,
                puzzle_signed: puzzle_signed_vaults,
            },
            VaultMember::Secp256r1 { .. }
            | VaultMember::Secp256k1 { .. }
            | VaultMember::Passkey { .. } => member,
        })
        .collect();

    VaultSigners::new(members, signers.threshold)
}

fn parse_signers(threshold: usize, members: &[MemberJson]) -> Result<VaultSigners, VaultKitError> {
    let members = members
        .iter()
        .map(|member| match member {
            MemberJson::PublicKey { public_key, curve } => parse_public_key(public_key, *curve)
                .ok_or_else(|| VaultKitError::InvalidPublicKey(public_key.clone())),
            MemberJson::Vault { launcher_id } => Ok(VaultMember::Singleton {
                launcher_id: parse_launcher_id(launcher_id)?,
                puzzle_signed: false,
            }),
        })
        .collect::<Result<_, _>>()?;

    Ok(VaultSigners::new(members, threshold))
}

/// Vaults only have the puzzle signed form of every key except BLS ones.
fn parse_public_key(public_key: &str, curve: Curve) -> Option<VaultMember> {
    let bytes = parse_hex(public_key)?;

    Some(match curve {
        Curve::Bls => VaultMember::Bls {
            public_key: PublicKey::from_bytes(&bytes.try_into().ok()?).ok()?,
            puzzle_signed: false,
        },
        Curve::Secp256k1 => VaultMember::Secp256k1 {
            public_key: K1PublicKey::from_bytes(&bytes.try_into().ok()?).ok()?,
            puzzle_signed: true,
        },
        Curve::Secp256r1 => VaultMember::Secp256r1 {
            public_key: R1PublicKey::from_bytes(&bytes.try_into().ok()?).ok()?,
            puzzle_signed: true,
        },
        Curve::Passkey => VaultMember::Passkey {
            public_key: R1PublicKey::from_bytes(&bytes.try_into().ok()?).ok()?,
            puzzle_signed: true,
        },
    })
}

fn member_json(member: &VaultMember) -> MemberJson {
    let (public_key, curve) = match member {
        VaultMember::Bls { public_key, .. } => (hex_string(&public_key.to_bytes()), Curve::Bls),
        VaultMember::Secp256k1 { public_key, .. } => {
            (hex_string(&public_key.to_bytes()), Curve::Secp256k1)
        }
        VaultMember::Secp256r1 { public_key, .. } => {
            (hex_string(&public_key.to_bytes()), Curve::Secp256r1)
        }
        VaultMember::Passkey { public_key, .. } => {
            (hex_string(&public_key.to_bytes()), Curve::Passkey)
        }
        VaultMember::Singleton { launcher_id, .. } => {
            return MemberJson::Vault {
                launcher_id: hex_string(launcher_id),
            };
        }
    };

    MemberJson::PublicKey { public_key, curve }
}

fn hex_string(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}

fn parse_hex(value: &str) -> Option<Vec<u8>> {
    hex::decode(value.strip_prefix("0x").unwrap_or(value)).ok()
}

fn parse_launcher_id(value: &str) -> Result<Bytes32, VaultKitError> {
    parse_hex(value)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| VaultKitError::InvalidLauncherId(value.to_string()))
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::test::{BlsPair, K1Pair, R1Pair};
    use serde_json::{Value, json};

    use super::*;

    const LAUNCHER_ID: Bytes32 = Bytes32::new([1; 32]);

    fn mixed(version: VaultVersion, puzzle_signed_vaults: bool) -> VaultConfig {
        VaultConfig {
            everyday: VaultSigners::new(
                vec![
                    VaultMember::everyday(BlsPair::new(1).pk),
                    VaultMember::recovery(BlsPair::new(2).pk),
                    VaultMember::Secp256r1 {
                        public_key: R1Pair::new(3).pk,
                        puzzle_signed: true,
                    },
                    VaultMember::Passkey {
                        public_key: R1Pair::new(4).pk,
                        puzzle_signed: true,
                    },
                ],
                2,
            ),
            recovery: VaultSigners::new(
                vec![
                    VaultMember::everyday(BlsPair::new(5).pk),
                    VaultMember::Secp256k1 {
                        public_key: K1Pair::new(6).pk,
                        puzzle_signed: true,
                    },
                    VaultMember::Singleton {
                        launcher_id: Bytes32::new([7; 32]),
                        puzzle_signed: puzzle_signed_vaults,
                    },
                ],
                1,
            ),
            wait: 86_400,
            version,
        }
    }

    fn inner_puzzle_hash(config: &VaultConfig) -> Bytes32 {
        vault_hashes(config).unwrap().inner_puzzle_hash.into()
    }

    #[test]
    fn test_round_trip() -> anyhow::Result<()> {
        for (config, version) in [
            (mixed(VaultVersion::Legacy, false), "LEGACY"),
            (
                mixed(VaultVersion::ForceSingletonRecreation, false),
                "FORCE_SINGLETON_RECREATION",
            ),
            (
                mixed(VaultVersion::ForceSingletonRecreation, true),
                "FAST_FORWARD_SINGLETON_MEMBERS",
            ),
            (
                VaultConfig::new(BlsPair::new(1).pk, BlsPair::new(2).pk, 43_200),
                "FORCE_SINGLETON_RECREATION",
            ),
        ] {
            let json = write_vault_kit(LAUNCHER_ID, &config)?;
            let value: Value = serde_json::from_str(&json)?;
            assert_eq!(value["vaultPuzzleVersion"], version);

            let kit = VaultKit::parse(&json)?;
            assert_eq!(kit.launcher_id, LAUNCHER_ID);
            assert_eq!(kit.find_config(inner_puzzle_hash(&config)), Some(config));
        }

        Ok(())
    }

    #[test]
    fn test_fields() -> anyhow::Result<()> {
        let config = mixed(VaultVersion::ForceSingletonRecreation, false);
        let kit: Value = serde_json::from_str(&write_vault_kit(LAUNCHER_ID, &config)?)?;
        let public_key = |bytes: &[u8], curve: &str| json!({ "type": "publicKey", "publicKey": hex_string(bytes), "curve": curve });

        assert_eq!(
            kit,
            json!({
                "launcherId": hex_string(&LAUNCHER_ID),
                "vaultPuzzleVersion": "FORCE_SINGLETON_RECREATION",
                "custody": {
                    "threshold": 2,
                    "members": [
                        public_key(&BlsPair::new(1).pk.to_bytes(), "BLS12_381"),
                        public_key(&BlsPair::new(2).pk.to_bytes(), "BLS12_381"),
                        public_key(&R1Pair::new(3).pk.to_bytes(), "SECP256R1"),
                        public_key(&R1Pair::new(4).pk.to_bytes(), "WEBAUTHN"),
                    ],
                },
                "recovery": {
                    "threshold": 1,
                    "clawbackTimelock": 86_400,
                    "members": [
                        public_key(&BlsPair::new(5).pk.to_bytes(), "BLS12_381"),
                        public_key(&K1Pair::new(6).pk.to_bytes(), "SECP256K1"),
                        { "type": "vault", "launcherId": hex_string(&[7; 32]) },
                    ],
                },
            })
        );

        Ok(())
    }

    /// Other apps leave out the version or write it as a number, and add fields of their own.
    #[test]
    fn test_files_from_other_apps() -> anyhow::Result<()> {
        let config = mixed(VaultVersion::Legacy, false);
        let mut kit: Value = serde_json::from_str(&write_vault_kit(LAUNCHER_ID, &config)?)?;

        kit["vaultPuzzleVersion"] = json!(1);
        kit["receiveAddress"] = json!("xch1…");
        kit["custody"]["members"][3]["keyType"] = json!("PASSKEY");
        kit["custody"]["members"][0]["keyType"] = Value::Null;

        let parsed = VaultKit::parse(&kit.to_string())?;
        assert_eq!(
            parsed.find_config(inner_puzzle_hash(&config)),
            Some(config.clone())
        );

        kit.as_object_mut().unwrap().remove("vaultPuzzleVersion");
        assert_eq!(VaultKit::parse(&kit.to_string())?, parsed);

        // Only a hash of the everyday side is known.
        kit["custody"] = json!({ "threshold": 1, "members": [], "hash": hex_string(&[9; 32]) });
        let parsed = VaultKit::parse(&kit.to_string())?;
        assert_eq!(parsed.launcher_id, LAUNCHER_ID);
        assert_eq!(parsed.find_config(inner_puzzle_hash(&config)), None);

        Ok(())
    }

    #[test]
    fn test_outdated_kit_only_has_the_launcher_id() -> anyhow::Result<()> {
        let old = VaultConfig::new(BlsPair::new(1).pk, BlsPair::new(2).pk, 43_200);
        let new = VaultConfig::new(BlsPair::new(3).pk, BlsPair::new(2).pk, 43_200);
        let kit = VaultKit::parse(&write_vault_kit(LAUNCHER_ID, &old)?)?;

        assert_eq!(kit.launcher_id, LAUNCHER_ID);
        assert_eq!(kit.find_config(inner_puzzle_hash(&new)), None);

        Ok(())
    }

    /// With many BLS keys, only layouts where each side has a single form are tried.
    #[test]
    fn test_many_bls_keys() -> anyhow::Result<()> {
        let config = VaultConfig {
            everyday: VaultSigners::new(
                (0..40)
                    .map(|index| VaultMember::everyday(BlsPair::new(index).pk))
                    .collect(),
                20,
            ),
            recovery: VaultSigners::new(
                (40..80)
                    .map(|index| VaultMember::recovery(BlsPair::new(index).pk))
                    .collect(),
                20,
            ),
            wait: 60,
            version: VaultVersion::Legacy,
        };

        let kit = VaultKit::parse(&write_vault_kit(LAUNCHER_ID, &config)?)?;
        assert_eq!(kit.configs().count(), 12);
        assert_eq!(kit.find_config(inner_puzzle_hash(&config)), Some(config));

        Ok(())
    }

    #[test]
    fn test_invalid_kits() -> anyhow::Result<()> {
        let config = mixed(VaultVersion::ForceSingletonRecreation, false);
        let json = write_vault_kit(LAUNCHER_ID, &config)?;

        for invalid in [
            "not json".to_string(),
            "{}".to_string(),
            json.replace("SECP256R1", "ED25519"),
            json.replace("SECP256R1", "BLS12_381"),
            json.replace("\"0x01", "\"0xzz"),
            json.replace("\"0x07", "\"0x"),
            " ".repeat(MAX_VAULT_KIT_SIZE + 1),
        ] {
            assert!(VaultKit::parse(&invalid).is_err(), "{invalid}");
        }

        // These could be real mistakes in the file, so the vault ID still works.
        for (from, to) in [
            ("\"threshold\": 2", "\"threshold\": 5"),
            ("\"threshold\": 2", "\"threshold\": 0"),
            ("\"clawbackTimelock\": 86400", "\"clawbackTimelock\": 0"),
        ] {
            let changed = json.replace(from, to);
            assert_ne!(changed, json);
            let kit = VaultKit::parse(&changed)?;
            assert_eq!(kit.launcher_id, LAUNCHER_ID);
            assert_eq!(kit.find_config(inner_puzzle_hash(&config)), None);
        }

        Ok(())
    }
}
