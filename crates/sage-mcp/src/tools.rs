use std::pin::Pin;

use sage_api::{
    CheckAddress, GetCoins, GetCoinsByIds, GetPendingTransactions, GetSpendableCoinCount,
    GetSyncStatus, GetToken, GetTransaction, GetTransactions, GetVersion, GetWallet,
    GetXchUsdPrice,
};
use sage_auth::{Access, Capability, GateError, Session, policy_for};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Agent, schema_of};

type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, ToolError>> + Send>>;

/// A failure reported to the agent as a tool error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl ToolError {
    pub(crate) fn from_gate(tool: &str, error: GateError) -> Self {
        let (code, message) = match error {
            GateError::Refused(refusal) => (refusal.code(), refusal.to_string()),
            GateError::NeedsApproval(_) => (
                "permission_denied",
                "this action needs approval, which isn't supported".to_string(),
            ),
            GateError::Wallet(error) => (
                "internal_error",
                format!("failed to execute {tool}: {error}"),
            ),
        };
        Self { code, message }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentTool {
    /// The operation the tool runs, as the policy table names it.
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) input_schema: fn() -> Value,
    pub(crate) run: fn(Session, Value) -> ToolFuture,
}

impl AgentTool {
    /// What an agent must hold to use the tool, from the policy table.
    pub(crate) fn capability(&self) -> Capability {
        match policy_for(self.name) {
            Some(Access::Grant(policy)) => policy.capability,
            _ => unreachable!("`{}` can't be granted to agents", self.name),
        }
    }
}

fn no_params() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn decode<T: DeserializeOwned>(tool: &str, arguments: Value) -> Result<T, ToolError> {
    serde_json::from_value(arguments).map_err(|err| ToolError {
        code: "invalid_request",
        message: format!("Failed to decode {tool} params: {err}"),
    })
}

fn respond<T: Serialize>(tool: &str, result: Result<T, GateError>) -> Result<Value, ToolError> {
    let response = result.map_err(|err| ToolError::from_gate(tool, err))?;
    serde_json::to_value(response).map_err(|err| ToolError {
        code: "internal_error",
        message: format!("failed to encode {tool} result: {err}"),
    })
}

/// A tool that passes its arguments to the operation of the same name.
macro_rules! tool {
    ($operation:ident($request:ty), $schema:expr, $description:literal) => {
        AgentTool {
            name: stringify!($operation),
            description: $description,
            input_schema: $schema,
            run: |session, arguments| {
                Box::pin(async move {
                    let request: $request = decode(stringify!($operation), arguments)?;
                    respond(stringify!($operation), session.$operation(request).await)
                })
            },
        }
    };
}

static TOOLS: &[AgentTool] = &[
    AgentTool {
        name: "get_wallet",
        description: "Get the currently selected wallet's name and fingerprint.",
        input_schema: no_params,
        // The open wallet, whichever fingerprint the agent asks for.
        run: |session, _| {
            Box::pin(async move {
                let request = GetWallet { fingerprint: None };
                respond("get_wallet", session.get_wallet(request).await)
            })
        },
    },
    tool!(
        get_sync_status(GetSyncStatus),
        no_params,
        "Get the wallet's sync status and balance summary."
    ),
    tool!(get_version(GetVersion), no_params, "Get the Sage version."),
    tool!(
        get_token(GetToken),
        schema_of::<GetToken>,
        "Get an asset's details and confirmed and spendable balance (XCH by default)."
    ),
    tool!(
        get_coins(GetCoins),
        schema_of::<GetCoins>,
        "List wallet coins with filtering, sorting and pagination."
    ),
    tool!(
        get_coins_by_ids(GetCoinsByIds),
        schema_of::<GetCoinsByIds>,
        "Get wallet coins by their coin ids."
    ),
    tool!(
        get_spendable_coin_count(GetSpendableCoinCount),
        schema_of::<GetSpendableCoinCount>,
        "Count spendable coins of an asset (XCH by default)."
    ),
    tool!(
        get_transactions(GetTransactions),
        schema_of::<GetTransactions>,
        "List wallet transactions with pagination."
    ),
    tool!(
        get_transaction(GetTransaction),
        schema_of::<GetTransaction>,
        "Get a transaction by block height."
    ),
    tool!(
        get_pending_transactions(GetPendingTransactions),
        no_params,
        "List transactions that have been submitted but not yet confirmed."
    ),
    tool!(
        get_xch_usd_price(GetXchUsdPrice),
        no_params,
        "Get the current XCH price in USD."
    ),
    tool!(
        check_address(CheckAddress),
        schema_of::<CheckAddress>,
        "Check whether an address belongs to this wallet."
    ),
];

pub(crate) fn find_agent_tool(name: &str) -> Option<&'static AgentTool> {
    TOOLS.iter().find(|tool| tool.name == name)
}

/// The tools whose capability the agent holds.
pub(crate) fn tools_for_agent(agent: &Agent) -> Vec<&'static AgentTool> {
    TOOLS
        .iter()
        .filter(|tool| agent.capabilities.contains(&tool.capability()))
        .collect()
}

/// The capabilities agents can be granted: those with a tool, in catalog order.
pub fn grantable_capabilities() -> Vec<Capability> {
    let mut capabilities = Vec::new();
    for tool in TOOLS {
        let capability = tool.capability();
        if !capabilities.contains(&capability) {
            capabilities.push(capability);
        }
    }
    capabilities
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sage_api::IncreaseDerivationIndex;
    use sage_auth::{
        ApprovalRequest, ApprovalRule, CallerId, Gate, PermissionSet, Refusal, WalletScope,
    };

    use super::*;
    use crate::{agent, login, two_wallets};

    fn tool(name: &str) -> &'static AgentTool {
        find_agent_tool(name).expect("tool exists")
    }

    /// Runs a tool as the owner, since the server tests cover what agents are refused.
    async fn call(gate: &Gate, name: &str, arguments: Value) -> Result<Value, ToolError> {
        (tool(name).run)(gate.owner(), arguments).await
    }

    #[test]
    fn the_catalog_is_the_same_twelve_tools() {
        let names: Vec<_> = TOOLS.iter().map(|tool| tool.name).collect();
        assert_eq!(
            names,
            [
                "get_wallet",
                "get_sync_status",
                "get_version",
                "get_token",
                "get_coins",
                "get_coins_by_ids",
                "get_spendable_coin_count",
                "get_transactions",
                "get_transaction",
                "get_pending_transactions",
                "get_xch_usd_price",
                "check_address",
            ]
        );
    }

    #[test]
    fn every_tool_is_a_read_that_needs_no_approval() {
        let reads = PermissionSet::ReadOnly.capabilities();
        for tool in TOOLS {
            let Some(Access::Grant(policy)) = policy_for(tool.name) else {
                panic!("{} can't be granted", tool.name);
            };
            assert!(
                matches!(policy.approval, ApprovalRule::Never),
                "{}",
                tool.name
            );
            assert!(!policy.signs && !policy.preparable, "{}", tool.name);
            let capability = tool.capability();
            assert!(reads.contains(&capability), "{}", tool.name);
            assert!(!capability.reveals_secrets(), "{}", tool.name);
            assert!(!capability.externally_observable(), "{}", tool.name);
        }
        assert_eq!(grantable_capabilities().len(), TOOLS.len());
    }

    #[test]
    fn get_wallet_takes_no_arguments() {
        let schema = (tool("get_wallet").input_schema)();
        assert_eq!(schema["properties"], json!({}));
        assert_eq!(schema["additionalProperties"], json!(false));
    }

    #[test]
    fn schemas_are_objects() {
        for tool in TOOLS {
            assert_eq!((tool.input_schema)()["type"], "object", "{}", tool.name);
        }
    }

    fn contains_ref(value: &Value) -> bool {
        match value {
            Value::Object(map) => map.contains_key("$ref") || map.values().any(contains_ref),
            Value::Array(items) => items.iter().any(contains_ref),
            _ => false,
        }
    }

    fn property_names(schema: &Value) -> BTreeSet<&str> {
        schema["properties"]
            .as_object()
            .expect("schema has properties")
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn schemas_are_self_contained() {
        for tool in TOOLS {
            assert!(!contains_ref(&(tool.input_schema)()), "{}", tool.name);
        }
    }

    #[test]
    fn rpc_typed_schema_inlines_enums() {
        let schema = (tool("get_coins").input_schema)();

        assert_eq!(
            property_names(&schema),
            BTreeSet::from([
                "asset_id",
                "offset",
                "limit",
                "sort_mode",
                "filter_mode",
                "ascending"
            ])
        );
        assert_eq!(schema["required"], json!(["offset", "limit"]));
        assert_eq!(schema["properties"]["sort_mode"]["type"], "string");
        assert_eq!(schema["properties"]["sort_mode"]["enum"][0], "coin_id");
    }

    #[test]
    fn tools_filtered_by_grants() {
        let agent = agent(
            &[Capability::WalletGetWallet, Capability::WalletGetSyncStatus],
            WalletScope::AllWallets,
        );
        let mut names: Vec<_> = tools_for_agent(&agent).iter().map(|t| t.name).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["get_sync_status", "get_wallet"]);
    }

    /// Calls every tool, so that one wired to another operation returns the wrong shape.
    #[tokio::test]
    async fn each_tool_runs_its_own_operation() {
        let (sage, a, _b, _dir) = two_wallets().await;
        login(&sage, a).await;
        // Derives addresses locally, since there is no peer to sync from.
        sage.write()
            .await
            .increase_derivation_index(IncreaseDerivationIndex {
                index: 1,
                hardened: Some(false),
                unhardened: Some(true),
            })
            .await
            .unwrap();
        let gate = Gate::new(sage);

        let status = call(&gate, "get_sync_status", json!({})).await.unwrap();
        let receive_address = status["receive_address"].as_str().unwrap().to_string();

        let cases = [
            ("get_wallet", json!({}), &["wallet"][..]),
            (
                "get_sync_status",
                json!({}),
                &[
                    "selectable_balance",
                    "unit",
                    "synced_coins",
                    "total_coins",
                    "receive_address",
                    "burn_address",
                    "unhardened_derivation_index",
                    "hardened_derivation_index",
                    "checked_files",
                    "total_files",
                    "database_size",
                ][..],
            ),
            ("get_version", json!({}), &["version"][..]),
            ("get_token", json!({ "asset_id": null }), &["token"][..]),
            (
                "get_coins",
                json!({ "offset": 0, "limit": 10 }),
                &["coins", "total"][..],
            ),
            (
                "get_coins_by_ids",
                json!({ "coin_ids": [] }),
                &["coins"][..],
            ),
            (
                "get_spendable_coin_count",
                json!({ "asset_id": null }),
                &["count"][..],
            ),
            (
                "get_transactions",
                json!({ "offset": 0, "limit": 10, "ascending": false, "find_value": null }),
                &["transactions", "total"][..],
            ),
            (
                "get_transaction",
                json!({ "height": 1 }),
                &["transaction"][..],
            ),
            ("get_pending_transactions", json!({}), &["transactions"][..]),
            (
                "check_address",
                json!({ "address": receive_address }),
                &["valid"][..],
            ),
        ];

        // `get_xch_usd_price` fetches the price over the network, which tests must not use.
        let mut expected_tools: BTreeSet<_> = cases.iter().map(|(name, ..)| *name).collect();
        expected_tools.insert("get_xch_usd_price");
        let catalog: BTreeSet<_> = TOOLS.iter().map(|tool| tool.name).collect();
        assert_eq!(expected_tools, catalog);

        for (name, arguments, keys) in cases {
            let response = call(&gate, name, arguments)
                .await
                .unwrap_or_else(|err| panic!("{name}: {}: {}", err.code, err.message));
            let actual: BTreeSet<_> = response.as_object().unwrap().keys().cloned().collect();
            let expected: BTreeSet<_> = keys.iter().map(ToString::to_string).collect();
            assert_eq!(actual, expected, "{name}");
        }

        let owned = call(
            &gate,
            "check_address",
            json!({ "address": receive_address }),
        )
        .await
        .unwrap();
        assert_eq!(owned["valid"], json!(true));
    }

    #[tokio::test]
    async fn get_wallet_ignores_a_fingerprint() {
        let (sage, a, b, _dir) = two_wallets().await;
        login(&sage, a).await;
        let arguments = json!({ "fingerprint": b });
        let response = call(&Gate::new(sage), "get_wallet", arguments).await;
        assert_eq!(response.unwrap()["wallet"]["fingerprint"], json!(a));
    }

    #[tokio::test]
    async fn malformed_arguments_are_invalid_request() {
        let (sage, a, _b, _dir) = two_wallets().await;
        login(&sage, a).await;
        let arguments = json!({ "height": "not a number" });
        let error = call(&Gate::new(sage), "get_transaction", arguments).await;
        assert_eq!(error.unwrap_err().code, "invalid_request");
    }

    #[test]
    fn gate_errors_have_stable_codes() {
        let refused = ToolError::from_gate("get_coins", Refusal::NoWallet.into());
        assert_eq!(refused.code, "no_wallet");

        let failed = ToolError::from_gate("get_coins", sage::Error::NotLoggedIn.into());
        assert_eq!(failed.code, "internal_error");
        assert!(failed.message.starts_with("failed to execute get_coins: "));

        let request = ApprovalRequest {
            caller: CallerId::Agent("a".to_string()),
            operation: "send_xch",
            request: json!({}),
            fingerprint: Some(1),
            network: "testnet11".to_string(),
        };
        let approval = GateError::NeedsApproval(Box::new(request));
        assert_eq!(
            ToolError::from_gate("send_xch", approval).code,
            "permission_denied"
        );
    }
}
