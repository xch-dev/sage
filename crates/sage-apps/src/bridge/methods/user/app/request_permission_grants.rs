use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    AskedPermissions, BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools,
    PermissionGrantCapabilityApproval, PermissionGrantNetworkTarget, RustBridgeApprovalBody,
    RustBridgeApprovalRequest, RustBridgeRequest, SageNetworkWhitelistEntry, UserBridgeCapability,
    ensure_user_has_not_fixed_access, get_user_capability_definition, grant_failed,
    grant_permissions, parse_required_params,
};

#[derive(Debug, Clone, Copy)]
pub struct AppRequestPermissionGrants;

#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestPermissionGrantsParams {
    #[serde(default)]
    pub capabilities: Vec<UserBridgeCapability>,

    #[serde(default)]
    pub network_whitelist: Vec<PermissionGrantNetworkTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionGrantsResult {
    pub granted: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub already_granted: Option<bool>,

    pub capabilities: Vec<UserBridgeCapability>,
    pub network_whitelist: Vec<PermissionGrantNetworkTarget>,
    pub full_granted_capabilities: Vec<UserBridgeCapability>,
    pub full_granted_network_whitelist: Vec<SageNetworkWhitelistEntry>,
    pub full_granted_network_whitelist_by_network: BTreeMap<String, Vec<SageNetworkWhitelistEntry>>,
}

fn ensure_capability_requestable_by_app(
    capability: UserBridgeCapability,
) -> Result<(), BridgeMethodHandleError> {
    let definition = get_user_capability_definition(capability);

    if !definition.flags().requestable_by_app() {
        return Err(BridgeMethodHandleError::invalid_request(format!(
            "capability cannot be requested by app: {}",
            capability.key()
        )));
    }

    Ok(())
}

fn normalized_params(
    params: RequestPermissionGrantsParams,
) -> Result<RequestPermissionGrantsParams, BridgeMethodHandleError> {
    let capabilities = params
        .capabilities
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let network_whitelist = params
        .network_whitelist
        .into_iter()
        .map(|mut target| {
            if let Some(network_id) = &target.network_id {
                let network_id = network_id.trim();
                if network_id.is_empty() {
                    return Err(BridgeMethodHandleError::invalid_request(
                        "network id cannot be empty",
                    ));
                }
                target.network_id = Some(network_id.to_string());
            }
            Ok(target)
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();

    if capabilities.is_empty() && network_whitelist.is_empty() {
        return Err(BridgeMethodHandleError::invalid_request(
            "permission grant request must include at least one capability or network target",
        ));
    }

    for capability in &capabilities {
        ensure_capability_requestable_by_app(*capability)?;
    }

    Ok(RequestPermissionGrantsParams {
        capabilities,
        network_whitelist,
    })
}

fn validate_grants_allowed_by_manifest(
    ctx: &BridgeContext<'_>,
    params: &RequestPermissionGrantsParams,
) -> Result<(), BridgeMethodHandleError> {
    ctx.app
        .try_with(|app| {
            let requested = app.common().requested_permissions();
            let mut granted = app.common().granted_permissions().clone();

            for capability in &params.capabilities {
                granted = granted.with_capability_added(requested, *capability)?;
            }

            for target in &params.network_whitelist {
                granted = match &target.network_id {
                    Some(network_id) => granted.with_network_whitelist_entry_for_network_added(
                        requested,
                        network_id,
                        target.entry.clone(),
                    )?,
                    None => granted
                        .with_network_whitelist_entry_added(requested, target.entry.clone())?,
                };
            }

            Ok::<_, anyhow::Error>(())
        })
        .map_err(|err| {
            BridgeMethodHandleError::invalid_request(format!(
                "requested permissions cannot be granted: {err}"
            ))
        })
}

fn missing_grants(
    ctx: &BridgeContext<'_>,
    params: &RequestPermissionGrantsParams,
) -> (
    Vec<PermissionGrantCapabilityApproval>,
    Vec<PermissionGrantNetworkTarget>,
) {
    ctx.app.with(|app| {
        let granted = app.granted_permissions();
        let capabilities = params
            .capabilities
            .iter()
            .filter(|capability| !granted.has_capability(**capability))
            .map(|capability| PermissionGrantCapabilityApproval {
                capability: *capability,
                definition: get_user_capability_definition(*capability).into(),
            })
            .collect();

        let network_whitelist = params
            .network_whitelist
            .iter()
            .filter(|target| !granted.has_network_target(target))
            .cloned()
            .collect();

        (capabilities, network_whitelist)
    })
}

#[async_trait]
impl BridgeMethod for AppRequestPermissionGrants {
    fn name(&self) -> &'static str {
        "app.requestPermissionGrants"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::user(UserBridgeCapability::AppRequestPermissionGrants)
    }

    fn approval_request(
        &self,
        ctx: BridgeContext<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let params = normalized_params(parse_required_params(self, request)?)?;
        let (capabilities, network_whitelist) = missing_grants(&ctx, &params);

        if !capabilities.is_empty() || !network_whitelist.is_empty() {
            ensure_user_has_not_fixed_access(&ctx)?;
        }
        validate_grants_allowed_by_manifest(&ctx, &params)?;

        if capabilities.is_empty() && network_whitelist.is_empty() {
            return Ok(None);
        }

        Ok(Some(RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::PermissionGrants {
                capabilities,
                network_whitelist,
            },
        }))
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params = normalized_params(parse_required_params(self, request)?)?;
        let asked = AskedPermissions {
            capabilities: params.capabilities.iter().copied().collect(),
            network_whitelist: params.network_whitelist.iter().cloned().collect(),
        };

        let update = grant_permissions(
            tools.app_handle,
            tools.host_state,
            &ctx.app.id(),
            asked,
            ctx.approved,
        )
        .await
        .map_err(|err| grant_failed("permissions", &err))?;

        let change = update.change();
        let already_granted = change.capabilities().is_empty()
            && change.network_whitelist().is_empty()
            && change.network_whitelist_by_network().is_empty();

        Ok(Box::new(RequestPermissionGrantsResult {
            granted: true,
            already_granted: already_granted.then_some(true),
            capabilities: params.capabilities,
            network_whitelist: params.network_whitelist,
            full_granted_capabilities: change.capabilities().full.clone(),
            full_granted_network_whitelist: change.network_whitelist().full.clone(),
            full_granted_network_whitelist_by_network: change
                .network_whitelist_by_network()
                .full
                .clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use sage_auth::AccessLevel;
    use serde_json::json;

    use super::*;
    use crate::{
        AppRequestCapabilityGrant, AppRequestNetworkWhitelistGrant, BridgeRegistryKind,
        SharedSageApp, app_asking_for, bridge_request, refused_by_level,
    };

    fn target(host: &str) -> PermissionGrantNetworkTarget {
        PermissionGrantNetworkTarget {
            entry: SageNetworkWhitelistEntry::new("https", host).unwrap(),
            network_id: None,
        }
    }

    #[test]
    fn rejects_empty_batch() {
        let err = normalized_params(RequestPermissionGrantsParams {
            capabilities: vec![],
            network_whitelist: vec![],
        })
        .expect_err("empty batches must be rejected");

        assert!(format!("{err:?}").contains("at least one"));
    }

    #[test]
    fn accepts_mixed_batch_and_removes_duplicates() {
        let params = normalized_params(RequestPermissionGrantsParams {
            capabilities: vec![
                UserBridgeCapability::WalletSendXch,
                UserBridgeCapability::WalletSendXch,
            ],
            network_whitelist: vec![target("api.example.com"), target("api.example.com")],
        })
        .expect("mixed batch should be valid");

        assert_eq!(params.capabilities.len(), 1);
        assert_eq!(params.network_whitelist.len(), 1);
    }

    #[test]
    fn rejects_non_requestable_capability_in_batch() {
        let err = normalized_params(RequestPermissionGrantsParams {
            capabilities: vec![UserBridgeCapability::WalletSendXchAutoSubmit],
            network_whitelist: vec![],
        })
        .expect_err("auto-submit send must not be requestable by running apps");

        assert!(format!("{err:?}").contains("wallet.send_xch_auto_submit"));
    }

    #[test]
    fn normalizes_network_ids_and_rejects_blank_ones() {
        let params = normalized_params(RequestPermissionGrantsParams {
            capabilities: vec![],
            network_whitelist: vec![PermissionGrantNetworkTarget {
                entry: SageNetworkWhitelistEntry::new("https", "api.example.com").unwrap(),
                network_id: Some(" mainnet ".into()),
            }],
        })
        .expect("trimmed network id should be valid");

        assert_eq!(
            params.network_whitelist[0].network_id.as_deref(),
            Some("mainnet")
        );

        let err = normalized_params(RequestPermissionGrantsParams {
            capabilities: vec![],
            network_whitelist: vec![PermissionGrantNetworkTarget {
                entry: SageNetworkWhitelistEntry::new("https", "api.example.com").unwrap(),
                network_id: Some("  ".into()),
            }],
        })
        .expect_err("blank network id must be rejected");

        assert!(format!("{err:?}").contains("network id cannot be empty"));
    }

    /// Every way to ask for something new, with what it asks for.
    fn requests() -> Vec<(
        &'static dyn BridgeMethod,
        serde_json::Value,
        AskedPermissions,
    )> {
        let send = UserBridgeCapability::WalletSendXch;
        let site = target("new.example.com");
        let on_mainnet = PermissionGrantNetworkTarget {
            network_id: Some("mainnet".to_string()),
            ..site.clone()
        };
        let asks = |capabilities: &[_], sites: &[&PermissionGrantNetworkTarget]| AskedPermissions {
            capabilities: capabilities.iter().copied().collect(),
            network_whitelist: sites.iter().copied().cloned().collect(),
        };
        // The batch also asks for what the app has, which no dialog shows.
        let batch = json!({
            "capabilities": ["wallet.get_coins", "wallet.send_xch"],
            "networkWhitelist": [target("held.example.com"), &site, &on_mainnet],
        });
        vec![
            (
                &AppRequestCapabilityGrant,
                json!({ "capability": "wallet.send_xch" }),
                asks(&[send], &[]),
            ),
            (
                &AppRequestNetworkWhitelistGrant,
                json!(site),
                asks(&[], &[&site]),
            ),
            (
                &AppRequestNetworkWhitelistGrant,
                json!(on_mainnet),
                asks(&[], &[&on_mainnet]),
            ),
            (
                &AppRequestPermissionGrants,
                batch,
                asks(&[send], &[&site, &on_mainnet]),
            ),
        ]
    }

    fn dialog(
        app: &SharedSageApp,
        method: &dyn BridgeMethod,
        params: &serde_json::Value,
    ) -> Result<Option<RustBridgeApprovalBody>, &'static str> {
        let ctx = BridgeContext {
            app,
            approved: None,
        };
        let request = method.approval_request(ctx, &bridge_request(method.name(), params));
        match request {
            Ok(request) => Ok(request.map(|request| request.body)),
            Err(err) => Err(err.code),
        }
    }

    #[test]
    fn only_what_the_dialog_shows_counts_as_approved() {
        let app = app_asking_for(None, &["held.example.com"], &["new.example.com"]);
        for (method, params, shown) in requests() {
            let body = dialog(&app, method, &params).unwrap().unwrap();
            assert_eq!(AskedPermissions::approved(Some(&body)), shown, "{params}");
        }

        let other = RustBridgeApprovalBody::OpenExternalUrl {
            url: "https://example.com".to_string(),
        };
        for body in [None, Some(&other)] {
            assert_eq!(
                AskedPermissions::approved(body),
                AskedPermissions::default()
            );
        }
    }

    #[test]
    fn an_app_with_a_level_is_refused_before_any_dialog() {
        let level = Some(AccessLevel::ReadOnly);
        let app = app_asking_for(level, &["held.example.com"], &["new.example.com"]);
        for (method, params, _) in requests() {
            let refused = dialog(&app, method, &params).unwrap_err();
            assert_eq!(refused, "permission_denied", "{params}");

            // Approving a dialog from before the level tells the user why it can't be added.
            let request = bridge_request(method.name(), &params);
            let told = refused_by_level(&app, BridgeRegistryKind::User, &request);
            assert!(
                told.is_some_and(|why| why.contains("access level")),
                "{params}"
            );
            let free = app_asking_for(None, &["held.example.com"], &["new.example.com"]);
            let told = refused_by_level(&free, BridgeRegistryKind::User, &request);
            assert_eq!(told, None, "{params}");
        }

        // Asking for what it has still succeeds.
        let held = target("held.example.com");
        let batch = json!({ "capabilities": ["wallet.get_coins"], "networkWhitelist": [&held] });
        let has: [(&dyn BridgeMethod, _); 3] = [
            (
                &AppRequestCapabilityGrant,
                json!({ "capability": "wallet.get_coins" }),
            ),
            (&AppRequestNetworkWhitelistGrant, json!(held)),
            (&AppRequestPermissionGrants, batch),
        ];
        for (method, params) in has {
            assert!(dialog(&app, method, &params).unwrap().is_none(), "{params}");
            let request = bridge_request(method.name(), &params);
            let told = refused_by_level(&app, BridgeRegistryKind::User, &request);
            assert_eq!(told, None, "{params}");
        }
    }
}
