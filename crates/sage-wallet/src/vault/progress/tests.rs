use chia_wallet_sdk::chia::puzzle_types::singleton::SingletonArgs;
use sage_database::{VaultCoin, VaultConfig, VaultLayout, VaultOperation, VaultOperationKind};

use crate::{
    VaultReplacement, VaultSpender, VaultStatus, config, key, spend_recovery_side, vault_hashes,
    vault_layout_hashes,
};

use super::*;

const LAUNCHER_ID: Bytes32 = Bytes32::new([1; 32]);
const EXPIRES_AT: u64 = 1000;

fn hash_of(config: &VaultConfig) -> Bytes32 {
    vault_hashes(config)
        .expect("valid config")
        .inner_puzzle_hash
        .into()
}

/// A vault that had each of these configs in turn, 10 blocks apart.
fn history(configs: &[&VaultConfig]) -> VaultHistory {
    let mut coins = vec![VaultCoin {
        coin: Coin::new(Bytes32::default(), Bytes32::default(), 1),
        inner_puzzle_hash: None,
        created_height: Some(1),
        spent_height: Some(1),
        is_melted: false,
        is_settled: false,
        created_timestamp: None,
    }];
    let mut parent_id = LAUNCHER_ID;

    for (index, config) in configs.iter().enumerate() {
        let hash = hash_of(config);
        let puzzle_hash = SingletonArgs::curry_tree_hash(LAUNCHER_ID, hash.into());
        let coin = Coin::new(parent_id, puzzle_hash.into(), 1);
        let height = u32::try_from(index).expect("small") * 10 + 1;
        parent_id = coin.coin_id();
        coins.push(VaultCoin {
            coin,
            inner_puzzle_hash: Some(hash),
            created_height: Some(height),
            spent_height: (index + 1 < configs.len()).then_some(height + 10),
            ..coins[0]
        });
    }

    VaultHistory { coins }
}

fn change(history: &VaultHistory, from: &VaultConfig, to: &VaultConfig) -> VaultOperationRow {
    let mut ctx = SpendContext::new();
    let keys = [key(1).pk, key(3).pk];
    let status = VaultStatus {
        history: history.clone(),
        layout: Some(VaultLayout::Active(from.clone())),
        recovery: None,
        config: Some(from.clone()),
    };

    VaultSpender::for_replacement(LAUNCHER_ID, &status, &keys)
        .and_then(|vault| {
            vault.finish_replacing(
                &mut ctx,
                VaultReplacement {
                    target: to,
                    keys: &keys,
                    markers: &[],
                    expires_at: EXPIRES_AT,
                },
            )
        })
        .expect("a valid change");

    VaultOperationRow {
        id: 1,
        operation: VaultOperation {
            kind: VaultOperationKind::ChangeKeys,
            inner_puzzle_hash: hash_of(to),
            spend_bundle: SpendBundle::new(ctx.take(), Signature::default()),
            payer: None,
            fee: 0,
            expiration_timestamp: Some(EXPIRES_AT),
        },
        last_expiration_timestamp: Some(EXPIRES_AT),
        is_cancelled: false,
        cancel_spend_bundle: None,
        is_payment_held: true,
        confirmed_height: None,
        is_failed: false,
        error: None,
        inserted_timestamp: 0,
    }
}

#[test]
fn test_steps_of_a_change() {
    let [old, new, other] = [config(1, 2), config(3, 2), config(4, 2)];
    let before = history(&[&old, &old]);
    let mut row = change(&before, &old, &new);

    let step = |row: &VaultOperationRow, history: &VaultHistory, peak, now| {
        vault_operation_step(LAUNCHER_ID, row, history, peak, now)
    };

    assert_eq!(step(&row, &before, 20, 999), VaultOperationStep::Submit);
    assert_eq!(step(&row, &before, 20, 1000), VaultOperationStep::Sign);

    // The vault was used for something else, before or instead.
    let moved = history(&[&old, &old, &old]);
    assert_eq!(step(&row, &moved, 30, 0), VaultOperationStep::Sign);

    let after = history(&[&old, &old, &new]);
    let confirmed = VaultOperationStep::Confirmed {
        coin_id: after.coins[3].coin.coin_id(),
        height: 21,
    };
    assert_eq!(step(&row, &after, 21, 0), confirmed);
    assert_eq!(step(&row, &after, 1000, 5000), confirmed);

    // It's still what happened if the vault was changed again since then.
    let later = history(&[&old, &old, &new, &other]);
    assert_eq!(step(&row, &later, 31, 0), confirmed);

    // Something else was done to the vault instead, which a reorg could undo.
    let elsewhere = history(&[&old, &old, &other]);
    assert_eq!(step(&row, &elsewhere, 52, 0), VaultOperationStep::Wait);
    let replaced = |history: &VaultHistory| VaultOperationStep::Replaced {
        coin_id: history.coins[2].coin.coin_id(),
    };
    assert_eq!(step(&row, &elsewhere, 53, 0), replaced(&elsewhere));

    // A reorg took away the coin that it spends, along with what the vault was then.
    let expiring = VaultOperationStep::Expiring {
        coin_id: before.coins[2].coin.coin_id(),
    };
    assert_eq!(step(&row, &history(&[&other]), 100, 0), expiring);

    let mut unknown = before.clone();
    unknown.coins[2].spent_height = Some(21);
    assert_eq!(step(&row, &unknown, 100, 0), VaultOperationStep::Wait);

    let mut melted = unknown.clone();
    melted.coins[2].is_melted = true;
    assert_eq!(step(&row, &melted, 100, 0), replaced(&melted));

    row.is_cancelled = true;
    // This device's clock doesn't decide whether it's over.
    assert_eq!(step(&row, &before, 20, 999), expiring);
    assert_eq!(step(&row, &before, 20, 1000), expiring);
    assert_eq!(step(&row, &moved, 52, 0), expiring);
    assert_eq!(step(&row, &moved, 53, 0), replaced(&moved));
    assert_eq!(step(&row, &after, 21, 0), confirmed);
    assert_eq!(step(&row, &elsewhere, 53, 0), replaced(&elsewhere));
}

/// The queue would start a recovery over and over again if it took one that was stopped for one that
/// hasn't started yet.
#[test]
fn test_stopped_recovery_isnt_started_again() {
    let config = config(1, 2);
    let before = history(&[&config]);
    let coin = before.coins[1].coin;

    let mut ctx = SpendContext::new();
    let status = VaultStatus {
        history: before.clone(),
        layout: Some(VaultLayout::Active(config.clone())),
        recovery: None,
        config: Some(config.clone()),
    };
    let vault = status.vault(LAUNCHER_ID).expect("synced");
    let expiration = Conditions::new().assert_before_seconds_absolute(EXPIRES_AT);
    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        &config,
        VaultConfig::new(key(3).pk, key(2).pk, 60),
        1,
        expiration,
        &[key(2).pk],
    )
    .expect("a valid start");
    vault.spend(&mut ctx, &spend).expect("a valid spend");

    let layout = VaultLayout::Recovering(Box::new(recovery));
    let started_hash: Bytes32 = vault_layout_hashes(&layout)
        .expect("valid layout")
        .inner_puzzle_hash
        .into();
    let mut row = change(&before, &config, &config);
    row.operation.kind = VaultOperationKind::StartRecovery;
    row.operation.inner_puzzle_hash = started_hash;
    row.operation.spend_bundle = SpendBundle::new(ctx.take(), Signature::default());

    let step = |history: &VaultHistory| vault_operation_step(LAUNCHER_ID, &row, history, 40, 0);
    assert_eq!(step(&before), VaultOperationStep::Submit);

    let mut stopped = history(&[&config, &config, &config]);
    stopped.coins[2].inner_puzzle_hash = Some(started_hash);
    assert_eq!(stopped.coins[1].coin, coin);
    assert_eq!(
        step(&stopped),
        VaultOperationStep::Confirmed {
            coin_id: stopped.coins[2].coin.coin_id(),
            height: 11
        }
    );
}
