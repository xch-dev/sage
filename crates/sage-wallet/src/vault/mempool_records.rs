//! Records what the vault tests sign, so that `scripts/check_vault_mempool.py` can submit it to
//! chia-blockchain's own mempool. The simulator that the tests run on doesn't move vault spends to
//! newer coins, and it isn't what nodes run.
//!
//! Nothing is recorded unless `SAGE_VAULT_RECORDS` is set to a folder.

use std::{cell::RefCell, collections::BTreeSet, env, fmt::Write, fs, path::PathBuf, thread};

use chia_wallet_sdk::{
    chia::traits::Streamable, prelude::*, puzzles::SINGLETON_LAUNCHER_HASH, test::Simulator,
};

use crate::TestWallet;

/// What a node should do with a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expected {
    Accept,
    Reject,
}

thread_local! {
    /// What this test has signed so far. Each test runs on its own thread.
    static SIGNED: RefCell<Vec<(Bytes32, SpendBundle)>> = const { RefCell::new(Vec::new()) };
    static COUNT: RefCell<u32> = const { RefCell::new(0) };
}

/// Records a transaction along with the coins that it could spend at the moment.
pub async fn record(
    test: &TestWallet,
    launcher_id: Bytes32,
    name: &str,
    spend_bundle: &SpendBundle,
    expected: Expected,
) -> anyhow::Result<()> {
    let Some(folder) = env::var_os("SAGE_VAULT_RECORDS").map(PathBuf::from) else {
        return Ok(());
    };

    let sim = test.sim.lock().await;
    let mut lines = format!("time {}\n", sim.next_timestamp());

    for coin_id in relevant_coin_ids(&sim, launcher_id, spend_bundle) {
        let Some(state) = sim.coin_state(coin_id) else {
            continue;
        };

        writeln!(
            lines,
            "coin {} {} {} {} {}",
            state.coin.parent_coin_info,
            state.coin.puzzle_hash,
            state.coin.amount,
            state.created_height.unwrap_or(0),
            state
                .spent_height
                .map_or("-".to_string(), |height| height.to_string()),
        )?;
    }

    drop(sim);

    let expected = match expected {
        Expected::Accept => "accept",
        Expected::Reject => "reject",
    };
    writeln!(
        lines,
        "push {expected} {}",
        hex::encode(spend_bundle.to_bytes()?)
    )?;

    let count = COUNT.with_borrow_mut(|count| {
        *count += 1;
        *count
    });
    let current = thread::current();
    let test_name = current.name().unwrap_or("test").replace("::", ".");

    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join(format!("{test_name}.{count:02}.{name}.txt")),
        lines,
    )?;

    Ok(())
}

/// Records something that the wallet signed and is about to submit.
pub async fn record_signed(
    test: &TestWallet,
    launcher_id: Bytes32,
    spend_bundle: &SpendBundle,
) -> anyhow::Result<()> {
    SIGNED.with_borrow_mut(|signed| signed.push((launcher_id, spend_bundle.clone())));
    record(test, launcher_id, "signed", spend_bundle, Expected::Accept).await
}

/// Records everything that the test has submitted once more, after it was confirmed. None of it can
/// be used a second time.
pub async fn record_reuse(test: &TestWallet) -> anyhow::Result<()> {
    for (launcher_id, spend_bundle) in SIGNED.take() {
        record(test, launcher_id, "reused", &spend_bundle, Expected::Reject).await?;
    }
    Ok(())
}

/// The coins that the transaction spends, and every coin of the vault, which is what nodes look at
/// when they move a spend to a newer one.
fn relevant_coin_ids(
    sim: &Simulator,
    launcher_id: Bytes32,
    spend_bundle: &SpendBundle,
) -> BTreeSet<Bytes32> {
    let mut coin_ids: BTreeSet<Bytes32> = spend_bundle
        .coin_spends
        .iter()
        .map(|spend| spend.coin.coin_id())
        .collect();
    let mut current = Some(launcher_id);

    while let Some(coin_id) = current {
        coin_ids.insert(coin_id);
        current = sim
            .children(coin_id)
            .into_iter()
            .find(|child| {
                child.coin.amount % 2 == 1
                    && child.coin.puzzle_hash != SINGLETON_LAUNCHER_HASH.into()
            })
            .map(|child| child.coin.coin_id());
    }

    coin_ids
}
