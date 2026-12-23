mod queue;

use std::future::ready;

use chia_wallet_sdk::{prelude::*, test::sign_transaction};
use sage_database::{VaultConfig, VaultHistory, VaultMember, VaultSigners};
use test_log::test;

use crate::{
    Expected, PendingVaultAction, PendingVaultSpend, TestWallet, VAULT_FINAL_BLOCKS, VaultStatus,
    config, create, fund, is_final_after, is_same_vault_transaction, key, record, sign_for_vault,
    touch, wait_for_vault,
};

fn status(history: &VaultHistory) -> VaultStatus {
    VaultStatus {
        history: history.clone(),
        ..VaultStatus::missing()
    }
}

/// A send by a vault with everyday key 1, and whether it can move.
async fn send(config: VaultConfig, is_movable: bool) -> anyhow::Result<()> {
    let alice = TestWallet::new(0).await?;
    let vault = create(&alice, config, true).await?;
    let launcher_id = vault.launcher_id();
    let mut wallet = alice.vault(launcher_id, vec![key(1).pk]).await?;
    wait_for_vault(&mut wallet, &vault).await?;
    fund(&mut wallet, &[1000]).await?;

    let coin_spends = wallet
        .wallet
        .send_xch(vec![(alice.puzzle_hash, 1000)], 0, Vec::new(), None)
        .await?;
    let bundle = sign_for_vault(&wallet, coin_spends.clone(), &[key(1).sk]).await?;

    let pending = PendingVaultSpend::find(launcher_id, &coin_spends).expect("a vault spend");
    assert_eq!(pending.is_movable, is_movable);
    assert!(PendingVaultSpend::find(Bytes32::default(), &coin_spends).is_none());
    assert!(PendingVaultSpend::find(launcher_id, &coin_spends[..1]).is_none());

    let db = &wallet.wallet.db;
    let history = db.vault_history(launcher_id).await?;
    assert_eq!(
        pending.action(&status(&history), coin_spends.clone(), 0)?,
        PendingVaultAction::Submit(coin_spends.clone())
    );

    let moved = touch(&alice, &vault, 1).await?;
    wait_for_vault(&mut wallet, &moved).await?;
    let history = wallet.wallet.db.vault_history(launcher_id).await?;
    let spent_height = history.coins[1].spent_height.expect("spent");

    if !is_movable {
        record(&alice, launcher_id, "moved", &bundle, Expected::Reject).await?;

        // It's over, but only once a reorg can't bring the vault coin back.
        let too_early = spent_height + VAULT_FINAL_BLOCKS - 1;
        assert_eq!(
            pending.action(&status(&history), coin_spends.clone(), too_early)?,
            PendingVaultAction::Wait
        );
        assert_eq!(
            pending.action(&status(&history), coin_spends, too_early + 1)?,
            PendingVaultAction::Failed {
                coin_id: pending.coin.coin_id()
            }
        );
        return Ok(());
    }

    let PendingVaultAction::Submit(moved_spends) =
        pending.action(&status(&history), coin_spends.clone(), u32::MAX)?
    else {
        panic!("the spend should be moved");
    };
    assert_ne!(moved_spends, coin_spends);
    assert!(is_same_vault_transaction(
        launcher_id,
        &coin_spends,
        &moved_spends
    ));

    // The signature is still good, without having signed anything again.
    assert_eq!(
        sign_transaction(&moved_spends, &[key(1).sk])?,
        bundle.aggregated_signature
    );
    // Nodes can't move a vault's first spend by themselves, but Sage can.
    record(&alice, launcher_id, "first", &bundle, Expected::Reject).await?;
    let bundle = SpendBundle::new(moved_spends, bundle.aggregated_signature);
    record(&alice, launcher_id, "moved", &bundle, Expected::Accept).await?;
    alice.sim.lock().await.new_transaction(bundle)?;

    Ok(())
}

#[test(tokio::test)]
async fn test_puzzle_signed_send_moves() -> anyhow::Result<()> {
    send(config(1, 2), true).await
}

#[test(tokio::test)]
async fn test_coin_signed_send_ends_with_its_coin() -> anyhow::Result<()> {
    let config = VaultConfig {
        everyday: VaultSigners::single(VaultMember::recovery(key(1).pk)),
        ..config(1, 2)
    };
    send(config, false).await
}

#[test(tokio::test)]
async fn test_expiration_is_final_once_a_deep_block_is_later() -> anyhow::Result<()> {
    // Blocks are ten seconds apart, and only every third one has a timestamp.
    let block_timestamp =
        async |height: u32| Ok(height.is_multiple_of(3).then(|| u64::from(height) * 10));

    // The newest block that's final with a timestamp is 99.
    for (timestamp, is_final) in [(980, true), (990, true), (991, false)] {
        assert_eq!(
            is_final_after(block_timestamp, 100 + VAULT_FINAL_BLOCKS, timestamp).await?,
            is_final
        );
    }

    // It can't be told from a block that could still be replaced, or without any timestamps.
    assert!(!is_final_after(block_timestamp, VAULT_FINAL_BLOCKS - 1, 0).await?);
    assert!(!is_final_after(|_| ready(Ok(None)), 1000, 0).await?);

    Ok(())
}
