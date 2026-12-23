//! Finding a vault on chain before it's a wallet, to import it.

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use chia_wallet_sdk::{
    chia::protocol::CoinStateFilters,
    clvm_traits::FromClvm,
    driver::P2Singleton,
    prelude::*,
    types::puzzles::{
        DelegatedPuzzleFeederArgs, INDEX_WRAPPER_HASH, IndexWrapperArgs, SingletonMember,
    },
};
use futures_util::{StreamExt, future::join_all, join, stream};
use sage_database::{
    DatabaseTx, VaultConfig, VaultConfigSource, VaultLayout, VaultRecoveryRow, VaultSigners,
};
use tokio::time::timeout;
use tracing::{debug, warn};

use crate::{
    VaultMarker, WalletError, WalletPeer, insert_vault_layout, is_vault_puzzle_hash,
    parse_vault_coin_spend, vault_marker_puzzle_hash, vault_p2_puzzle_hash,
};

use super::status::{hash_before_current, vault_config};

/// How many markers are read at once.
const MARKER_BATCH_SIZE: usize = 20;

/// How long a peer has to say when a block was made.
const TIMESTAMP_TIMEOUT: Duration = Duration::from_secs(2);

/// The addresses whose balance is counted before a vault is imported.
const BALANCE_ADDRESSES: u32 = 101;

/// A marker on chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundVaultMarker {
    pub height: u32,
    pub coin_id: Bytes32,
    pub launcher_id: Bytes32,
}

/// The markers of a recovery key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultMarkers {
    /// The oldest valid marker for each vault that the key has one for, oldest first.
    pub markers: Vec<FoundVaultMarker>,
    /// Whether everything that could be a marker was read. Anyone can put more coins there than can
    /// be read in a reasonable time.
    pub is_complete: bool,
}

impl VaultMarkers {
    pub fn launcher_ids(&self) -> Vec<Bytes32> {
        self.markers
            .iter()
            .map(|marker| marker.launcher_id)
            .collect()
    }
}

/// Looks for the markers of a recovery key.
///
/// Every peer is asked, since one that leaves a marker out can't be told from one that's right that
/// there is none. This only fails if none of them answered.
pub async fn find_vault_markers(
    peers: &[WalletPeer],
    recovery_key: PublicKey,
    genesis_challenge: Bytes32,
    time_limit: Duration,
) -> Result<VaultMarkers, WalletError> {
    let deadline = Instant::now() + time_limit;
    let results = join_all(
        peers
            .iter()
            .map(|peer| find_markers_from_peer(peer, recovery_key, genesis_challenge, deadline)),
    )
    .await;

    let mut last_error = WalletError::NoPeers;
    let mut found: Option<(Vec<FoundVaultMarker>, bool)> = None;

    for result in results {
        match result {
            Ok((markers, is_complete)) => {
                let (all, is_all_complete) = found.get_or_insert((Vec::new(), true));
                all.extend(markers);
                *is_all_complete &= is_complete;
            }
            Err(error) => {
                warn!("Failed to look for vault markers: {error}");
                last_error = error;
            }
        }
    }

    let Some((mut markers, is_complete)) = found else {
        return Err(last_error);
    };

    markers.sort_unstable_by_key(|marker| (marker.height, marker.launcher_id, marker.coin_id));

    let mut seen = HashSet::new();
    markers.retain(|marker| seen.insert(marker.launcher_id));

    Ok(VaultMarkers {
        markers,
        is_complete,
    })
}

/// Returns the markers that could be read, and whether that's all of them.
async fn find_markers_from_peer(
    peer: &WalletPeer,
    recovery_key: PublicKey,
    genesis_challenge: Bytes32,
    deadline: Instant,
) -> Result<(Vec<FoundVaultMarker>, bool), WalletError> {
    let puzzle_hash = vault_marker_puzzle_hash(recovery_key);

    let mut coins: Vec<(u32, Coin)> = peer
        .fetch_coins_by_puzzle_hash(
            vec![puzzle_hash],
            // A minimum amount above 0 would leave the markers out, and hints could be anything.
            CoinStateFilters::new(true, true, false, 0),
            genesis_challenge,
        )
        .await?
        .into_iter()
        .filter(|state| state.coin.puzzle_hash == puzzle_hash && state.coin.amount == 0)
        .filter_map(|state| Some((state.created_height?, state.coin)))
        .collect();

    // The key is only public once the vault exists, so its marker is older than most coins that
    // someone put there to hide it.
    coins.sort_unstable_by_key(|&(height, coin)| (height, coin.coin_id()));

    let mut markers = Vec::new();
    let mut is_complete = true;

    for batch in coins.chunks(MARKER_BATCH_SIZE) {
        if Instant::now() >= deadline {
            warn!("Not every coin that could be a vault marker was read in time");
            return Ok((markers, false));
        }

        let spends = stream::iter(batch.iter().copied())
            .map(|(height, coin)| async move {
                let time_left = deadline.saturating_duration_since(Instant::now());
                let spend = timeout(
                    time_left,
                    peer.fetch_puzzle_solution(coin.parent_coin_info, height),
                )
                .await??;
                Ok::<_, WalletError>((height, coin, spend))
            })
            .buffered(MARKER_BATCH_SIZE)
            .collect::<Vec<_>>()
            .await;

        for spend in spends {
            // Anyone can put coins there, so one that can't be read must not hide the others.
            let (height, coin, (puzzle_reveal, solution)) = match spend {
                Ok(spend) => spend,
                Err(error) => {
                    warn!("Failed to read a coin that could be a vault marker: {error}");
                    is_complete = false;
                    continue;
                }
            };

            if let Some(marker) = VaultMarker::from_parent_spend(
                coin,
                &puzzle_reveal,
                &solution,
                recovery_key,
                genesis_challenge,
            ) {
                markers.push(FoundVaultMarker {
                    height,
                    coin_id: coin.coin_id(),
                    launcher_id: marker.launcher_id,
                });
            }
        }
    }

    Ok((markers, is_complete))
}

/// What's known about the vault that an address belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultAddressOwner {
    Vault {
        launcher_id: Bytes32,
        nonce: usize,
    },
    /// Nothing has been spent from the address, so nothing says what it belongs to.
    Unknown,
    NotVault,
}

/// Finds out which vault an address belongs to. Only a spend from the address reveals that, so the
/// peers are asked until one of them knows of one.
pub async fn find_vault_address_owner(
    peers: &[WalletPeer],
    p2_puzzle_hash: Bytes32,
    genesis_challenge: Bytes32,
) -> Result<VaultAddressOwner, WalletError> {
    let mut result = Err(WalletError::NoPeers);

    for peer in peers {
        match ask_vault_address_owner(peer, p2_puzzle_hash, genesis_challenge).await {
            Ok(VaultAddressOwner::Unknown) => result = Ok(VaultAddressOwner::Unknown),
            Ok(owner) => return Ok(owner),
            Err(error) => {
                warn!("Failed to look up a vault address: {error}");
                result = result.or(Err(error));
            }
        }
    }

    result
}

async fn ask_vault_address_owner(
    peer: &WalletPeer,
    p2_puzzle_hash: Bytes32,
    genesis_challenge: Bytes32,
) -> Result<VaultAddressOwner, WalletError> {
    let coins = peer
        .fetch_coins_by_puzzle_hash(
            vec![p2_puzzle_hash],
            CoinStateFilters::new(true, false, false, 0),
            genesis_challenge,
        )
        .await?;

    // They all have the same puzzle, so any of them will do.
    let Some((coin, spent_height)) = coins
        .into_iter()
        .filter(|state| state.coin.puzzle_hash == p2_puzzle_hash)
        .find_map(|state| Some((state.coin, state.spent_height?)))
    else {
        return Ok(VaultAddressOwner::Unknown);
    };

    let (puzzle_reveal, _solution) = peer
        .fetch_puzzle_solution(coin.coin_id(), spent_height)
        .await?;

    Ok(match parse_vault_address(&puzzle_reveal)? {
        Some(p2_singleton) if p2_singleton.tree_hash() == p2_puzzle_hash.into() => {
            VaultAddressOwner::Vault {
                launcher_id: p2_singleton.launcher_id,
                nonce: p2_singleton.nonce,
            }
        }
        _ => VaultAddressOwner::NotVault,
    })
}

/// Reads the puzzle of a vault's address.
fn parse_vault_address(puzzle: &Program) -> Result<Option<P2Singleton>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = puzzle.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);

    let Some(index) = puzzle
        .as_curried()
        .filter(|puzzle| puzzle.mod_hash == INDEX_WRAPPER_HASH)
    else {
        return Ok(None);
    };
    let Ok(index) = IndexWrapperArgs::<usize, NodePtr>::from_clvm(&allocator, index.args) else {
        return Ok(None);
    };

    let Some(feeder) = Puzzle::parse(&allocator, index.inner_puzzle).as_curried() else {
        return Ok(None);
    };
    let Ok(feeder) = DelegatedPuzzleFeederArgs::<NodePtr>::from_clvm(&allocator, feeder.args)
    else {
        return Ok(None);
    };

    let Some(member) = Puzzle::parse(&allocator, feeder.inner_puzzle)
        .as_curried()
        .filter(|member| member.mod_hash == SingletonMember::mod_hash())
    else {
        return Ok(None);
    };
    let Ok(member) = SingletonMember::from_clvm(&allocator, member.args) else {
        return Ok(None);
    };

    let p2_singleton = P2Singleton::new(member.singleton_struct.launcher_id, index.nonce);

    // Other puzzles can have the same parts, but only this one has nothing else in it.
    Ok((p2_singleton.tree_hash() == puzzle.curried_puzzle_hash()).then_some(p2_singleton))
}

/// A vault's history from its launcher to its newest coin, before it's a wallet.
#[derive(Debug, Clone)]
pub struct VaultTrace {
    pub launcher_id: Bytes32,
    coins: Vec<TracedCoin>,
    /// The layouts that the vault has had, by inner puzzle hash.
    layouts: HashMap<Bytes32, (VaultLayout, VaultConfigSource)>,
    recoveries: Vec<VaultRecoveryRow>,
    pub is_melted: bool,
}

#[derive(Debug, Clone, Copy)]
struct TracedCoin {
    state: CoinState,
    inner_puzzle_hash: Option<Bytes32>,
}

impl VaultTrace {
    /// The newest coin.
    pub fn tip(&self) -> CoinState {
        self.coins[self.coins.len() - 1].state
    }

    pub fn launcher(&self) -> CoinState {
        self.coins[0].state
    }

    fn current(&self) -> Option<(Bytes32, &VaultLayout)> {
        let hash = self.coins.last()?.inner_puzzle_hash?;
        Some((hash, &self.layouts.get(&hash)?.0))
    }

    /// How the vault is set up now, if it's known.
    pub fn layout(&self) -> Option<&VaultLayout> {
        self.current().map(|(_, layout)| layout)
    }

    /// The recovery that the vault is in, even if what it leads to isn't known.
    pub fn recovery(&self) -> Option<&VaultRecoveryRow> {
        let hash = self.coins.last()?.inner_puzzle_hash?;
        self.recoveries
            .iter()
            .find(|recovery| recovery.inner_puzzle_hash == hash)
    }

    /// The layout that the vault has, or that it goes back to if a running recovery is stopped.
    pub fn config(&self) -> Option<&VaultConfig> {
        let before = hash_before_current(self.coins.iter().map(|coin| coin.inner_puzzle_hash));
        let earlier = before.and_then(|hash| self.layouts.get(&hash));

        vault_config(
            self.layout(),
            self.recovery(),
            earlier.map(|(layout, _)| layout),
        )
    }

    /// Whether the vault has ever had this recovery key.
    pub fn has_had_recovery_key(&self, key: PublicKey) -> bool {
        self.layouts.values().any(|(layout, _)| {
            let has_key = |signers: &VaultSigners| signers.bls_keys().any(|other| other == key);

            match layout {
                VaultLayout::Active(config) => has_key(&config.recovery),
                VaultLayout::Recovering(recovery) => has_key(&recovery.target.recovery),
            }
        })
    }

    /// Saves the history, so that the wallet doesn't have to be followed from the launcher again.
    /// Whatever has changed since it was read is fixed the first time that it's synced.
    pub async fn insert(&self, tx: &mut DatabaseTx<'_>) -> Result<(), WalletError> {
        for coin in &self.coins {
            tx.upsert_vault_coin(coin.state, coin.inner_puzzle_hash)
                .await?;
        }

        tx.set_vault_melted(self.tip().coin.coin_id(), self.is_melted)
            .await?;

        for (layout, source) in self.layouts.values() {
            insert_vault_layout(tx, layout, *source).await?;
        }

        for recovery in &self.recoveries {
            tx.upsert_vault_recovery(*recovery).await?;
        }

        Ok(())
    }
}

/// Follows a vault from its launcher to its newest coin, without saving anything. Returns `None` if
/// the peer doesn't know of a vault with this launcher.
///
/// The configs are ones that the vault may have had, such as from a recovery kit, by inner puzzle
/// hash. They're only used if the vault really had them.
pub async fn trace_vault(
    peer: &WalletPeer,
    launcher_id: Bytes32,
    configs: &[(Bytes32, VaultConfig)],
    genesis_challenge: Bytes32,
) -> Result<Option<VaultTrace>, WalletError> {
    let Some(launcher) = peer
        .fetch_optional_coin(launcher_id, genesis_challenge)
        .await?
        .filter(|state| state.created_height.is_some() && state.spent_height.is_some())
    else {
        return Ok(None);
    };

    let mut trace = VaultTrace {
        launcher_id,
        coins: vec![TracedCoin {
            state: launcher,
            inner_puzzle_hash: None,
        }],
        layouts: HashMap::new(),
        recoveries: Vec::new(),
        is_melted: false,
    };

    while let Some(spent_height) = trace.tip().spent_height {
        let state = trace.tip();
        let coin_id = state.coin.coin_id();
        let (puzzle_reveal, solution) = peer.fetch_puzzle_solution(coin_id, spent_height).await?;
        let spend = match parse_vault_coin_spend(
            launcher_id,
            &CoinSpend::new(state.coin, puzzle_reveal, solution),
        ) {
            Ok(spend) => spend,
            // Any coin ID can be asked for, not only those of launchers.
            Err(WalletError::InvalidVault(_)) if coin_id == launcher_id => return Ok(None),
            Err(error) => return Err(error),
        };

        if !spend.is_vault {
            debug!("Singleton {launcher_id} isn't a vault");
            return Ok(None);
        }

        let index = trace.coins.len() - 1;
        if let Some(hash) = spend.inner_puzzle_hash {
            trace.set_inner_puzzle_hash(index, hash, configs);
        }

        let Some(child) = spend.child else {
            trace.is_melted = true;
            break;
        };

        let Some(child_state) = peer
            .fetch_optional_coin(child.coin.coin_id(), genesis_challenge)
            .await?
            .filter(|state| state.created_height.is_some())
        else {
            warn!("The peer has a vault coin's spend, but not the coin that it created");
            return Err(WalletError::PeerMisbehaved);
        };

        trace.coins.push(TracedCoin {
            state: child_state,
            inner_puzzle_hash: None,
        });

        let previous = spend
            .inner_puzzle_hash
            .and_then(|hash| trace.layouts.get(&hash))
            .map(|(layout, _)| layout);

        trace.recoveries.extend(child.recovery(previous));

        if let (Some(hash), Some(layout)) = (child.inner_puzzle_hash, child.layout) {
            trace
                .layouts
                .insert(hash, (layout, VaultConfigSource::Memo));
        }

        // The launcher may not say what the first coin's inner puzzle is.
        let known_hash = child.inner_puzzle_hash.or_else(|| {
            configs
                .iter()
                .map(|(hash, _)| *hash)
                .find(|&hash| is_vault_puzzle_hash(launcher_id, hash, child.coin.puzzle_hash))
        });

        if let Some(hash) = known_hash {
            trace.set_inner_puzzle_hash(index + 1, hash, configs);
        }
    }

    Ok(Some(trace))
}

impl VaultTrace {
    fn set_inner_puzzle_hash(
        &mut self,
        index: usize,
        hash: Bytes32,
        configs: &[(Bytes32, VaultConfig)],
    ) {
        self.coins[index].inner_puzzle_hash = Some(hash);

        if !self.layouts.contains_key(&hash)
            && let Some((_, config)) = configs.iter().find(|(other, _)| *other == hash)
        {
            self.layouts.insert(
                hash,
                (VaultLayout::Active(config.clone()), VaultConfigSource::Kit),
            );
        }
    }
}

/// A vault that was found on chain, with what helps to recognize it.
#[derive(Debug, Clone)]
pub struct VaultPreview {
    pub trace: VaultTrace,
    /// How much XCH is at the vault's first addresses.
    pub balance: u128,
}

/// Looks up a vault by its launcher. Returns `None` only if none of the peers know of it, and at
/// least one of them answered. See [`trace_vault`] for what the configs are.
pub async fn find_vault(
    peers: &[WalletPeer],
    launcher_id: Bytes32,
    configs: &[(Bytes32, VaultConfig)],
    genesis_challenge: Bytes32,
) -> Result<Option<VaultPreview>, WalletError> {
    let mut result = Err(WalletError::NoPeers);

    for peer in peers {
        match preview_vault(peer, launcher_id, configs, genesis_challenge).await {
            Ok(None) => result = Ok(None),
            Ok(found) => return Ok(found),
            Err(error) => {
                warn!("Failed to look up vault {launcher_id}: {error}");
                result = result.or(Err(error));
            }
        }
    }

    result
}

async fn preview_vault(
    peer: &WalletPeer,
    launcher_id: Bytes32,
    configs: &[(Bytes32, VaultConfig)],
    genesis_challenge: Bytes32,
) -> Result<Option<VaultPreview>, WalletError> {
    let Some(trace) = trace_vault(peer, launcher_id, configs, genesis_challenge).await? else {
        return Ok(None);
    };

    let balance = fetch_vault_balance(peer, launcher_id, genesis_challenge).await?;

    Ok(Some(VaultPreview { trace, balance }))
}

/// When a vault was created, and when its newest coin was. These only help to recognize a vault, so
/// they're left out if they can't be found out quickly.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct VaultDates {
    pub created: Option<u64>,
    pub last_used: Option<u64>,
}

pub async fn fetch_vault_dates(peers: &[WalletPeer], trace: &VaultTrace) -> VaultDates {
    let Some(peer) = peers.first() else {
        return VaultDates::default();
    };

    // The vault is created when its launcher is spent.
    let (created, last_used) = join!(
        block_timestamp(peer, trace.launcher().spent_height),
        block_timestamp(peer, trace.tip().created_height),
    );

    VaultDates { created, last_used }
}

async fn block_timestamp(peer: &WalletPeer, height: Option<u32>) -> Option<u64> {
    let request = peer.block_timestamp_if_transaction_block(height?);

    timeout(TIMESTAMP_TIMEOUT, request).await.ok()?.ok()?
}

async fn fetch_vault_balance(
    peer: &WalletPeer,
    launcher_id: Bytes32,
    genesis_challenge: Bytes32,
) -> Result<u128, WalletError> {
    let puzzle_hashes: HashSet<Bytes32> = (0..BALANCE_ADDRESSES)
        .map(|nonce| vault_p2_puzzle_hash(launcher_id, nonce))
        .collect();

    let coins = peer
        .fetch_coins_by_puzzle_hash(
            puzzle_hashes.iter().copied().collect(),
            CoinStateFilters::new(false, true, false, 0),
            genesis_challenge,
        )
        .await?;

    Ok(coins
        .into_iter()
        .filter(|state| {
            state.spent_height.is_none() && puzzle_hashes.contains(&state.coin.puzzle_hash)
        })
        .map(|state| u128::from(state.coin.amount))
        .sum())
}
