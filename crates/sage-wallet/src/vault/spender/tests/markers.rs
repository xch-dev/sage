//! Recovery keys get their markers from whatever the vault does next.

use chia_wallet_sdk::prelude::*;
use indexmap::indexmap;
use test_log::test;

use crate::{
    Expected, Offered, PendingVaultSpend, Requested, TestWallet, expires_in, keep_marker, key,
    open_vault, record, run_conditions, sign_for_vault, transact_for_vault,
    vault_marker_puzzle_hash, wait_for_marker, wait_for_sync,
};

/// The coins that create a marker of recovery key 2.
fn marker_parents(coin_spends: &[CoinSpend]) -> anyhow::Result<Vec<Bytes32>> {
    let puzzle_hash = vault_marker_puzzle_hash(key(2).pk);
    let mut parents = Vec::new();

    for spend in coin_spends {
        for condition in run_conditions(&spend.puzzle_reveal, &spend.solution)? {
            if let Condition::CreateCoin(output) = condition
                && output.puzzle_hash == puzzle_hash
            {
                assert_eq!(output.amount, 0);
                parents.push(spend.coin.coin_id());
            }
        }
    }

    Ok(parents)
}

#[test(tokio::test)]
async fn test_marker_from_a_payment() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let launcher_id = vault.launcher_id();
    keep_marker(&wallet, launcher_id).await?;

    let send = async |wallet: &TestWallet| {
        wallet
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 100)], 10, Vec::new(), None)
            .await
    };

    // A coin leaves it, so the vault's own spend can still move to a newer vault coin.
    let coin_spends = send(&wallet).await?;
    let parents = marker_parents(&coin_spends)?;
    assert_eq!(parents.len(), 1);
    assert!(!parents.contains(&vault.coin_id()));
    assert!(
        PendingVaultSpend::find(launcher_id, &coin_spends).is_some_and(|spend| spend.is_movable)
    );
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    wait_for_marker(&wallet).await?;

    // One is enough.
    assert!(marker_parents(&send(&wallet).await?)?.is_empty());
    Ok(())
}

#[test(tokio::test)]
async fn test_marker_without_xch() -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let (vault, mut wallet) = open_vault(&alice, &[1000]).await?;
    let launcher_id = vault.launcher_id();
    let (coin_spends, asset_id) = wallet.wallet.issue_cat(1000, 0, None).await?;
    transact_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    wait_for_sync(&mut wallet).await?;
    keep_marker(&wallet, launcher_id).await?;

    // An offer may be taken long after its vault coin is gone, or never.
    let offer = wallet
        .wallet
        .make_offer(
            Offered {
                cats: indexmap! { asset_id => 100 },
                ..Default::default()
            },
            Requested {
                xch: 100,
                ..Default::default()
            },
            Some(expires_in(600)),
        )
        .await?;
    assert!(marker_parents(&offer.coin_spends)?.is_empty());

    // A token would wrap the marker's puzzle hash, so the vault coin itself has to leave it.
    let coin_spends = wallet
        .wallet
        .send_cat(
            asset_id,
            vec![(alice.puzzle_hash, 100)],
            0,
            true,
            Vec::new(),
            None,
        )
        .await?;
    let pending = PendingVaultSpend::find(launcher_id, &coin_spends).expect("a vault spend");
    assert_eq!(marker_parents(&coin_spends)?, [pending.coin.coin_id()]);
    assert!(!pending.is_movable);

    let bundle = sign_for_vault(&wallet, coin_spends, &[key(1).sk]).await?;
    record(&alice, launcher_id, "marker", &bundle, Expected::Accept).await?;
    wallet.push_bundle(bundle).await?;
    wait_for_sync(&mut wallet).await?;
    wait_for_marker(&wallet).await?;
    Ok(())
}
