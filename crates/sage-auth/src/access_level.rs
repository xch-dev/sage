use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Capability, PermissionSet};

/// What the user can fix an app's or agent's access to, instead of choosing each capability. Each
/// level includes the one before. Approvals are the same as without a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AccessLevel {
    ReadOnly,
    /// Also send, sign, make offers, broadcast and look up handles online.
    Transact,
}

/// Reads that only apps can have, so [`PermissionSet::ReadOnly`] leaves them out. Never add a secret.
const APP_READS: &[Capability] = &[Capability::WalletGetTokenNames];

/// Never add one that reveals secrets or skips an approval.
const ACTS: &[Capability] = &[
    Capability::WalletResolveHandle,
    Capability::WalletSendXch,
    Capability::WalletSignCoinSpends,
    Capability::WalletCreateOffer,
    Capability::WalletSignMessage,
    Capability::WalletSendTransaction,
];

impl AccessLevel {
    pub const ALL: &'static [Self] = &[Self::ReadOnly, Self::Transact];

    /// Includes ones that agents can't be granted, so leave those out for an agent.
    pub fn capabilities(self) -> BTreeSet<Capability> {
        let mut capabilities = PermissionSet::ReadOnly.capabilities();
        capabilities.extend(APP_READS);
        if self == Self::Transact {
            capabilities.extend(ACTS);
        }
        capabilities
    }

    pub fn including(capability: Capability) -> Vec<Self> {
        let levels = Self::ALL.iter().copied();
        levels
            .filter(|level| level.capabilities().contains(&capability))
            .collect()
    }

    /// What a caller has whose level was saved when it gave `saved`. A read added to the level since
    /// then is included, but a new way to act isn't until the user saves the level again.
    pub fn held(self, saved: &BTreeSet<Capability>) -> BTreeSet<Capability> {
        let reads = Self::ReadOnly.capabilities();
        let mut held = self.capabilities();
        held.retain(|capability| reads.contains(capability) || saved.contains(capability));
        held
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Access, ApprovalRule, CallerId, operations, policy_for, validate_grant};

    #[test]
    fn levels_stack_and_can_be_granted() {
        let [read_only, transact] = [AccessLevel::ReadOnly, AccessLevel::Transact];
        assert!(read_only < transact);
        assert!(
            transact
                .capabilities()
                .is_superset(&read_only.capabilities())
        );
        for level in AccessLevel::ALL {
            let capabilities = level.capabilities();
            assert!(!capabilities.iter().any(|c| c.reveals_secrets()));
            assert!(!capabilities.contains(&Capability::WalletSendXchAutoSubmit));
            assert_eq!(
                validate_grant(&CallerId::App("a".into()), &capabilities),
                Ok(())
            );
            let shared = capabilities.into_iter().filter(|c| !c.is_app_only());
            assert_eq!(
                validate_grant(&CallerId::Agent("a".into()), &shared.collect()),
                Ok(())
            );
        }
    }

    /// A new capability that only reads fails this until it's in the level.
    #[test]
    fn read_only_is_every_read_that_stays_on_the_device() {
        let expected: BTreeSet<_> = operations()
            .filter_map(|operation| match policy_for(operation) {
                Some(Access::Grant(policy)) => Some(policy),
                _ => None,
            })
            .filter(|policy| matches!(policy.approval, ApprovalRule::Never))
            .map(|policy| policy.capability)
            .filter(|c| !c.reveals_secrets() && !c.externally_observable())
            .collect();
        assert_eq!(AccessLevel::ReadOnly.capabilities(), expected);
    }

    #[test]
    fn transact_adds_exactly_these() {
        let added: BTreeSet<_> = AccessLevel::Transact
            .capabilities()
            .difference(&AccessLevel::ReadOnly.capabilities())
            .map(|c| c.key())
            .collect();
        let expected = [
            "wallet.create_offer",
            "wallet.resolve_handle",
            "wallet.send_transaction",
            "wallet.send_xch",
            "wallet.sign_coin_spends",
            "wallet.sign_message",
        ];
        assert_eq!(added, expected.into());
    }

    #[test]
    fn only_reads_join_a_saved_level() {
        use Capability::*;
        // As if the level had only these when it was saved.
        let saved = [WalletGetCoins, WalletSendXch, WalletGetSecretKey].into();

        let held = AccessLevel::Transact.held(&saved);
        let mut expected = AccessLevel::ReadOnly.capabilities();
        expected.insert(WalletSendXch);
        assert_eq!(held, expected);

        // Nothing saved from a higher level leaks into a lower one.
        assert_eq!(
            AccessLevel::ReadOnly.held(&saved),
            AccessLevel::ReadOnly.capabilities()
        );
    }

    #[test]
    fn levels_are_stored_by_name() {
        assert_eq!(json!(AccessLevel::ALL), json!(["readOnly", "transact"]));
    }
}
