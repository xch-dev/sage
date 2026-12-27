use std::collections::{BTreeMap, BTreeSet};

use sage_auth::AccessLevel;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    CapabilityDefinition, CapabilityFlags, SageGrantedNetworkPermissions, SageGrantedPermissions,
    SageGrantedSystemPermissions, SageNetworkWhitelistEntry, SageNetworkWhitelistEntryView,
    SageRequestedPermissions, SystemBridgeCapability, UserBridgeCapability,
};

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageAppCapabilityFlagsView {
    externally_observable: bool,
    accesses_sensitive_secret: bool,
    requestable_by_app: bool,
    user_grantable: bool,
}

#[derive(Debug, Clone, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageAppCapabilityDefinitionView {
    key: String,
    label: String,
    description: String,
    flags: SageAppCapabilityFlagsView,
    /// The access levels that include it, or null if a level doesn't limit it.
    levels: Option<Vec<AccessLevel>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageGrantedPermissionsInput {
    /// Gives the app every wallet capability it asks for that the level has, instead of those in
    /// `capabilities`.
    level: Option<AccessLevel>,
    capabilities: BTreeSet<UserBridgeCapability>,
    network: SageGrantedNetworkPermissionsInput,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageGrantedNetworkPermissionsInput {
    #[serde(default)]
    whitelist: BTreeSet<SageNetworkWhitelistEntry>,

    #[serde(default)]
    whitelist_by_network: BTreeMap<String, BTreeSet<SageNetworkWhitelistEntry>>,
}

#[derive(Debug, Clone, Serialize, Type, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageGrantedPermissionsView {
    level: Option<AccessLevel>,
    capabilities: BTreeSet<UserBridgeCapability>,
    network: SageGrantedNetworkPermissionsView,
}

#[derive(Debug, Clone, Serialize, Type, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageGrantedNetworkPermissionsView {
    whitelist: BTreeSet<SageNetworkWhitelistEntryView>,

    #[serde(default)]
    whitelist_by_network: BTreeMap<String, BTreeSet<SageNetworkWhitelistEntryView>>,
}

#[derive(Debug, Clone, Serialize, Type, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SageGrantedSystemPermissionsView {
    capabilities: Vec<SystemBridgeCapability>,
}

impl SageGrantedPermissionsInput {
    pub fn new(
        capabilities: impl IntoIterator<Item = UserBridgeCapability>,
        network_whitelist: impl IntoIterator<Item = SageNetworkWhitelistEntry>,
        network_whitelist_by_network: BTreeMap<String, BTreeSet<SageNetworkWhitelistEntry>>,
    ) -> Self {
        Self {
            level: None,
            capabilities: capabilities.into_iter().collect(),
            network: SageGrantedNetworkPermissionsInput {
                whitelist: network_whitelist.into_iter().collect(),
                whitelist_by_network: network_whitelist_by_network,
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn at_level(
        level: AccessLevel,
        capabilities: impl IntoIterator<Item = UserBridgeCapability>,
    ) -> Self {
        Self {
            level: Some(level),
            ..Self::new(capabilities, [], BTreeMap::new())
        }
    }

    /// What the user just chose. For an update, use `resolve_update`.
    pub fn resolve(
        &self,
        requested: &SageRequestedPermissions,
    ) -> anyhow::Result<SageGrantedPermissions> {
        let Some(level) = self.level else {
            return self.resolve_exactly(requested);
        };
        let others = self.capabilities.iter().copied();
        let others = others.filter(|capability| capability.shared_capability().is_none());
        let wallet = requested.capabilities().user_grantable().into_iter();
        let wallet = wallet.filter(|c| c.shared_capability().is_some() && c.is_in_level(level));
        Self {
            capabilities: others.chain(wallet).collect(),
            ..self.clone()
        }
        .resolve_exactly(requested)
    }

    /// What the user agreed to for an update. Within the same level, that's only what they were
    /// shown.
    pub fn resolve_update(
        active: &SageGrantedPermissions,
        requested: &SageRequestedPermissions,
        additional: Option<Self>,
    ) -> anyhow::Result<SageGrantedPermissions> {
        let retained = Self::from((active, requested));
        let Some(additional) = additional else {
            return retained.resolve_exactly(requested);
        };
        let level = additional.level;
        let granted = Self {
            level,
            ..retained.with_additional(additional)
        };
        if level == active.level() {
            granted.resolve_exactly(requested)
        } else {
            granted.resolve(requested)
        }
    }

    fn resolve_exactly(
        &self,
        requested: &SageRequestedPermissions,
    ) -> anyhow::Result<SageGrantedPermissions> {
        SageGrantedPermissions::with_level(
            requested,
            self.level,
            self.capabilities.iter().copied(),
            self.network.whitelist.iter().cloned(),
            self.network.whitelist_by_network.clone(),
        )
    }

    pub(crate) fn has_capability(&self, capability: UserBridgeCapability) -> bool {
        self.capabilities.contains(&capability)
    }

    fn with_additional(mut self, additional: SageGrantedPermissionsInput) -> Self {
        self.capabilities.extend(additional.capabilities);

        self.network.whitelist.extend(additional.network.whitelist);

        for (network_id, entries) in additional.network.whitelist_by_network {
            self.network
                .whitelist_by_network
                .entry(network_id)
                .or_default()
                .extend(entries);
        }

        self
    }
}

impl From<&SageGrantedPermissions> for SageGrantedPermissionsView {
    fn from(permissions: &SageGrantedPermissions) -> Self {
        Self {
            level: permissions.level(),
            network: permissions.network().into(),
            capabilities: permissions.shared_capabilities().iter().copied().collect(),
        }
    }
}

impl From<&SageGrantedNetworkPermissions> for SageGrantedNetworkPermissionsView {
    fn from(value: &SageGrantedNetworkPermissions) -> Self {
        Self {
            whitelist: value.whitelist().iter().map(Into::into).collect(),
            whitelist_by_network: value
                .whitelist_by_network()
                .iter()
                .map(|(network_id, entries)| {
                    (network_id.clone(), entries.iter().map(Into::into).collect())
                })
                .collect(),
        }
    }
}

impl From<&SageGrantedSystemPermissions> for SageGrantedSystemPermissionsView {
    fn from(value: &SageGrantedSystemPermissions) -> Self {
        Self {
            capabilities: value.capabilities().to_vec(),
        }
    }
}

impl From<CapabilityFlags> for SageAppCapabilityFlagsView {
    fn from(flags: CapabilityFlags) -> Self {
        Self {
            externally_observable: flags.externally_observable(),
            accesses_sensitive_secret: flags.accesses_sensitive_secret(),
            requestable_by_app: flags.requestable_by_app(),
            user_grantable: flags.user_grantable(),
        }
    }
}

impl From<CapabilityDefinition<UserBridgeCapability>> for SageAppCapabilityDefinitionView {
    fn from(definition: CapabilityDefinition<UserBridgeCapability>) -> Self {
        Self {
            key: definition.capability().key().to_string(),
            label: definition.label().to_string(),
            description: definition.description().to_string(),
            flags: definition.flags().into(),
            levels: definition.capability().shared_capability().map(|_| {
                (AccessLevel::ALL.iter().copied())
                    .filter(|level| definition.capability().is_in_level(*level))
                    .collect()
            }),
        }
    }
}

/// What the app keeps when its manifest changes. With a level, it also gets the reads that the
/// manifest now asks for, but not a new way to act.
impl From<(&SageGrantedPermissions, &SageRequestedPermissions)> for SageGrantedPermissionsInput {
    fn from((granted, requested): (&SageGrantedPermissions, &SageRequestedPermissions)) -> Self {
        let mut capabilities: BTreeSet<_> = granted
            .capabilities()
            .copied()
            .filter(|capability| requested.capabilities().is_allowed(*capability))
            .collect();

        if let Some(level) = granted.level() {
            let saved = granted.capabilities();
            let held = level.held(&saved.filter_map(|c| c.shared_capability()).collect());
            let grantable = requested.capabilities().user_grantable().into_iter();
            capabilities.extend(
                grantable.filter(|c| c.shared_capability().is_some_and(|c| held.contains(&c))),
            );
        }

        let network_whitelist = granted
            .network()
            .whitelist_iter()
            .filter(|entry| requested.network().whitelist().is_allowed(entry))
            .cloned()
            .chain(requested.network().whitelist().required().cloned());

        let mut whitelist_by_network = granted
            .network()
            .whitelist_by_network()
            .iter()
            .filter_map(|(network_id, granted_entries)| {
                let requested_whitelist =
                    requested.network().whitelist_by_network().get(network_id)?;

                let entries = granted_entries
                    .iter()
                    .filter(|entry| requested_whitelist.is_allowed(entry))
                    .cloned()
                    .collect::<BTreeSet<_>>();

                if entries.is_empty() {
                    None
                } else {
                    Some((network_id.clone(), entries))
                }
            })
            .collect::<BTreeMap<_, _>>();

        for (network_id, requested_whitelist) in requested.network().whitelist_by_network() {
            let required = requested_whitelist.required().cloned().collect::<Vec<_>>();

            if !required.is_empty() {
                whitelist_by_network
                    .entry(network_id.clone())
                    .or_default()
                    .extend(required);
            }
        }

        Self {
            level: granted.level(),
            ..Self::new(capabilities, network_whitelist, whitelist_by_network)
        }
    }
}
