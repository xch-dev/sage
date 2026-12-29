//! What RPC clients can do follows the access setting.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use sage_api::{
    Amount, GetPendingTransactions, GetSecretKey, GetSyncStatus, GetWallet, Logout, SendXch,
    SetNetwork, SignCoinSpends,
};
use sage_config::RpcAccess;
use serde_json::{Map, Value, json};

use super::TestApp;
use crate::generate_openapi_spec;

/// What both limited settings allow.
const READS: &[&str] = &[
    "check_address",
    "export_contacts",
    "get_all_cats",
    "get_are_coins_spendable",
    "get_cats",
    "get_coins",
    "get_coins_by_ids",
    "get_contact",
    "get_contacts",
    "get_database_stats",
    "get_derivations",
    "get_dids",
    "get_fee_rate",
    "get_handles",
    "get_minter_did_ids",
    "get_network",
    "get_networks",
    "get_nft",
    "get_nft_collection",
    "get_nft_collections",
    "get_nft_data",
    "get_nft_icon",
    "get_nft_thumbnail",
    "get_nfts",
    "get_offer",
    "get_offers",
    "get_offers_for_asset",
    "get_option",
    "get_options",
    "get_peers",
    "get_pending_transactions",
    "get_spendable_coin_count",
    "get_sync_status",
    "get_token",
    "get_transaction",
    "get_transactions",
    "get_user_theme",
    "get_user_themes",
    "get_version",
    "get_wallet",
    "get_wallet_address",
    "get_wallets",
    "is_asset_owned",
    "lookup_address_contacts",
    "lookup_address_handles",
];

/// What Prepare only adds, while `auto_submit` is off.
const PREPARES: &[&str] = &[
    "add_nft_uri",
    "assign_nfts_to_did",
    "auto_combine_cat",
    "auto_combine_xch",
    "bulk_send_cat",
    "bulk_send_xch",
    "cancel_offer",
    "cancel_offers",
    "cancel_options",
    "claim_clawback",
    "combine",
    "exercise_options",
    "finalize_clawback",
    "multi_send",
    "normalize_dids",
    "send_cat",
    "send_xch",
    "split",
    "transfer_dids",
    "transfer_nfts",
    "transfer_options",
];

/// Allowed as a read, but not called because it asks a real price API.
const NOT_CALLED: &str = "get_xch_usd_price";

/// The smallest value that fits a request schema.
fn minimal(schema: &Value, spec: &Value) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        let pointer = reference.trim_start_matches('#');
        let target = spec.pointer(pointer);
        return minimal(target.unwrap_or_else(|| panic!("no {reference}")), spec);
    }
    if let Some(values) = schema["enum"].as_array() {
        return values[0].clone();
    }
    if let Some(options) = schema["oneOf"].as_array().or(schema["anyOf"].as_array()) {
        return minimal(&options[0], spec);
    }
    if let Some(parts) = schema["allOf"].as_array() {
        let mut fields = Map::new();
        for part in parts {
            if let Value::Object(part) = minimal(part, spec) {
                fields.extend(part);
            }
        }
        return Value::Object(fields);
    }
    match schema["type"].as_str() {
        Some("string") => json!(""),
        Some("integer" | "number") => json!(0),
        Some("boolean") => json!(false),
        Some("array") => json!([]),
        Some("object") => {
            let required = schema["required"].as_array().into_iter().flatten();
            let names = required.filter_map(Value::as_str);
            names
                .map(|name| (name.to_string(), minimal(&schema["properties"][name], spec)))
                .collect()
        }
        // Such as `["string", "null"]`.
        _ => Value::Null,
    }
}

async fn set_access(app: &TestApp, access: RpcAccess) -> Result<()> {
    Ok(app.sage.write().await.set_rpc_access(access)?)
}

fn assert_forbidden<T>(result: Result<T>, operation: &str) {
    let error = result.err().expect("it was allowed").to_string();
    assert!(error.contains("403 Forbidden"), "{operation}: {error}");
    assert!(error.contains("RPC access setting"), "{operation}: {error}");
}

fn send(address: &str, auto_submit: bool) -> SendXch {
    SendXch {
        confirmed_handles: Vec::new(),
        address: address.to_string(),
        amount: Amount::u64(400),
        fee: Amount::u64(0),
        memos: vec![],
        clawback: None,
        auto_submit,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    }
}

/// No wallet is open, so allowed calls that need one stop right after the access check.
#[tokio::test]
async fn limited_access_allows_exactly_these_endpoints() -> Result<()> {
    let app = TestApp::new().await?;
    let spec = serde_json::to_value(generate_openapi_spec())?;
    let endpoints: BTreeMap<String, bool> =
        serde_json::from_str(include_str!("../../../sage-api/endpoints.json"))?;

    let reads: BTreeSet<String> = READS.iter().map(ToString::to_string).collect();
    let prepares = PREPARES.iter().map(ToString::to_string);
    let reads_and_prepares: BTreeSet<String> = reads.iter().cloned().chain(prepares).collect();

    for (access, auto_submit, expected) in [
        (RpcAccess::ReadOnly, false, &reads),
        (RpcAccess::ReadOnly, true, &reads),
        (RpcAccess::PrepareOnly, false, &reads_and_prepares),
        (RpcAccess::PrepareOnly, true, &reads),
    ] {
        set_access(&app, access).await?;
        let mut allowed = BTreeSet::new();
        for endpoint in endpoints.keys().filter(|name| *name != NOT_CALLED) {
            let operation = &spec["paths"][format!("/{endpoint}")]["post"];
            let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
            let mut request = minimal(schema, &spec);
            if PREPARES.contains(&endpoint.as_str()) {
                request["auto_submit"] = json!(auto_submit);
            }

            let result = app
                .call_rpc::<_, Value>(&format!("/{endpoint}"), &request)
                .await;
            let error = result.err().map_or_default(|e| e.to_string());
            // The request must reach the access check: a body that doesn't parse is a 422, and a
            // missing route is a 404 that says nothing.
            let reached = !error.contains("status 422") && !error.ends_with("404 Not Found: ");
            assert!(reached, "{endpoint} {request}: {error}");
            if !error.contains("RPC access setting") {
                allowed.insert(endpoint.clone());
            }
        }
        assert_eq!(&allowed, expected, "{access:?}, auto_submit {auto_submit}");
    }

    Ok(())
}

#[tokio::test]
async fn limited_access_cannot_manage_an_open_vault() -> Result<()> {
    let (app, _, _) = super::vault_offers::setup().await?;
    for access in [RpcAccess::ReadOnly, RpcAccess::PrepareOnly] {
        set_access(&app, access).await?;
        app.get_sync_status(GetSyncStatus {}).await?;
        assert_forbidden(app.get_vault(sage_api::GetVault {}).await, "get_vault");
        assert_forbidden(
            app.get_vault_recovery_kit(sage_api::GetVaultRecoveryKit {})
                .await,
            "get_vault_recovery_kit",
        );
        assert_forbidden(
            app.take_back_reserved_coins(sage_api::TakeBackReservedCoins {
                coin_ids: vec![],
                fee: Amount::u64(0),
                fee_per_cost: None,
                auto_submit: false,
            })
            .await,
            "take_back_reserved_coins",
        );
    }
    set_access(&app, RpcAccess::Full).await?;
    app.get_vault(sage_api::GetVault {}).await?;
    Ok(())
}

#[tokio::test]
async fn read_only_can_read_but_not_change_anything() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(1000).await?;
    set_access(&app, RpcAccess::ReadOnly).await?;

    let status = app.get_sync_status(GetSyncStatus {}).await?;
    let address = status.receive_address;
    let wallet = app.get_wallet(GetWallet { fingerprint: None }).await?;
    assert_eq!(wallet.wallet.expect("logged in").fingerprint, fingerprint);

    assert_forbidden(app.send_xch(send(&address, false)).await, "prepare");
    assert_forbidden(app.send_xch(send(&address, true)).await, "send");
    assert_forbidden(
        app.get_secret_key(GetSecretKey { fingerprint }).await,
        "get_secret_key",
    );
    assert_forbidden(app.logout(Logout {}).await, "logout");
    let another = Some(fingerprint.wrapping_add(1));
    let another = GetWallet {
        fingerprint: another,
    };
    assert_forbidden(app.get_wallet(another).await, "another wallet");
    let refresh = json!({ "offset": 0, "limit": 1, "refresh": true });
    assert_forbidden(
        app.call_rpc::<_, Value>("/get_handles", &refresh).await,
        "refresh handles",
    );
    let name = "mainnet".to_string();
    assert_forbidden(app.set_network(SetNetwork { name }).await, "set_network");

    // The change applies to the next request, without restarting the server.
    set_access(&app, RpcAccess::Full).await?;
    app.logout(Logout {}).await?;

    Ok(())
}

#[tokio::test]
async fn prepare_only_builds_what_someone_else_signs() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(1000).await?;
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    set_access(&app, RpcAccess::PrepareOnly).await?;

    let prepared = app.send_xch(send(&address, false)).await?;
    assert!(!prepared.coin_spends.is_empty());
    let pending = app
        .get_pending_transactions(GetPendingTransactions {})
        .await?;
    assert!(pending.transactions.is_empty(), "preparing submitted it");

    let sign = || SignCoinSpends {
        coin_spends: prepared.coin_spends.clone(),
        auto_submit: false,
        partial: false,
        aggregated_signature: None,
    };
    assert_forbidden(app.send_xch(send(&address, true)).await, "send");
    // Resolving a handle can reveal past addresses, so only plain addresses can be prepared.
    for handle in ["@alice", " @alice"] {
        assert_forbidden(app.send_xch(send(handle, false)).await, handle);
    }
    assert_forbidden(app.sign_coin_spends(sign()).await, "sign_coin_spends");

    // With full access, the same transaction can be signed.
    set_access(&app, RpcAccess::Full).await?;
    let signed = app.sign_coin_spends(sign()).await?.spend_bundle;
    assert_eq!(signed.coin_spends.len(), prepared.coin_spends.len());

    Ok(())
}
