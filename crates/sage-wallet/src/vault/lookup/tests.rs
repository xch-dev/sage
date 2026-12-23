use std::slice;

use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    prelude::*,
    test::{PeerSimulator, PeerSimulatorConfig, sign_transaction},
};
use test_log::test;

use crate::{
    TestVault, TestWallet, VaultKit, WAIT, build_vault, change, closed_peer, config, create,
    finish, insert_vault_layout, key, melt, push, spend_everyday_side, start, test_databases,
    touch, unresponsive_peer, vault_hashes, write_vault_kit,
};

use super::*;

const TIME_LIMIT: Duration = Duration::from_secs(30);

fn genesis() -> Bytes32 {
    TESTNET11_CONSTANTS.genesis_challenge
}

fn peer(test: &TestWallet) -> WalletPeer {
    WalletPeer::new(test.peer.clone())
}

async fn trace(test: &TestWallet, vault: &TestVault) -> anyhow::Result<VaultTrace> {
    Ok(
        trace_vault(&peer(test), vault.launcher_id(), &[], genesis())
            .await?
            .expect("vault"),
    )
}

/// Puts coins on chain at a recovery key's marker address, each from its own spend.
async fn create_markers(
    sim: &PeerSimulator,
    recovery_key: PublicKey,
    markers: &[Option<VaultMarker>],
) -> anyhow::Result<Vec<Bytes32>> {
    let payer = key(500);
    let mut coin_ids = Vec::new();

    for marker in markers {
        let mut sim = sim.lock().await;
        let coin = sim.new_coin(StandardLayer::new(payer.pk).tree_hash().into(), 1);

        let mut ctx = SpendContext::new();
        let puzzle_hash = vault_marker_puzzle_hash(recovery_key);
        let create_coin = match marker {
            Some(marker) => marker.create_coin(&mut ctx)?,
            None => CreateCoin::new(puzzle_hash, 0, ctx.hint(puzzle_hash)?),
        };
        StandardLayer::new(payer.pk).spend(
            &mut ctx,
            coin,
            Conditions::new().with(create_coin).reserve_fee(1),
        )?;

        let coin_spends = ctx.take();
        let signature = sign_transaction(&coin_spends, slice::from_ref(&payer.sk))?;
        sim.new_transaction(SpendBundle::new(coin_spends, signature))?;
        coin_ids.push(Coin::new(coin.coin_id(), puzzle_hash, 0).coin_id());
    }

    Ok(coin_ids)
}

#[test(tokio::test)]
async fn test_markers_are_found_among_decoys() -> anyhow::Result<()> {
    // The peer sends at most two coins at once.
    let sim = PeerSimulator::with_config(PeerSimulatorConfig {
        puzzle_state_batch_size: 2,
        ..Default::default()
    })
    .await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let recovery = key(2);

    let [first, second] = [Bytes32::new([1; 32]), Bytes32::new([2; 32])];
    let marker = |launcher_id| Some(VaultMarker::sign(&recovery.sk, genesis(), launcher_id));

    // Someone else's signature, another network's marker, and coins that say nothing.
    let forged = VaultMarker {
        recovery_key: recovery.pk,
        ..VaultMarker::sign(&key(3).sk, genesis(), Bytes32::new([3; 32]))
    };
    let other_network =
        VaultMarker::sign(&recovery.sk, Bytes32::new([9; 32]), Bytes32::new([4; 32]));

    let markers = [
        None,
        marker(second),
        Some(forged),
        Some(other_network),
        None,
        marker(first),
        marker(second),
        None,
    ];
    create_markers(&sim, recovery.pk, &markers).await?;

    let found =
        find_vault_markers(slice::from_ref(&peer), recovery.pk, genesis(), TIME_LIMIT).await?;
    assert_eq!(found.launcher_ids(), [second, first]);
    assert!(found.is_complete);

    // Another key has none.
    let found =
        find_vault_markers(slice::from_ref(&peer), key(4).pk, genesis(), TIME_LIMIT).await?;
    assert_eq!(found.launcher_ids(), []);
    assert!(found.is_complete);

    // Running out of time isn't the same as finding nothing.
    let found = find_vault_markers(&[peer], recovery.pk, genesis(), Duration::ZERO).await?;
    assert!(!found.is_complete);

    Ok(())
}

#[test(tokio::test)]
async fn test_markers_are_found_even_if_a_peer_hides_them() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let recovery = key(2);
    let launcher_id = Bytes32::new([1; 32]);
    let marker = VaultMarker::sign(&recovery.sk, genesis(), launcher_id);
    let coin_ids = create_markers(&sim, recovery.pk, &[Some(marker)]).await?;

    let hiding = peer.hiding(coin_ids);
    let closed = closed_peer().await?;

    let found = find_vault_markers(
        &[hiding, closed.clone(), peer],
        recovery.pk,
        genesis(),
        TIME_LIMIT,
    )
    .await?;
    assert_eq!(found.launcher_ids(), [launcher_id]);

    // No answer isn't the same as there being none.
    let result = find_vault_markers(&[closed], recovery.pk, genesis(), TIME_LIMIT).await;
    assert!(result.is_err());

    Ok(())
}

#[test(tokio::test)]
async fn test_trace_reads_the_current_layout() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let changed = change(&test, &created, 1, config(3, 4), true).await?;

    let found = trace(&test, &changed).await?;
    assert_eq!(found.tip().coin, changed.vault.coin);
    assert_eq!(found.layout(), Some(&changed.layout));
    assert_eq!(found.config(), Some(changed.config()));
    assert_eq!(found.recovery(), None);
    assert!(!found.is_melted);

    // Both recovery keys were the vault's, but only one still is.
    assert!(found.has_had_recovery_key(key(2).pk));
    assert!(found.has_had_recovery_key(key(4).pk));
    assert!(!found.has_had_recovery_key(key(1).pk));

    // A memo that was left out doesn't matter once the vault is like it was before.
    let touched = change(&test, &changed, 3, config(3, 4), false).await?;
    let found = trace(&test, &touched).await?;
    assert_eq!(found.layout(), Some(&changed.layout));

    // But it does if the vault has never told how it's set up now.
    let hidden = change(&test, &touched, 3, config(5, 6), false).await?;
    let found = trace(&test, &hidden).await?;
    assert_eq!(found.tip().coin, hidden.vault.coin);
    assert_eq!(found.layout(), None);
    assert_eq!(found.config(), None);

    melt(&test, &hidden, 5).await?;
    assert!(trace(&test, &hidden).await?.is_melted);

    Ok(())
}

#[test(tokio::test)]
async fn test_trace_reads_a_running_recovery() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let started = start(&test, &created, 2, config(3, 2)).await?;

    let found = trace(&test, &started).await?;
    assert_eq!(found.layout(), Some(&started.layout));
    assert!(found.recovery().is_some());

    // What it was before is what stopping it goes back to.
    assert_eq!(found.config(), Some(created.config()));

    test.sim.lock().await.pass_time(WAIT);
    let finished = finish(&test, &started).await?;
    let found = trace(&test, &finished).await?;
    assert_eq!(found.layout(), Some(&finished.layout));
    assert_eq!(found.recovery(), None);

    Ok(())
}

#[test(tokio::test)]
async fn test_kit_fills_in_what_the_chain_leaves_out() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), false).await?;
    let kit = VaultKit::parse(&write_vault_kit(created.launcher_id(), created.config())?)?;
    let configs = kit.hashed_configs();

    assert_eq!(trace(&test, &created).await?.layout(), None);

    let found = trace_vault(&peer(&test), created.launcher_id(), &configs, genesis())
        .await?
        .expect("vault");
    assert_eq!(found.layout(), Some(&created.layout));

    // A kit from before the keys changed says nothing about the vault as it is now.
    let changed = change(&test, &created, 1, config(3, 2), false).await?;
    let found = trace_vault(&peer(&test), created.launcher_id(), &configs, genesis())
        .await?
        .expect("vault");
    assert_eq!(found.tip().coin, changed.vault.coin);
    assert_eq!(found.config(), None);
    assert!(found.has_had_recovery_key(key(2).pk));

    Ok(())
}

#[test(tokio::test)]
async fn test_other_coins_are_not_vaults() -> anyhow::Result<()> {
    let test = TestWallet::new(1).await?;
    let (coin_spends, did) = test.wallet.create_did(0).await?;
    test.transact(coin_spends).await?;

    for launcher_id in [
        did.info.launcher_id,
        did.coin.coin_id(),
        Bytes32::new([7; 32]),
    ] {
        assert!(
            trace_vault(&peer(&test), launcher_id, &[], genesis())
                .await?
                .is_none()
        );
    }

    Ok(())
}

#[test(tokio::test)]
async fn test_trace_fails_if_the_newest_coin_is_hidden() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let touched = touch(&test, &created, 1).await?;

    let hiding = peer(&test).hiding(vec![touched.coin_id()]);
    let result = trace_vault(&hiding, created.launcher_id(), &[], genesis()).await;
    assert!(matches!(result, Err(WalletError::PeerMisbehaved)));

    let result = trace_vault(
        &unresponsive_peer().await?,
        created.launcher_id(),
        &[],
        genesis(),
    )
    .await;
    assert!(result.is_err());

    Ok(())
}

#[test(tokio::test)]
async fn test_saved_trace_matches_what_sync_finds() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let created = create(&test, config(1, 2), true).await?;
    let started = start(&test, &created, 2, config(3, 2)).await?;

    let synced = test.vault(created.launcher_id(), Vec::new()).await?;
    let expected = synced
        .wallet
        .db
        .vault_history(created.launcher_id())
        .await?;

    let (_folder, _pool, db, _shared) = test_databases().await?;
    let mut tx = db.tx().await?;
    trace(&test, &started).await?.insert(&mut tx).await?;
    tx.commit().await?;

    let history = db.vault_history(created.launcher_id()).await?;
    assert_eq!(history.coins.len(), 3);
    assert_eq!(history.current_proof(), expected.current_proof());
    assert!(history.is_complete());
    assert_eq!(
        db.vault_layout(started.inner_puzzle_hash()).await?.as_ref(),
        Some(&started.layout)
    );
    assert_eq!(
        db.vault_recovery(started.inner_puzzle_hash()).await?,
        synced
            .wallet
            .db
            .vault_recovery(started.inner_puzzle_hash())
            .await?
    );

    Ok(())
}

#[test(tokio::test)]
async fn test_address_owner_is_known_once_it_spends() -> anyhow::Result<()> {
    let test = TestWallet::new(0).await?;
    let vault = create(&test, config(1, 2), true).await?;
    let launcher_id = vault.launcher_id();
    let p2_singleton = P2Singleton::new(launcher_id, 7);
    let address: Bytes32 = p2_singleton.tree_hash().into();
    let coin = test.sim.lock().await.new_coin(address, 100);

    assert_eq!(
        find_vault_address_owner(&[peer(&test)], address, genesis()).await?,
        VaultAddressOwner::Unknown
    );
    assert_eq!(
        fetch_vault_balance(&peer(&test), launcher_id, genesis()).await?,
        100
    );

    // The vault spends it, and an ordinary wallet spends something else.
    let mut ctx = SpendContext::new();
    let spend = ctx.delegated_spend(Conditions::new().reserve_fee(100))?;
    let approved: Bytes32 = ctx.tree_hash(spend.puzzle).into();
    let spend = p2_singleton.spend(&mut ctx, vault.inner_puzzle_hash(), 1, spend)?;
    ctx.spend(coin, spend)?;

    let built = build_vault(&mut ctx, vault.config())?;
    let receiver = ctx.alloc(&coin.coin_id())?;
    let conditions = Conditions::new()
        .create_coin(
            built.hashes.inner_puzzle_hash.into(),
            1,
            Memos::Some(built.memos),
        )
        .send_message(0x17, approved.into(), vec![receiver]);
    let delegated = ctx.delegated_spend(conditions)?;
    let spend = spend_everyday_side(&mut ctx, &vault.layout, delegated, &[key(1).pk])?;
    vault.vault.spend(&mut ctx, &spend)?;

    let payer = key(500);
    let p2_puzzle_hash: Bytes32 = StandardLayer::new(payer.pk).tree_hash().into();
    let other = test.sim.lock().await.new_coin(p2_puzzle_hash, 1);
    StandardLayer::new(payer.pk).spend(&mut ctx, other, Conditions::new().reserve_fee(1))?;

    push(&test, ctx.take(), &[key(1).sk, payer.sk]).await?;

    assert_eq!(
        find_vault_address_owner(&[peer(&test)], address, genesis()).await?,
        VaultAddressOwner::Vault {
            launcher_id,
            nonce: 7
        }
    );
    assert_eq!(
        find_vault_address_owner(&[peer(&test)], p2_puzzle_hash, genesis()).await?,
        VaultAddressOwner::NotVault
    );
    assert_eq!(
        fetch_vault_balance(&peer(&test), launcher_id, genesis()).await?,
        0
    );

    // Saving the layout under its own hash is what lets it be found again.
    let (_folder, _pool, db, _shared) = test_databases().await?;
    let mut tx = db.tx().await?;
    assert_eq!(
        insert_vault_layout(&mut tx, &vault.layout, VaultConfigSource::Kit).await?,
        vault_hashes(vault.config())?.inner_puzzle_hash.into()
    );
    tx.commit().await?;

    Ok(())
}

/// Anyone can create coins where markers are, so one that can't be read must not hide the others.
#[test(tokio::test)]
async fn test_unreadable_marker_hides_no_others() -> anyhow::Result<()> {
    let sim = PeerSimulator::new().await?;
    let peer = WalletPeer::new(sim.connect().await?);
    let recovery = key(2);
    let launcher_id = Bytes32::new([1; 32]);
    let marker = VaultMarker::sign(&recovery.sk, genesis(), launcher_id);
    create_markers(&sim, recovery.pk, &[Some(marker)]).await?;

    // The peer doesn't know what created this one.
    sim.lock().await.insert_coin(Coin::new(
        Bytes32::new([8; 32]),
        vault_marker_puzzle_hash(recovery.pk),
        0,
    ));

    let found = find_vault_markers(&[peer], recovery.pk, genesis(), TIME_LIMIT).await?;
    assert_eq!(found.launcher_ids(), [launcher_id]);
    assert!(!found.is_complete);
    Ok(())
}
