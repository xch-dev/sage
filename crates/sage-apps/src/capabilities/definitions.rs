use std::collections::BTreeMap;

use crate::{
    CapabilityDefinition, CapabilityFlags, SystemBridgeCapability, SystemCapabilityDefinition,
    UserBridgeCapability, UserCapabilityDefinition,
};

pub(crate) fn get_user_capability_definition(
    capability: UserBridgeCapability,
) -> UserCapabilityDefinition {
    match capability {
        UserBridgeCapability::StoragePersistentWebview => CapabilityDefinition::new(
            capability,
            "Persistent storage",
            "Allows the app to store data on this device between sessions.",
            CapabilityFlags::new(false, false, true, true, true),
        ),
        UserBridgeCapability::BridgeSend => CapabilityDefinition::new(
            capability,
            "Bridge messaging",
            "Allows the app to send messages through the Sage bridge. (Only for sandbox tests)",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppGetCapabilities => CapabilityDefinition::new(
            capability,
            "Read granted capabilities",
            "Allows the app to read the capabilities currently visible to it.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppGetInfo => CapabilityDefinition::new(
            capability,
            "Read app information",
            "Allows the app to read its Sage app identity and permission information.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppLifecycleReadyToStop => CapabilityDefinition::new(
            capability,
            "Acknowledge app shutdown",
            "Allows the app to acknowledge that it is ready to stop after a lifecycle request.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppLifecycleSetBeforeStopListener => CapabilityDefinition::new(
            capability,
            "Listen before app shutdown",
            "Allows the app to register a before-stop lifecycle listener.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppRequestCapabilityGrant => CapabilityDefinition::new(
            capability,
            "Request additional capability",
            "Allows the app to request a capability grant after installation.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppRequestNetworkWhitelistGrant => CapabilityDefinition::new(
            capability,
            "Request network access",
            "Allows the app to request access to an additional network target after installation.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::AppRequestPermissionGrants => CapabilityDefinition::new(
            capability,
            "Request additional permissions",
            "Allows the app to request additional capabilities and network targets in one approval after installation.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::WalletGetWallet => CapabilityDefinition::new(
            capability,
            "Read wallet",
            "Allows the app to read public information about the selected wallet.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetSecretKey => CapabilityDefinition::new(
            capability,
            "Read wallet secret key",
            "Allows the app to read wallet secrets, including the mnemonic or private key when available.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletSendXch => CapabilityDefinition::new(
            capability,
            "Send XCH",
            "Allows the app to request XCH transactions from your wallet.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletSendXchAutoSubmit => CapabilityDefinition::new(
            capability,
            "Automatic XCH send",
            "Allows the app to submit XCH transactions without asking for per-transaction approval.",
            CapabilityFlags::wallet(capability, false, true, false),
        ),
        UserBridgeCapability::WalletGetSyncStatus => CapabilityDefinition::new(
            capability,
            "Read sync status",
            "Allows the app to read wallet sync status and current wallet balance summary.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetVersion => CapabilityDefinition::new(
            capability,
            "Read wallet version",
            "Allows the app to read the current Sage wallet version.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetXchUsdPrice => CapabilityDefinition::new(
            capability,
            "Read XCH/USD price",
            "Allows the app to read the current estimated XCH price in USD.",
            CapabilityFlags::wallet(capability, true, false, true),
        ),
        UserBridgeCapability::WalletCheckAddress => CapabilityDefinition::new(
            capability,
            "Check address",
            "Allows the app to validate whether an address belongs to this wallet.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        // Resolving a handle sends it to the XCHandles API, so the app chooses what is sent
        // to an outside server. That makes it externally observable, which also keeps it
        // from being granted alongside secret access.
        UserBridgeCapability::WalletResolveHandle => CapabilityDefinition::new(
            capability,
            "Resolve XCHandles",
            "Allows the app to look up XCHandles handles, which sends them to the XCHandles API, and verify them against the blockchain.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        // Known handles come from the local store only, but reveal which handles have been
        // looked up in any wallet on this network, so they need their own grant.
        UserBridgeCapability::WalletGetHandles => CapabilityDefinition::new(
            capability,
            "Read known XCHandles",
            "Allows the app to read the XCHandles handles Sage has already verified on this network, in any wallet, including which ones this wallet owns and which handles point to an address.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        // Contacts come from the local store only, but are personal, so they need their own
        // grant. Apps can only read them.
        UserBridgeCapability::WalletGetContacts => CapabilityDefinition::new(
            capability,
            "Read address book",
            "Allows the app to read the contacts in your address book, which every wallet on this network shares, including their names, notes, addresses, and handles.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletFilterUnlockedCoins => CapabilityDefinition::new(
            capability,
            "Filter unlocked wallet coins",
            "Allows the app to check which supplied coin IDs are currently spendable.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetAssetCoins => CapabilityDefinition::new(
            capability,
            "Read wallet asset coins",
            "Allows the app to list spendable XCH, CAT, DID, or NFT coins.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetAssetBalance => CapabilityDefinition::new(
            capability,
            "Read wallet asset balance",
            "Allows the app to read confirmed and spendable balances for XCH, CAT, DID, or NFT assets.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetTokenNames => CapabilityDefinition::new(
            capability,
            "Read saved token names and tickers",
            "Allows the app to look up names and tickers in the selected wallet, including your edits and labels for hidden tokens.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletSignCoinSpends => CapabilityDefinition::new(
            capability,
            "Sign wallet coin spends",
            "Allows the app to request signatures for custom coin spends after per-request approval.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletCreateOffer => CapabilityDefinition::new(
            capability,
            "Create offers",
            "Allows the app to request offers made from your wallet's coins after per-request approval. The offer is listed on the Offers page and its coins are reserved. A partial offer locks its coins on chain until it's filled or cancelled.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletSignMessage => CapabilityDefinition::new(
            capability,
            "Sign wallet messages",
            "Allows the app to request a message signature after per-request approval.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletSendTransaction => CapabilityDefinition::new(
            capability,
            "Broadcast wallet transactions",
            "Allows the app to submit an already signed spend bundle to the Chia network.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetPublicKeys => CapabilityDefinition::new(
            capability,
            "Read wallet public keys",
            "Allows the app to read public keys derived by the active wallet.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetDerivations => CapabilityDefinition::new(
            capability,
            "Read derivations",
            "Allows the app to read wallet derivation records and addresses.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetSpendableCoinCount => CapabilityDefinition::new(
            capability,
            "Read spendable coin count",
            "Allows the app to read the number of spendable coins in the wallet.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetCoinsByIds => CapabilityDefinition::new(
            capability,
            "Read coins by IDs",
            "Allows the app to read specific wallet coin records by coin ID.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetCoins => CapabilityDefinition::new(
            capability,
            "Read coins",
            "Allows the app to list wallet coins.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetPendingTransactions => CapabilityDefinition::new(
            capability,
            "Read pending transactions",
            "Allows the app to read pending wallet transactions.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetTransaction => CapabilityDefinition::new(
            capability,
            "Read transaction",
            "Allows the app to read a wallet transaction by height.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletGetTransactions => CapabilityDefinition::new(
            capability,
            "Read transactions",
            "Allows the app to list wallet transactions.",
            CapabilityFlags::wallet(capability, true, true, true),
        ),
        UserBridgeCapability::WalletListenSelectedWalletChanged => CapabilityDefinition::new(
            capability,
            "Observe selected wallet changes",
            "Allows the app to receive the fingerprint when Sage switches to a wallet where the app is installed.",
            CapabilityFlags::new(false, false, true, true, true),
        ),
        UserBridgeCapability::EnvironmentThemeGetCurrent => CapabilityDefinition::new(
            capability,
            "Read current theme",
            "Allows the app to read Sage's current theme.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::EnvironmentThemeCssVars => CapabilityDefinition::new(
            capability,
            "Use Sage theme CSS variables",
            "Allows Sage to inject current theme CSS variables into the app runtime.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::EnvironmentThemeListenChanged => CapabilityDefinition::new(
            capability,
            "Observe theme changes",
            "Allows the app to receive events when Sage's theme changes.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::EnvironmentGetNetwork => CapabilityDefinition::new(
            capability,
            "Read current network",
            "Allows the app to read Sage's currently active network information.",
            CapabilityFlags::new(false, false, true, false, true),
        ),
        UserBridgeCapability::EnvironmentOpenExternalUrl => CapabilityDefinition::new(
            capability,
            "Open external links",
            "Allows the app to request opening an HTTP or HTTPS link in your default browser. Every link requires approval, and the destination can observe the request.",
            CapabilityFlags::new(true, false, true, false, true),
        ),
    }
}

pub(crate) fn get_system_capability_definition(
    capability: SystemBridgeCapability,
) -> SystemCapabilityDefinition {
    match capability {
        SystemBridgeCapability::RuntimeManagerListRuntimes => CapabilityDefinition::new(
            capability,
            "List app runtimes",
            "Allows the system app to inspect running Sage app runtimes.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerFocusTaskbarRuntime => CapabilityDefinition::new(
            capability,
            "Focus taskbar app runtime",
            "Allows the system app to focus running Sage taskbar app runtime.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerHideRuntime => CapabilityDefinition::new(
            capability,
            "Hide app runtime",
            "Allows the system app to hide running Sage app runtime.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerKillRuntime => CapabilityDefinition::new(
            capability,
            "Kill app runtime",
            "Allows the system app to stop running Sage app runtime.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerGetActiveTaskbarRuntime => CapabilityDefinition::new(
            capability,
            "Get active runtime",
            "Allows the system app to retrieve the currently active Sage app runtime.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerListenRuntimesChanged => CapabilityDefinition::new(
            capability,
            "Observe runtime changes",
            "Allows the system app to receive events when Sage app runtimes change.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerListenActiveTaskbarRuntimeChanged => {
            CapabilityDefinition::new(
                capability,
                "Observe active runtime changes",
                "Allows the system app to receive events when the active Sage app runtime changes.",
                system_app_flags(),
            )
        }
        SystemBridgeCapability::RuntimeManagerHideSelf => CapabilityDefinition::new(
            capability,
            "Hide itself",
            "Allows the system app to hide its own runtime.",
            system_app_flags(),
        ),
        SystemBridgeCapability::RuntimeManagerCloseSelf => CapabilityDefinition::new(
            capability,
            "Close itself",
            "Allows the system app to close its own runtime.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppUpdateRead => CapabilityDefinition::new(
            capability,
            "Read app update review context",
            "Allows the system app to read update information for installed Sage apps.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppUpdateApply => CapabilityDefinition::new(
            capability,
            "Apply app updates",
            "Allows the system app to download and apply approved Sage app updates.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppRegistryListenListedAppsChanged => CapabilityDefinition::new(
            capability,
            "Observe listed apps changes",
            "Allows the system app to receive events when installed/listed Sage apps change.",
            system_app_flags(),
        ),
        SystemBridgeCapability::CapabilityDefinitionsRead => CapabilityDefinition::new(
            capability,
            "Read capability definitions",
            "Allows the system app to read Sage capability definitions.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppPermissionsRead => CapabilityDefinition::new(
            capability,
            "Read app permissions",
            "Allows the system app to read app permissions for review.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppPermissionsApply => CapabilityDefinition::new(
            capability,
            "Apply app permissions",
            "Allows the system app to apply reviewed app permission changes.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppInstallPreview => CapabilityDefinition::new(
            capability,
            "Preview app installs",
            "Allows the system app to preview URL and ZIP app installations.",
            system_app_flags(),
        ),
        SystemBridgeCapability::AppInstallApply => CapabilityDefinition::new(
            capability,
            "Install apps",
            "Allows the system app to install Sage apps after review.",
            system_app_flags(),
        ),
        SystemBridgeCapability::FileSystemSelectFile => CapabilityDefinition::new(
            capability,
            "Select file",
            "Allows the system app to ask the user to select a local file.",
            system_app_flags(),
        ),
        SystemBridgeCapability::BridgeApprovalList => CapabilityDefinition::new(
            capability,
            "List bridge approvals",
            "Allows the system app to list pending bridge approvals.",
            system_app_flags(),
        ),
        SystemBridgeCapability::BridgeApprovalResolve => CapabilityDefinition::new(
            capability,
            "Resolve bridge approval",
            "Allows the system app to resolve a pending bridge approval.",
            system_app_flags(),
        ),
        SystemBridgeCapability::BridgeApprovalListenApprovalsChanged => CapabilityDefinition::new(
            capability,
            "Listen for bridge approval changes",
            "Allows the system app to listen for changes in pending bridge approvals.",
            system_app_flags(),
        ),
        SystemBridgeCapability::DonationGetDetails => CapabilityDefinition::new(
            capability,
            "Get details for donation",
            "Allows the system app to retrieve details to send donation.",
            system_app_flags(),
        ),
        SystemBridgeCapability::SandboxGetState => CapabilityDefinition::new(
            capability,
            "Read sandbox state",
            "Allows the system app to read Sage app sandbox test state.",
            system_app_flags(),
        ),
        SystemBridgeCapability::SandboxRerunTests => CapabilityDefinition::new(
            capability,
            "Re-run sandbox tests",
            "Allows the system app to re-run Sage app sandbox tests.",
            system_app_flags(),
        ),
        SystemBridgeCapability::SandboxListenStateChanged => CapabilityDefinition::new(
            capability,
            "Observe sandbox state changes",
            "Allows the system app to receive events when sandbox test state changes.",
            system_app_flags(),
        ),
        SystemBridgeCapability::WalletListWallets => CapabilityDefinition::new(
            capability,
            "List wallets",
            "Allows the system app to list wallets available in Sage.",
            system_app_flags(),
        ),
    }
}

pub(crate) fn user_registry() -> BTreeMap<UserBridgeCapability, UserCapabilityDefinition> {
    UserBridgeCapability::ALL
        .iter()
        .copied()
        .map(|capability| (capability, get_user_capability_definition(capability)))
        .collect()
}

fn system_app_flags() -> CapabilityFlags {
    CapabilityFlags::new(false, false, true, false, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_gated_signing_does_not_claim_secret_exposure() {
        for capability in [
            UserBridgeCapability::WalletSignCoinSpends,
            UserBridgeCapability::WalletCreateOffer,
            UserBridgeCapability::WalletSignMessage,
        ] {
            let flags = get_user_capability_definition(capability).flags();

            assert!(flags.externally_observable());
            assert!(!flags.accesses_sensitive_secret());
            assert!(flags.requestable_by_app());
            assert!(flags.user_grantable());
            assert!(flags.shared_with_app());
        }
    }

    #[test]
    fn resolving_handles_is_external_but_reading_known_handles_is_not() {
        let resolve =
            get_user_capability_definition(UserBridgeCapability::WalletResolveHandle).flags();

        assert!(resolve.externally_observable());
        assert!(!resolve.accesses_sensitive_secret());
        assert!(resolve.requestable_by_app());
        assert!(resolve.user_grantable());
        assert!(resolve.shared_with_app());

        let read = get_user_capability_definition(UserBridgeCapability::WalletGetHandles).flags();

        assert!(!read.externally_observable());
        assert!(!read.accesses_sensitive_secret());
        assert!(read.requestable_by_app());
        assert!(read.user_grantable());
        assert!(read.shared_with_app());
    }

    #[test]
    fn reading_contacts_is_not_external() {
        let flags = get_user_capability_definition(UserBridgeCapability::WalletGetContacts).flags();

        assert!(!flags.externally_observable());
        assert!(!flags.accesses_sensitive_secret());
        assert!(flags.requestable_by_app());
        assert!(flags.user_grantable());
        assert!(flags.shared_with_app());
    }

    #[test]
    fn opening_external_urls_is_external_but_not_user_grantable() {
        let flags =
            get_user_capability_definition(UserBridgeCapability::EnvironmentOpenExternalUrl)
                .flags();

        assert!(flags.externally_observable());
        assert!(!flags.accesses_sensitive_secret());
        assert!(flags.requestable_by_app());
        assert!(!flags.user_grantable());
        assert!(flags.shared_with_app());
    }
}
