use std::collections::BTreeSet;

use sage_auth::{Capability, WalletScope};
use serde::{Deserialize, Serialize};

/// A registered agent and its grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub capabilities: BTreeSet<Capability>,
    pub wallet_scope: WalletScope,
    /// Whether it may ask the user for more permissions.
    pub can_request_permissions: bool,
    /// Whether the user has stopped it for now.
    pub paused: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub last_used_at_ms: Option<i64>,
}

/// What the user can set about an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AgentEdit {
    pub name: String,
    pub capabilities: BTreeSet<Capability>,
    pub wallet_scope: WalletScope,
    pub can_request_permissions: bool,
}

#[cfg(test)]
impl Agent {
    pub(crate) fn edit(&self) -> AgentEdit {
        AgentEdit {
            name: self.name.clone(),
            capabilities: self.capabilities.clone(),
            wallet_scope: self.wallet_scope.clone(),
            can_request_permissions: self.can_request_permissions,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn agent_serializes_with_camel_case_keys() {
        let agent = Agent {
            id: "a".to_string(),
            name: "n".to_string(),
            capabilities: [Capability::WalletGetCoins].into(),
            wallet_scope: WalletScope::AllWallets,
            can_request_permissions: true,
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 2,
            last_used_at_ms: Some(3),
        };
        assert_eq!(
            serde_json::to_value(&agent).unwrap(),
            json!({
                "id": "a",
                "name": "n",
                "capabilities": ["wallet.get_coins"],
                "walletScope": { "kind": "allWallets" },
                "canRequestPermissions": true,
                "paused": false,
                "createdAtMs": 1,
                "updatedAtMs": 2,
                "lastUsedAtMs": 3,
            })
        );
    }
}
