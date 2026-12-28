use chia_wallet_sdk::{
    chia::puzzle_types::LineageProof,
    driver::{Cat, CatInfo, CatSpend},
};

use super::{recipients::funded_app, *};

/// A spend of a made-up token with this asset ID.
fn cat_spend(asset_id: Bytes32) -> Result<Vec<CoinSpendJson>> {
    let mut ctx = SpendContext::new();
    let conditions = Conditions::new().create_coin(Bytes32::new([7; 32]), 1000, Memos::None);
    let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let info = CatInfo::new(asset_id, None, ctx.tree_hash(puzzle).into());
    let proof = LineageProof {
        parent_parent_coin_info: Bytes32::new([2; 32]),
        parent_inner_puzzle_hash: info.p2_puzzle_hash,
        parent_amount: 1000,
    };
    let puzzle_hash = info.puzzle_hash().into();
    let parent = Coin::new(proof.parent_parent_coin_info, puzzle_hash, 1000);
    let coin = Coin::new(parent.coin_id(), puzzle_hash, 1000);
    let cat = Cat::new(coin, Some(proof), info);
    Cat::spend_all(
        &mut ctx,
        &[CatSpend::new(cat, Spend::new(puzzle, NodePtr::NIL))],
    )?;
    Ok(serde_json::from_value(serde_json::to_value(ctx.take())?)?)
}

#[tokio::test]
async fn test_view_coin_spends_never_shows_a_token_as_another_asset() -> Result<()> {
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

    // XCH is saved under the zero hash.
    for asset_id in [Bytes32::default(), Address::decode(&did)?.puzzle_hash] {
        let coin_spends = cat_spend(asset_id)?;
        let response = app.view_coin_spends(ViewCoinSpends { coin_spends }).await?;
        assert_eq!(response.summary.inputs.len(), 1);
        assert_eq!(response.summary.inputs[0].outputs.len(), 1);
        assert!(response.summary.inputs[0].asset.is_none());
    }
    Ok(())
}
