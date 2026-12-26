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
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub last_used_at_ms: Option<i64>,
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
                "createdAtMs": 1,
                "updatedAtMs": 2,
                "lastUsedAtMs": 3,
            })
        );
    }
}
