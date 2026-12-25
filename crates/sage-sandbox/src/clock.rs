//! The time on the simulated chain, and `POST /time` to skip ahead, so that waiting for something
//! such as the recovery of a vault doesn't take hours.
//!
//! The chain starts a few days behind the computer's clock, and skipping ahead catches up with it.
//! If it were ahead instead, Sage's transactions would already be expired when they're made.
//!
//! The simulator can't tell peers when a block was made, so its times are written to the wallets'
//! databases directly.

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    response::{IntoResponse, Response},
};
use chia_wallet_sdk::{
    prelude::*,
    test::{PeerSimulator, Simulator},
};
use sage_api::SyncEvent as ApiEvent;
use serde::{Deserialize, Serialize};
use tokio::{sync::Mutex, time::interval};
use tracing::warn;

use crate::{BridgeError, SandboxWallet, bad_request};

const UPDATE_INTERVAL: Duration = Duration::from_secs(1);

/// How far the chain is behind at first, which is all that can be skipped.
const START_BEHIND: u64 = 3 * 24 * 60 * 60;
const MAX_BLOCKS: u32 = 100;

#[derive(Debug, Clone)]
pub struct Clock(Arc<ClockInner>);

#[derive(Debug)]
struct ClockInner {
    sim: Arc<PeerSimulator>,
    wallets: Vec<SandboxWallet>,
    state: Mutex<ClockState>,
}

#[derive(Debug)]
struct ClockState {
    /// How far the chain is behind the computer's clock, in seconds.
    behind: u64,
    /// When each block was made, by its height.
    timestamps: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassTime {
    /// How many seconds to skip.
    #[serde(default)]
    seconds: u64,
    /// How many blocks to make afterwards.
    #[serde(default = "one")]
    blocks: u32,
}

fn one() -> u32 {
    1
}

/// The time of the newest block, as a unix timestamp, and how many blocks there are.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ChainTime {
    pub timestamp: u64,
    pub height: u32,
}

impl Clock {
    /// Starts the clock, which carries on for as long as the runtime does.
    pub async fn start(sim: Arc<PeerSimulator>, wallets: Vec<SandboxWallet>) -> Result<Self> {
        let clock = Self(Arc::new(ClockInner {
            sim,
            wallets,
            state: Mutex::new(ClockState {
                behind: START_BEHIND,
                timestamps: Vec::new(),
            }),
        }));
        clock.pass(0, 0).await?;

        let ticking = clock.clone();
        tokio::spawn(async move {
            let mut interval = interval(UPDATE_INTERVAL);
            loop {
                interval.tick().await;
                if let Err(error) = ticking.pass(0, 0).await {
                    warn!("Failed to update the time: {error:#}");
                }
            }
        });

        Ok(clock)
    }

    /// Skips `seconds`, makes `blocks`, and tells the wallets when each new block was made.
    async fn pass(&self, seconds: u64, blocks: u32) -> Result<ChainTime> {
        let mut state = self.0.state.lock().await;

        let (height, header_hash, hashes) = {
            let mut sim = self.0.sim.lock().await;
            state.record_blocks(&sim);

            // Making many blocks at once can move the simulator's time ahead too.
            let now = now()?;
            let time = (now - state.behind).max(sim.next_timestamp()) + seconds;
            state.behind = now.saturating_sub(time);
            sim.set_next_timestamp(time)?;
            for _ in 0..blocks {
                sim.create_block();
            }
            state.record_blocks(&sim);

            let hashes: Vec<Bytes32> = (0..sim.height())
                .filter_map(|height| sim.header_hash_of(height))
                .collect();
            (sim.height(), sim.header_hash(), hashes)
        };

        for wallet in &self.0.wallets {
            let sage = wallet.sage.read().await;

            // The simulator only announces blocks that have a transaction. An announcement could
            // also arrive after more blocks were made, which is why this is always repeated.
            sage.peer_state.lock().await.update_peak(
                self.0.sim.socket_addr().ip(),
                height,
                header_hash,
            );

            let Ok(open) = sage.wallet() else { continue };
            drop(sage);

            // It could be another wallet than before, which doesn't know about any of them.
            let known = open.db.chain_timestamp().await?;
            if known != state.timestamps.last().copied() {
                for ((height, hash), timestamp) in (0..).zip(&hashes).zip(&state.timestamps) {
                    let timestamp = i64::try_from(*timestamp)?;
                    open.db
                        .insert_block(height, *hash, Some(timestamp), false)
                        .await?;
                }
            }

            if blocks > 0 {
                let _ = wallet.events.send(ApiEvent::CoinState);
            }
        }

        Ok(ChainTime {
            timestamp: state.timestamps.last().copied().unwrap_or_default(),
            height,
        })
    }
}

impl ClockState {
    /// Notes when the blocks since last time were made. Each one moves the simulator's time ahead
    /// by a second, so counting back from the next one's gives theirs.
    fn record_blocks(&mut self, sim: &Simulator) {
        let new = (u64::from(sim.height())).saturating_sub(self.timestamps.len() as u64);
        let next = sim.next_timestamp();
        self.timestamps
            .extend((1..=new).rev().map(|ago| next.saturating_sub(ago)));
    }
}

/// Sets the time of the first block, since the simulator starts counting from zero.
pub async fn set_start_time(sim: &PeerSimulator) -> Result<()> {
    sim.lock().await.set_next_timestamp(now()? - START_BEHIND)?;
    Ok(())
}

fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("the computer's clock is set to before 1970")?
        .as_secs())
}

/// Skips ahead, and gives the time of the newest block.
pub async fn pass_time(
    State(clock): State<Clock>,
    body: Result<Json<PassTime>, JsonRejection>,
) -> Response {
    let PassTime { seconds, blocks } = match body {
        Ok(Json(request)) => request,
        Err(rejection) => return bad_request(BridgeError::api(rejection.body_text())),
    };

    let behind = clock.0.state.lock().await.behind;

    if seconds > behind || blocks > MAX_BLOCKS {
        return bad_request(BridgeError::api(format!(
            "Only {behind} seconds are left to skip, and {MAX_BLOCKS} blocks can be made at once"
        )));
    }

    match clock.pass(seconds, blocks).await {
        Ok(time) => Json(time).into_response(),
        Err(error) => bad_request(BridgeError::internal(format!("{error:#}"))),
    }
}
