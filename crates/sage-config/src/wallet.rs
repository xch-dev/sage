use chia_wallet_sdk::{chia::protocol::Bytes48, prelude::*};
use serde::{Deserialize, Serialize};
use serde_with::{hex::Hex, serde_as};
use specta::Type;

/// The current version of `wallets.toml`. Files written before it had a version are version 0.
///
/// - Version 1: the wallet list is authoritative. Before this, every BLS key in the keychain
///   was a wallet, so a key without an entry is recovered as a wallet once when upgrading.
///   From now on the keychain can also hold keys that aren't wallets.
pub const WALLET_CONFIG_VERSION: u32 = 1;

#[derive(Debug, Default, Clone, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct WalletConfig {
    pub version: u32,
    pub defaults: WalletDefaults,
    pub wallets: Vec<Wallet>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct WalletDefaults {
    pub delta_sync: bool,
    /// How many seconds after a transaction is created that it can no longer be confirmed, or 0
    /// for no limit. This doesn't apply to offers, which have their own expiration.
    pub transaction_expiration: u64,
}

impl Default for WalletDefaults {
    fn default() -> Self {
        Self {
            delta_sync: true,
            transaction_expiration: DEFAULT_TRANSACTION_EXPIRATION,
        }
    }
}

/// Transactions expire after an hour by default, so that one stuck in the mempool doesn't
/// confirm long after it was made.
pub const DEFAULT_TRANSACTION_EXPIRATION: u64 = 60 * 60;

/// The shortest expiration a transaction can have. Blocks are about a minute apart, so a
/// shorter one would often pass before the transaction could be confirmed.
pub const MIN_TRANSACTION_EXPIRATION: u64 = 5 * 60;

impl WalletDefaults {
    /// The transaction expiration to use, or 0 for none. A value below the minimum, which
    /// could only have been written to the config by hand, is raised to it.
    pub fn transaction_expiration(&self) -> u64 {
        if self.transaction_expiration == 0 {
            0
        } else {
            self.transaction_expiration.max(MIN_TRANSACTION_EXPIRATION)
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct Wallet {
    pub name: String,
    pub fingerprint: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    pub delta_sync: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_address: Option<String>,
    /// What the wallet is made of. It's stored alongside the wallet's own fields, under a `type`
    /// key, which is omitted for BLS wallets since every wallet was one before kinds existed.
    #[serde(flatten, skip_serializing_if = "is_default")]
    pub kind: WalletKind,
}

/// The kind of a wallet. A BLS wallet's key is stored in the keychain under the wallet's
/// fingerprint. A watch wallet has no key, and is defined entirely here. A vault is found on chain by
/// its launcher ID, and has no key of its own, but can be signed for with keys in the keychain.
///
/// It's read through [`RawWalletKind`], since a flattened field can't have a default, and a
/// missing `type` means BLS. BLS wallets are written without a `type`, in JSON as well as TOML,
/// so TypeScript code should check for the other kinds rather than for `type: "bls"`.
#[serde_as]
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "RawWalletKind")]
pub enum WalletKind {
    #[default]
    Bls,
    /// The p2 puzzle hashes being watched. The first one is the wallet's receive address.
    Watch {
        #[serde_as(as = "Vec<Hex>")]
        #[specta(type = Vec<String>)]
        p2_puzzle_hashes: Vec<Bytes32>,
    },
    /// A vault only exists on one network, so its wallet's `network` is always set.
    Vault {
        #[serde_as(as = "Hex")]
        #[specta(type = String)]
        launcher_id: Bytes32,
        /// The keys that Sage has for the vault. Which side of the vault each one belongs to, if any,
        /// depends on the vault's layout on chain.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<VaultKey>,
    },
}

/// A key that Sage has for a vault, whose secret is in the keychain.
#[serde_as]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VaultKey {
    /// The entry in the keychain.
    pub fingerprint: u32,
    /// The key as it is in the vault. It can't always be told from the keychain without the secret.
    #[serde_as(as = "Hex")]
    #[specta(type = String)]
    pub public_key: Bytes48,
    /// Set if the vault's key is derived from the one in the keychain, rather than the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation_index: Option<u32>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WalletKindTag {
    Bls,
    Watch,
    Vault,
}

/// The fields of every kind of wallet, which are checked against the `type` when converting
/// to a [`WalletKind`].
#[serde_as]
#[derive(Debug, Deserialize)]
struct RawWalletKind {
    #[serde(rename = "type")]
    tag: Option<WalletKindTag>,
    #[serde_as(as = "Option<Vec<Hex>>")]
    #[serde(default)]
    p2_puzzle_hashes: Option<Vec<Bytes32>>,
    #[serde_as(as = "Option<Hex>")]
    #[serde(default)]
    launcher_id: Option<Bytes32>,
    #[serde(default)]
    keys: Vec<VaultKey>,
}

impl TryFrom<RawWalletKind> for WalletKind {
    type Error = &'static str;

    fn try_from(raw: RawWalletKind) -> Result<Self, Self::Error> {
        Ok(match raw.tag.unwrap_or(WalletKindTag::Bls) {
            WalletKindTag::Bls => Self::Bls,
            WalletKindTag::Watch => Self::Watch {
                p2_puzzle_hashes: raw
                    .p2_puzzle_hashes
                    .ok_or("a watch wallet needs `p2_puzzle_hashes`")?,
            },
            WalletKindTag::Vault => Self::Vault {
                launcher_id: raw.launcher_id.ok_or("a vault needs a `launcher_id`")?,
                keys: raw.keys,
            },
        })
    }
}

impl Wallet {
    pub fn delta_sync(&self, defaults: &WalletDefaults) -> bool {
        self.delta_sync.unwrap_or(defaults.delta_sync)
    }
}

// BLS wallets are the default kind, so their `type` is left out.
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Default for Wallet {
    fn default() -> Self {
        Self {
            name: "Unnamed Wallet".to_string(),
            fingerprint: 0,
            network: None,
            delta_sync: None,
            emoji: None,
            change_address: None,
            kind: WalletKind::Bls,
        }
    }
}

#[cfg(test)]
mod tests {
    use expect_test::{Expect, expect};

    use super::*;

    fn default() -> Wallet {
        Wallet {
            fingerprint: 1_000_000,
            name: "Main".to_string(),
            network: None,
            delta_sync: None,
            emoji: None,
            change_address: Some(
                "xch1dtfukqqka3ftqtdlhmc5spc5vd44h7ejrtnjcewxlueam5yrnnqqyczg8t".to_string(),
            ),
            kind: WalletKind::Bls,
        }
    }

    fn check(value: Wallet, expect_toml: &Expect, expect_json: &Expect) {
        let value = WalletConfig {
            version: WALLET_CONFIG_VERSION,
            defaults: WalletDefaults::default(),
            wallets: vec![value],
        };
        let toml = toml::to_string_pretty(&value).expect("Failed to serialize toml");
        expect_toml.assert_eq(&toml);
        let json = serde_json::to_string_pretty(&value).expect("Failed to serialize json");
        expect_json.assert_eq(&json);
    }

    #[test]
    fn test_wallet_config_default() {
        let config = default();
        check(
            config,
            &expect![[r#"
                version = 1

                [defaults]
                delta_sync = true
                transaction_expiration = 3600

                [[wallets]]
                name = "Main"
                fingerprint = 1000000
                change_address = "xch1dtfukqqka3ftqtdlhmc5spc5vd44h7ejrtnjcewxlueam5yrnnqqyczg8t"
            "#]],
            &expect![[r#"
                {
                  "version": 1,
                  "defaults": {
                    "delta_sync": true,
                    "transaction_expiration": 3600
                  },
                  "wallets": [
                    {
                      "name": "Main",
                      "fingerprint": 1000000,
                      "delta_sync": null,
                      "change_address": "xch1dtfukqqka3ftqtdlhmc5spc5vd44h7ejrtnjcewxlueam5yrnnqqyczg8t"
                    }
                  ]
                }"#]],
        );
    }

    #[test]
    fn test_wallet_config_override() {
        let config = Wallet { ..default() };
        check(
            config,
            &expect![[r#"
                version = 1

                [defaults]
                delta_sync = true
                transaction_expiration = 3600

                [[wallets]]
                name = "Main"
                fingerprint = 1000000
                change_address = "xch1dtfukqqka3ftqtdlhmc5spc5vd44h7ejrtnjcewxlueam5yrnnqqyczg8t"
            "#]],
            &expect![[r#"
                {
                  "version": 1,
                  "defaults": {
                    "delta_sync": true,
                    "transaction_expiration": 3600
                  },
                  "wallets": [
                    {
                      "name": "Main",
                      "fingerprint": 1000000,
                      "delta_sync": null,
                      "change_address": "xch1dtfukqqka3ftqtdlhmc5spc5vd44h7ejrtnjcewxlueam5yrnnqqyczg8t"
                    }
                  ]
                }"#]],
        );
    }

    #[test]
    fn test_watch_wallet() {
        let config = Wallet {
            change_address: None,
            kind: WalletKind::Watch {
                p2_puzzle_hashes: vec![Bytes32::new([2; 32]), Bytes32::new([3; 32])],
            },
            ..default()
        };
        check(
            config,
            &expect![[r#"
                version = 1

                [defaults]
                delta_sync = true
                transaction_expiration = 3600

                [[wallets]]
                name = "Main"
                fingerprint = 1000000
                type = "watch"
                p2_puzzle_hashes = [
                    "0202020202020202020202020202020202020202020202020202020202020202",
                    "0303030303030303030303030303030303030303030303030303030303030303",
                ]
            "#]],
            &expect![[r#"
                {
                  "version": 1,
                  "defaults": {
                    "delta_sync": true,
                    "transaction_expiration": 3600
                  },
                  "wallets": [
                    {
                      "name": "Main",
                      "fingerprint": 1000000,
                      "delta_sync": null,
                      "type": "watch",
                      "p2_puzzle_hashes": [
                        "0202020202020202020202020202020202020202020202020202020202020202",
                        "0303030303030303030303030303030303030303030303030303030303030303"
                      ]
                    }
                  ]
                }"#]],
        );
    }

    #[test]
    fn test_vault() {
        let key = |fingerprint, derivation_index| VaultKey {
            fingerprint,
            public_key: Bytes48::new([6; 48]),
            derivation_index,
        };
        let config = Wallet {
            network: Some("mainnet".to_string()),
            change_address: None,
            kind: WalletKind::Vault {
                launcher_id: Bytes32::new([4; 32]),
                keys: vec![key(5, None), key(6, Some(2))],
            },
            ..default()
        };
        check(
            config.clone(),
            &expect![[r#"
                version = 1

                [defaults]
                delta_sync = true
                transaction_expiration = 3600

                [[wallets]]
                name = "Main"
                fingerprint = 1000000
                network = "mainnet"
                type = "vault"
                launcher_id = "0404040404040404040404040404040404040404040404040404040404040404"

                [[wallets.keys]]
                fingerprint = 5
                public_key = "060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606"

                [[wallets.keys]]
                fingerprint = 6
                public_key = "060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606"
                derivation_index = 2
            "#]],
            &expect![[r#"
                {
                  "version": 1,
                  "defaults": {
                    "delta_sync": true,
                    "transaction_expiration": 3600
                  },
                  "wallets": [
                    {
                      "name": "Main",
                      "fingerprint": 1000000,
                      "network": "mainnet",
                      "delta_sync": null,
                      "type": "vault",
                      "launcher_id": "0404040404040404040404040404040404040404040404040404040404040404",
                      "keys": [
                        {
                          "fingerprint": 5,
                          "public_key": "060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606"
                        },
                        {
                          "fingerprint": 6,
                          "public_key": "060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606060606",
                          "derivation_index": 2
                        }
                      ]
                    }
                  ]
                }"#]],
        );

        let toml = toml::to_string_pretty(&config).expect("Failed to serialize toml");
        let parsed: Wallet = toml::from_str(&toml).expect("Failed to parse toml");
        assert_eq!(parsed.kind, config.kind);

        let missing = toml::from_str::<Wallet>("name = \"Bad\"\ntype = \"vault\"\n");
        let message = missing.expect_err("missing fields should fail").to_string();
        assert!(
            message.contains("a vault needs a `launcher_id`"),
            "{message}"
        );
    }

    #[test]
    fn test_unversioned_wallet_config() {
        let config: WalletConfig =
            toml::from_str("[[wallets]]\nname = \"Main\"\nfingerprint = 1000000\n")
                .expect("Failed to parse toml");

        assert_eq!(config.version, 0);
        assert_eq!(config.wallets[0].fingerprint, 1_000_000);
        assert_eq!(config.wallets[0].kind, WalletKind::Bls);
        assert_eq!(
            config.defaults.transaction_expiration,
            DEFAULT_TRANSACTION_EXPIRATION
        );
    }

    #[test]
    fn test_transaction_expiration_defaults_when_missing() {
        // Configs saved before the setting existed have defaults without it.
        let config: WalletConfig =
            toml::from_str("version = 1\n\n[defaults]\ndelta_sync = false\n")
                .expect("Failed to parse toml");

        assert!(!config.defaults.delta_sync);
        assert_eq!(
            config.defaults.transaction_expiration,
            DEFAULT_TRANSACTION_EXPIRATION
        );
    }

    #[test]
    fn test_transaction_expiration_minimum() {
        let defaults = |transaction_expiration| WalletDefaults {
            transaction_expiration,
            ..WalletDefaults::default()
        };

        assert_eq!(defaults(0).transaction_expiration(), 0);
        assert_eq!(
            defaults(1).transaction_expiration(),
            MIN_TRANSACTION_EXPIRATION
        );
        assert_eq!(defaults(600).transaction_expiration(), 600);
    }

    #[test]
    fn test_transaction_expiration_can_be_disabled() {
        let config = WalletConfig {
            defaults: WalletDefaults {
                transaction_expiration: 0,
                ..WalletDefaults::default()
            },
            ..WalletConfig::default()
        };
        let toml = toml::to_string_pretty(&config).expect("Failed to serialize toml");
        let config: WalletConfig = toml::from_str(&toml).expect("Failed to parse toml");

        assert_eq!(config.defaults.transaction_expiration, 0);
    }

    #[test]
    fn test_wallet_kinds_parse() {
        let config: WalletConfig = toml::from_str(
            "[[wallets]]\nname = \"Old\"\nfingerprint = 4000000000\nunknown = 1\n\n\
             [[wallets]]\nname = \"Explicit\"\nfingerprint = 2\ntype = \"bls\"\n",
        )
        .expect("Failed to parse toml");

        assert_eq!(config.wallets[0].fingerprint, 4_000_000_000);
        assert_eq!(config.wallets[0].kind, WalletKind::Bls);
        assert_eq!(config.wallets[1].kind, WalletKind::Bls);

        let result = toml::from_str::<WalletConfig>(
            "[[wallets]]\nname = \"Bad\"\nfingerprint = 1\ntype = \"other\"\n",
        );
        assert!(result.is_err());

        let result = toml::from_str::<WalletConfig>(
            "[[wallets]]\nname = \"Bad\"\nfingerprint = 1\ntype = \"watch\"\n",
        );
        let message = result.expect_err("missing fields should fail").to_string();
        assert!(
            message.contains("a watch wallet needs `p2_puzzle_hashes`"),
            "{message}"
        );
    }
}
