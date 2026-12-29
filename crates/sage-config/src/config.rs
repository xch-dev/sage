use serde::{Deserialize, Serialize};
use specta::Type;

/// Where a Splash node that's started as its documentation suggests accepts offers.
pub const DEFAULT_SPLASH_NODE_URL: &str = "http://localhost:4000";

#[derive(Debug, PartialEq, Eq, Clone, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub global: GlobalConfig,
    pub network: NetworkConfig,
    pub rpc: RpcConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 2,
            global: GlobalConfig::default(),
            network: NetworkConfig::default(),
            rpc: RpcConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct GlobalConfig {
    pub log_level: String,
    pub fingerprint: Option<u32>,
    /// The name of the UI theme the user last selected.
    pub theme: Option<String>,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            log_level: "INFO".to_string(),
            fingerprint: None,
            theme: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct NetworkConfig {
    pub default_network: String,
    pub target_peers: u32,
    pub discover_peers: bool,
    /// Whether to look up the mempool transactions that full nodes announce for the wallet
    /// with the network's Coinset API, so that incoming and pending transactions show up
    /// before they're confirmed, including after a resync. This tells Coinset which mempool
    /// transactions involve the wallet.
    pub mempool_discovery: bool,
    /// The HTTP address of the Splash node that offers are submitted to when the user asks.
    pub splash_node_url: String,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            default_network: "mainnet".to_string(),
            target_peers: 5,
            discover_peers: true,
            mempool_discovery: true,
            splash_node_url: DEFAULT_SPLASH_NODE_URL.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Copy, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct RpcConfig {
    pub enabled: bool,
    pub port: u16,
    pub access: RpcAccess,
}

/// What clients with the RPC server's certificate can do.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RpcAccess {
    #[default]
    Full,
    /// Read the wallet and build unsigned transactions.
    PrepareOnly,
    ReadOnly,
}

impl Default for RpcConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 9257,
            access: RpcAccess::Full,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_without_theme() {
        let config: Config = toml::from_str(
            r#"
            version = 2

            [global]
            log_level = "DEBUG"
            fingerprint = 1000000
            "#,
        )
        .expect("Failed to parse config");

        assert_eq!(config.global.log_level, "DEBUG");
        assert_eq!(config.global.fingerprint, Some(1_000_000));
        assert_eq!(config.global.theme, None);

        // Configs from before the setting existed get the default.
        assert!(config.network.mempool_discovery);
        assert_eq!(config.network.splash_node_url, "http://localhost:4000");
        assert_eq!(config.rpc.access, RpcAccess::Full);
    }

    #[test]
    fn test_rpc_access_names() {
        for (name, access) in [
            ("full", RpcAccess::Full),
            ("prepare_only", RpcAccess::PrepareOnly),
            ("read_only", RpcAccess::ReadOnly),
        ] {
            let config: Config = toml::from_str(&format!("[rpc]\naccess = \"{name}\""))
                .expect("Failed to parse config");
            assert_eq!(config.rpc.access, access);
        }

        // A typo must not turn into full access.
        assert!(toml::from_str::<Config>("[rpc]\naccess = \"readonly\"").is_err());
    }

    #[test]
    fn test_config_theme_round_trip() {
        let mut config = Config::default();
        config.global.theme = Some("dark".to_string());

        let toml = toml::to_string_pretty(&config).expect("Failed to serialize config");
        let parsed: Config = toml::from_str(&toml).expect("Failed to parse config");

        assert_eq!(parsed, config);
        assert_eq!(parsed.global.theme.as_deref(), Some("dark"));
    }
}
