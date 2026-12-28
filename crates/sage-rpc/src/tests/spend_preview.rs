use chia_wallet_sdk::driver::ClawbackV2;
use sage::WalletEffect;
use sage_api::TransferDids;

use super::{
    recipients::{address, funded_app, puzzle_hash, send},
    *,
};

async fn effect(app: &TestApp, coin_spends: Vec<CoinSpendJson>) -> Result<WalletEffect> {
    let request = ViewCoinSpends { coin_spends };
    let preview = app.sage.read().await.preview_coin_spends(request).await?;
    Ok(preview.effect)
}

/// Amounts by asset ID, with none for XCH.
fn amounts(amounts: &[(sage_api::Asset, u128)]) -> Vec<(Option<&str>, u128)> {
    amounts
        .iter()
        .map(|(asset, amount)| (asset.asset_id.as_deref(), *amount))
        .collect()
}

async fn own_puzzle_hash(app: &TestApp) -> Result<Bytes32> {
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    Ok(Address::decode(&address)?.puzzle_hash)
}

#[tokio::test]
async fn test_preview_counts_what_a_payment_sends() -> Result<()> {
    let app = funded_app().await?;
    let payment = SendXch {
        amount: Amount::u64(400),
        fee: Amount::u64(50),
        ..send(&address(7), vec![], false)
    };
    let mut coin_spends = app.send_xch(payment).await?.coin_spends;

    let result = effect(&app, coin_spends.clone()).await?;
    assert_eq!(amounts(&result.sending), [(None, 450)]);
    assert!(result.receiving.is_empty());
    assert_eq!(result.kept.len(), 1);
    assert!(!result.has_other_coins);

    // Someone else's coin that pays the wallet as much doesn't hide it.
    let own = own_puzzle_hash(&app).await?;
    let payment = Conditions::new().create_coin(own, 450, Memos::None);
    coin_spends.push(quoted_spend(450, payment)?);

    let result = effect(&app, coin_spends).await?;
    assert_eq!(amounts(&result.sending), [(None, 450)]);
    assert_eq!(amounts(&result.receiving), [(None, 450)]);
    assert!(result.has_other_coins);
    Ok(())
}

#[tokio::test]
async fn test_preview_counts_a_clawback_someone_else_can_take_as_sent() -> Result<()> {
    let app = funded_app().await?;
    let own = own_puzzle_hash(&app).await?;

    for (sender, sent) in [(puzzle_hash(7), vec![(None, 400)]), (own, vec![])] {
        let clawback = ClawbackV2::new(sender, own, 1000, 400, false);
        let coin_spends = {
            let wallet = app.sage.read().await.wallet()?;
            let mut ctx = SpendContext::new();
            let memo = [ctx.alloc(&own)?, ctx.alloc(&clawback.memo())?];
            let memos = ctx.memos(&memo)?;
            let clawback = clawback.tree_hash().into();
            let actions = [Action::send(Id::Xch, clawback, 400, memos)];
            wallet.spend(&mut ctx, vec![], &actions).await?;
            ctx.take()
        };
        let coin_spends = serde_json::from_value(serde_json::to_value(&coin_spends)?)?;

        let result = effect(&app, coin_spends).await?;
        assert_eq!(amounts(&result.sending), sent);
        // The change is always the wallet's.
        assert_eq!(result.kept.len(), if sent.is_empty() { 2 } else { 1 });
    }
    Ok(())
}

#[tokio::test]
async fn test_preview_counts_a_did_only_when_it_leaves() -> Result<()> {
    let mut app = funded_app().await?;
    app.create_did(CreateDid {
        name: "Alice".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let did = app.get_dids(GetDids {}).await?.dids.remove(0).launcher_id;
    let own = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    for (address, sent) in [(address(7), 1), (own, 0)] {
        let transfer = TransferDids {
            did_ids: vec![did.clone()],
            address,
            fee: Amount::u64(0),
            fee_per_cost: None,
            clawback: None,
            auto_submit: false,
            confirmed_handles: vec![],
        };
        let coin_spends = app.transfer_dids(transfer).await?.coin_spends;

        let result = effect(&app, coin_spends).await?;
        assert_eq!(result.sending.len(), sent);
        for (asset, amount) in &result.sending {
            assert!(matches!(asset.kind, sage_api::AssetKind::Did));
            assert_eq!(*amount, 1);
        }
        assert!(result.receiving.is_empty());
        assert!(!result.has_other_coins);
    }
    Ok(())
}
