use chia_wallet_sdk::{
    chia::puzzle_types::LineageProof,
    driver::{Cat, CatInfo, CatSpend},
};

use sage_api::TransferDids;

use super::{
    recipients::{address, funded_app},
    *,
};

/// A spend of a made-up token with this asset ID.
fn cat_spend(asset_id: Bytes32) -> Result<Vec<CoinSpendJson>> {
    cat_spend_with_revocation(asset_id, None)
}

fn cat_spend_with_revocation(
    asset_id: Bytes32,
    hidden_puzzle_hash: Option<Bytes32>,
) -> Result<Vec<CoinSpendJson>> {
    let mut ctx = SpendContext::new();
    let conditions = Conditions::new().create_coin(Bytes32::new([7; 32]), 1000, Memos::None);
    let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let info = CatInfo::new(asset_id, hidden_puzzle_hash, ctx.tree_hash(puzzle).into());
    let proof = LineageProof {
        parent_parent_coin_info: Bytes32::new([2; 32]),
        parent_inner_puzzle_hash: info.inner_puzzle_hash().into(),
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
    let did_hash = Address::decode(&did)?.puzzle_hash;

    // XCH is saved under the zero hash.
    let coin_spends = cat_spend(Bytes32::default())?;
    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends,
            for_signing: false,
        })
        .await?;
    let input = &summary.summary.inputs[0];
    assert!(input.asset.is_none());
    assert_eq!(input.outputs.len(), 1);

    // A token that names a DID stays a token, without the DID's name.
    let coin_spends = cat_spend(did_hash)?;
    let mut summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends,
            for_signing: false,
        })
        .await?;
    let asset = summary.summary.inputs.remove(0).asset.expect("no asset");
    assert!(matches!(asset.kind, sage_api::AssetKind::Token));
    assert_eq!(asset.asset_id, Some(hex::encode(did_hash)));
    assert_eq!(asset.name, None);

    // The DID itself keeps its name.
    let transfer = TransferDids {
        did_ids: vec![did.clone()],
        address: address(7),
        fee: Amount::u64(0),
        fee_per_cost: None,
        clawback: None,
        auto_submit: false,
        confirmed_handles: vec![],
    };
    let inputs = app.transfer_dids(transfer).await?.summary.inputs;
    let mut assets = inputs.into_iter().filter_map(|input| input.asset);
    assert!(assets.any(
        |asset| asset.asset_id.as_ref() == Some(&did) && asset.name.as_deref() == Some("Alice")
    ));
    Ok(())
}

#[tokio::test]
async fn test_view_coin_spends_uses_the_tokens_own_revocation_address() -> Result<()> {
    let app = funded_app().await?;
    let wallet = app.sage.read().await.wallet()?;
    let token_id = Bytes32::new([5; 32]);
    for (hash, kind) in [
        (Bytes32::new([4; 32]), AssetKind::Nft),
        (token_id, AssetKind::Token),
    ] {
        wallet
            .db
            .insert_asset(Asset {
                hash,
                name: Some("Saved".to_string()),
                ticker: None,
                precision: 3,
                icon_url: None,
                description: None,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash: (kind == AssetKind::Token).then_some(Bytes32::new([6; 32])),
                kind,
            })
            .await?;

        let coin_spends = cat_spend_with_revocation(hash, Some(Bytes32::new([8; 32])))?;
        let preview = app
            .view_coin_spends(ViewCoinSpends {
                coin_spends,
                for_signing: false,
            })
            .await?;
        let asset = preview.summary.inputs[0].asset.as_ref().expect("no asset");
        assert_eq!(asset.kind, sage_api::AssetKind::Token);
        assert_eq!(asset.asset_id, Some(hex::encode(hash)));
        assert_eq!(
            asset.name.as_deref(),
            (kind == AssetKind::Token).then_some("Saved")
        );
        assert_eq!(asset.revocation_address, Some(address(8)));
    }

    // A plain coin of the saved token has no revoker.
    let coin_spends = cat_spend(token_id)?;
    let preview = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends,
            for_signing: false,
        })
        .await?;
    let asset = preview.summary.inputs[0].asset.as_ref().expect("no asset");
    assert_eq!(asset.name.as_deref(), Some("Saved"));
    assert_eq!(asset.revocation_address, None);
    Ok(())
}
