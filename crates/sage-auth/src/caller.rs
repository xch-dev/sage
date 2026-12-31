use std::collections::BTreeSet;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Capability;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CallerId {
    App(String),
    Agent(String),
    /// Every client with the RPC server's certificate, when it doesn't have full access.
    Rpc,
}

impl CallerId {
    fn may_hold(&self, capability: Capability) -> bool {
        matches!(self, Self::App(_)) || !capability.is_app_only()
    }
}

/// Which wallets a caller may use. Matches the format Sage Apps already store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WalletScope {
    AllWallets,
    SelectedWallets { fingerprints: Vec<u32> },
}

impl Default for WalletScope {
    fn default() -> Self {
        Self::SelectedWallets {
            fingerprints: Vec::new(),
        }
    }
}

impl WalletScope {
    pub fn allows(&self, fingerprint: u32) -> bool {
        match self {
            Self::AllWallets => true,
            Self::SelectedWallets { fingerprints } => fingerprints.contains(&fingerprint),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: CallerId,
    pub capabilities: BTreeSet<Capability>,
    pub wallet_scope: WalletScope,
}

impl Caller {
    /// Whether the caller may use a capability. One that only apps may hold doesn't count for
    /// anyone else, even if a source reports it.
    pub fn holds(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability) && self.id.may_hold(capability)
    }
}

/// Looks up who is calling.
///
/// The gate awaits `resolve` while it holds the `Sage` lock, so an implementation must not take
/// that lock or wait for the user. It must return the caller's current grant, because the gate
/// calls it again for each check.
#[async_trait]
pub trait CallerSource: Send + Sync {
    async fn resolve(&self) -> Result<Caller, CallerLookupError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CallerLookupError {
    #[error("caller has been revoked")]
    Revoked,
    #[error("the user has paused this caller")]
    Paused,
    #[error("the user stopped the agent server")]
    ServerStopped,
    #[error("caller is unavailable: {0}")]
    Unavailable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum GrantError {
    #[error("secret access cannot be combined with externally observable capabilities")]
    SecretsWithExternalAccess,
    #[error("{} cannot be granted to this caller", .0.key())]
    NotGrantable(Capability),
}

/// Checks that a set of capabilities may be granted to a caller.
pub fn validate_grant(
    id: &CallerId,
    capabilities: &BTreeSet<Capability>,
) -> Result<(), GrantError> {
    if let Some(refused) = capabilities.iter().find(|c| !id.may_hold(**c)) {
        return Err(GrantError::NotGrantable(*refused));
    }
    if capabilities.iter().any(|c| c.reveals_secrets())
        && capabilities.iter().any(|c| c.externally_observable())
    {
        return Err(GrantError::SecretsWithExternalAccess);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Capability::*;

    #[test]
    fn secrets_cannot_be_combined_with_external_access() {
        let app = CallerId::App("a".into());
        assert!(validate_grant(&app, &[WalletGetSecretKey, WalletGetCoins].into()).is_ok());
        assert_eq!(
            validate_grant(&app, &[WalletGetSecretKey, WalletSendXch].into()),
            Err(GrantError::SecretsWithExternalAccess)
        );
        assert_eq!(
            validate_grant(&app, &[WalletGetSecretKey, WalletInspect].into()),
            Err(GrantError::SecretsWithExternalAccess)
        );
    }

    #[test]
    fn not_grantable_takes_precedence_over_external_access() {
        assert_eq!(
            validate_grant(
                &CallerId::Agent("a".into()),
                &[WalletGetSecretKey, WalletSendXch].into()
            ),
            Err(GrantError::NotGrantable(WalletGetSecretKey))
        );
    }

    #[test]
    fn only_apps_can_hold_secrets_and_automatic_sends() {
        for capability in [
            WalletGetSecretKey,
            WalletGetTokenNames,
            WalletSendXchAutoSubmit,
        ] {
            let granted = BTreeSet::from([capability]);
            for id in [CallerId::App("a".into()), CallerId::Agent("a".into())] {
                let is_app = matches!(id, CallerId::App(_));
                let expected = if is_app {
                    Ok(())
                } else {
                    Err(GrantError::NotGrantable(capability))
                };
                assert_eq!(validate_grant(&id, &granted), expected);

                let caller = Caller {
                    id,
                    capabilities: granted.clone(),
                    wallet_scope: WalletScope::AllWallets,
                };
                assert_eq!(caller.holds(capability), is_app);
            }
        }
    }

    #[test]
    fn wallet_scope_uses_the_apps_format() {
        let all = json!({"kind": "allWallets"});
        let some = json!({"kind": "selectedWallets", "fingerprints": [1]});
        assert_eq!(serde_json::to_value(WalletScope::AllWallets).unwrap(), all);
        assert_eq!(
            serde_json::to_value(WalletScope::SelectedWallets {
                fingerprints: vec![1]
            })
            .unwrap(),
            some
        );
        assert_eq!(
            serde_json::from_value::<WalletScope>(all).unwrap(),
            WalletScope::AllWallets
        );
        assert_eq!(
            serde_json::from_value::<WalletScope>(some).unwrap(),
            WalletScope::SelectedWallets {
                fingerprints: vec![1]
            }
        );
    }

    #[test]
    fn default_scope_allows_no_wallet() {
        assert!(!WalletScope::default().allows(1));
        assert!(WalletScope::AllWallets.allows(1));
        let some = WalletScope::SelectedWallets {
            fingerprints: vec![1],
        };
        assert!(some.allows(1) && !some.allows(2));
    }
}
