use sage_auth::{AccessLevel, Capability};

use crate::UserBridgeCapability;

impl UserBridgeCapability {
    /// The wallet capability that the gate checks, or `None` if only Apps have it.
    pub(crate) fn shared_capability(self) -> Option<Capability> {
        Capability::from_key(self.key())
    }

    /// Whether an app with the level may hold it. A level only limits wallet capabilities.
    pub(crate) fn is_in_level(self, level: AccessLevel) -> bool {
        self.shared_capability()
            .is_none_or(|shared| level.capabilities().contains(&shared))
    }
}

#[cfg(test)]
mod tests {
    use UserBridgeCapability::*;

    use super::*;
    use crate::get_user_capability_definition;

    #[test]
    fn every_wallet_capability_is_shared_except_the_listener() {
        for &capability in UserBridgeCapability::ALL {
            let expected = capability.key().starts_with("wallet.")
                && capability != WalletListenSelectedWalletChanged;
            let shared = capability.shared_capability();
            assert_eq!(shared.is_some(), expected, "{capability:?}");
            if let Some(shared) = shared {
                assert_eq!(shared.key(), capability.key());
            }
        }
    }

    #[test]
    fn there_are_26_shared_capabilities() {
        let shared = UserBridgeCapability::ALL
            .iter()
            .filter(|capability| capability.shared_capability().is_some());
        assert_eq!(shared.count(), 26);
    }

    #[test]
    fn no_level_holds_the_secret_key_or_sends_without_asking() {
        for &level in AccessLevel::ALL {
            assert!(!WalletGetSecretKey.is_in_level(level));
            assert!(!WalletSendXchAutoSubmit.is_in_level(level));
        }
    }

    /// What installed apps were granted alongside depends on these, so they're written out.
    #[test]
    fn security_flags_are_unchanged() {
        let observable = [
            WalletResolveHandle,
            WalletSendXch,
            WalletSignCoinSpends,
            WalletCreateOffer,
            WalletSignMessage,
            WalletSendTransaction,
            EnvironmentOpenExternalUrl,
        ];
        for &capability in UserBridgeCapability::ALL {
            let flags = get_user_capability_definition(capability).flags();
            assert_eq!(
                flags.externally_observable(),
                observable.contains(&capability),
                "{capability:?}"
            );
            assert_eq!(
                flags.accesses_sensitive_secret(),
                capability == WalletGetSecretKey,
                "{capability:?}"
            );
        }
    }
}
