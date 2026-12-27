use std::collections::BTreeSet;

use sage_auth::{AccessLevel, Capability, WalletScope};
use serde::{Deserialize, Serialize};

use crate::grantable_capabilities;

/// A registered agent and its grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: String,
    pub name: String,
    /// What the user fixed its access to, unless they chose its permissions one by one.
    pub level: Option<AccessLevel>,
    /// What it may do now, whichever way the user chose it.
    pub capabilities: BTreeSet<Capability>,
    pub wallet_scope: WalletScope,
    /// Whether it may ask the user for more permissions. Never with a level.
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
    pub access: AgentAccess,
    pub wallet_scope: WalletScope,
}

/// How the user chose what an agent may do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AgentAccess {
    /// Only the user can change it, so the agent can't ask for more.
    Level { level: AccessLevel },
    #[serde(rename_all = "camelCase")]
    Custom {
        capabilities: BTreeSet<Capability>,
        can_request_permissions: bool,
    },
}

impl AgentAccess {
    pub fn level(&self) -> Option<AccessLevel> {
        match self {
            Self::Level { level } => Some(*level),
            Self::Custom { .. } => None,
        }
    }

    pub fn capabilities(&self) -> BTreeSet<Capability> {
        match self {
            Self::Level { level } => agent_level_capabilities(*level),
            Self::Custom { capabilities, .. } => capabilities.clone(),
        }
    }

    pub fn can_request_permissions(&self) -> bool {
        matches!(
            self,
            Self::Custom {
                can_request_permissions: true,
                ..
            }
        )
    }
}

/// The part of a level that agents have tools for.
pub(crate) fn agent_level_capabilities(level: AccessLevel) -> BTreeSet<Capability> {
    let mut capabilities = level.capabilities();
    let grantable = grantable_capabilities();
    capabilities.retain(|capability| grantable.contains(capability));
    capabilities
}

#[cfg(test)]
impl Agent {
    pub(crate) fn edit(&self) -> AgentEdit {
        AgentEdit {
            name: self.name.clone(),
            access: match self.level {
                Some(level) => AgentAccess::Level { level },
                None => AgentAccess::Custom {
                    capabilities: self.capabilities.clone(),
                    can_request_permissions: self.can_request_permissions,
                },
            },
            wallet_scope: self.wallet_scope.clone(),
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
            level: None,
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
                "level": null,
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
