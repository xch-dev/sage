//! What RPC clients can do follows the access setting.

use anyhow::Result;
use sage_api::{
    Amount, GetSecretKey, GetSyncStatus, GetWallet, Logout, SendXch, SetNetwork, SignCoinSpends,
};
use sage_config::RpcAccess;

use super::TestApp;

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

    let sign = || SignCoinSpends {
        coin_spends: prepared.coin_spends.clone(),
        auto_submit: false,
        partial: false,
        aggregated_signature: None,
    };
    assert_forbidden(app.send_xch(send(&address, true)).await, "send");
    assert_forbidden(app.sign_coin_spends(sign()).await, "sign_coin_spends");

    // With full access, the same transaction can be signed.
    set_access(&app, RpcAccess::Full).await?;
    let signed = app.sign_coin_spends(sign()).await?.spend_bundle;
    assert_eq!(signed.coin_spends.len(), prepared.coin_spends.len());

    Ok(())
}
