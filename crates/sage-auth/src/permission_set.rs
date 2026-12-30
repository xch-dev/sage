use std::collections::BTreeSet;

use crate::Capability;
// The sets are lists of capabilities.
#[allow(clippy::enum_glob_use)]
use crate::Capability::*;

/// A named group of capabilities that a user can pick for a caller. The gate only checks the
/// capabilities. Full access isn't one, because it means acting as the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionSet {
    /// Read the wallet, without its secrets or anything that lets the caller choose what is sent
    /// to an outside server.
    ReadOnly,
    /// Also build unsigned transactions for someone else to sign.
    PrepareOnly,
}

const READS: &[Capability] = &[
    WalletGetWallet,
    WalletGetWallets,
    WalletGetAddress,
    WalletGetSyncStatus,
    WalletGetVersion,
    WalletGetXchUsdPrice,
    WalletCheckAddress,
    WalletGetHandles,
    WalletGetContacts,
    WalletGetDerivations,
    WalletGetSpendableCoinCount,
    WalletGetCoinsByIds,
    WalletGetCoins,
    WalletGetAreCoinsSpendable,
    WalletGetPendingTransactions,
    WalletGetTransaction,
    WalletGetTransactions,
    WalletGetTokens,
    WalletGetNfts,
    WalletGetDids,
    WalletGetOptions,
    WalletGetOffers,
    WalletGetDatabaseStats,
    WalletGetNodeInfo,
    WalletGetPublicKeys,
    WalletGetAssetBalance,
    WalletGetTokenNames,
    WalletGetAssetCoins,
    WalletFilterUnlockedCoins,
];

impl PermissionSet {
    pub const ALL: &'static [Self] = &[Self::ReadOnly, Self::PrepareOnly];

    pub fn capabilities(self) -> BTreeSet<Capability> {
        let mut capabilities: BTreeSet<_> = READS.iter().copied().collect();
        if self == Self::PrepareOnly {
            capabilities.insert(WalletPrepareTransactions);
        }
        capabilities
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Access, ApprovalRule, CallerId, HOST_OPERATIONS, Policy, operations, policy_for,
        validate_grant,
    };

    fn policies() -> impl Iterator<Item = &'static Policy> {
        operations().filter_map(|operation| match policy_for(operation) {
            Some(Access::Grant(policy)) => Some(policy),
            _ => None,
        })
    }

    /// A new capability that only reads fails this until it's added to the set.
    #[test]
    fn read_only_is_every_shareable_read_that_stays_on_the_device() {
        let expected: BTreeSet<_> = policies()
            .filter(|policy| matches!(policy.approval, ApprovalRule::Never))
            .map(|policy| policy.capability)
            .filter(|c| !c.is_app_only() && !c.externally_observable())
            .collect();
        assert_eq!(PermissionSet::ReadOnly.capabilities(), expected);
    }

    #[test]
    fn read_only_has_nothing_that_signs_or_can_be_prepared() {
        let read_only = PermissionSet::ReadOnly.capabilities();
        assert!(!read_only.contains(&WalletPrepareTransactions));
        for policy in policies().filter(|policy| read_only.contains(&policy.capability)) {
            assert!(!policy.signs && !policy.preparable, "{policy:?}");
        }
    }

    /// Neither set lets RPC clients do more than the endpoints they had.
    #[test]
    fn token_names_have_no_endpoint_and_partial_offers_are_in_no_set() {
        for operation in operations() {
            if let Some(Access::Grant(policy)) = policy_for(operation)
                && policy.capability == WalletGetTokenNames
            {
                assert!(HOST_OPERATIONS.contains(&operation), "{operation}");
            }
        }
        for set in PermissionSet::ALL {
            assert!(!set.capabilities().contains(&WalletCreateOffer));
        }
    }

    #[test]
    fn prepare_only_adds_one_capability() {
        let mut expected = PermissionSet::ReadOnly.capabilities();
        expected.insert(WalletPrepareTransactions);
        assert_eq!(PermissionSet::PrepareOnly.capabilities(), expected);
    }

    #[test]
    fn every_set_can_be_granted_to_anyone() {
        for set in PermissionSet::ALL {
            for id in [
                CallerId::App("a".into()),
                CallerId::Agent("a".into()),
                CallerId::Rpc,
            ] {
                assert_eq!(validate_grant(&id, &set.capabilities()), Ok(()), "{set:?}");
            }
        }
    }
}
