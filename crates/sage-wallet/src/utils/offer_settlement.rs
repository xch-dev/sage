use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use chia_wallet_sdk::{
    chia::consensus::{
        conditions::{
            ELIGIBLE_FOR_FF, MAX_SPENDS_PER_BLOCK, MempoolVisitor, ParseState,
            SpendBundleConditions, process_single_spend,
        },
        fast_forward::{fast_forward_singleton, supports_fast_forward},
        flags::ConsensusFlags,
        spend_visitor::SpendVisitor,
    },
    clvm_utils::{TreeHash, tree_hash, tree_hash_from_bytes},
    prelude::*,
    types::default_constants,
};
use sage_database::OfferStatus;
use tokio::time::{Instant, timeout_at};
use tracing::warn;

use crate::{MAX_PEER_ATTEMPTS, WalletError, WalletPeer};

/// Shared only by the offers checked against one peer in one batch.
#[derive(Default)]
pub(crate) struct OfferLookup {
    peak_height: u32,
    successors: HashMap<CoinState, Option<CoinState>>,
    solutions: HashMap<(Bytes32, u32), TreeHash>,
}

impl OfferLookup {
    pub(crate) fn at_peak(peak_height: u32) -> Self {
        Self {
            peak_height,
            ..Self::default()
        }
    }

    async fn solution_hash(
        &mut self,
        peer: &WalletPeer,
        id: Bytes32,
        height: u32,
    ) -> Result<TreeHash, WalletError> {
        if let Some(hash) = self.solutions.get(&(id, height)) {
            return Ok(*hash);
        }
        let (_, solution) = peer.fetch_puzzle_solution(id, height).await?;
        let hash = tree_hash_from_bytes(&solution)?;
        self.solutions.insert((id, height), hash);
        Ok(hash)
    }
}

/// What taking an offer leaves on-chain: its settlement coins, created by the maker's spends.
///
/// A settlement coin's id only depends on its parent, the settlement puzzle hash, and the amount,
/// so another offer which spends the same coin for the same amount creates the same settlement
/// coin. The offer's terms, such as what it requests and when it expires, are often only in the
/// conditions of one of the maker's spends, which may not create a settlement coin. So the offer
/// was only taken if every one of the maker's spends was confirmed as it is in the offer.
#[derive(Debug, Clone)]
pub struct OfferSettlement {
    genesis_challenge: Bytes32,
    settlement_coin_ids: Vec<Bytes32>,
    /// The maker's solutions for fixed spends, by coin id. A coin's puzzle is fixed by its
    /// puzzle hash, so only the solution can differ.
    solution_hashes: HashMap<Bytes32, Option<TreeHash>>,
    /// Non-ephemeral, fixed inputs that can cancel the offer.
    inputs: Vec<Bytes32>,
    /// Only these spends can be confirmed on a successor of the original coin.
    singletons: HashMap<Bytes32, CoinSpend>,
}

impl OfferSettlement {
    /// Pass the non-ephemeral inputs returned by `offer.cancellable_coin_spends()`.
    pub fn new(
        offer: &Offer,
        inputs: &[CoinSpend],
        genesis_challenge: Bytes32,
    ) -> Result<Self, WalletError> {
        let settlement_coins = offer.offered_coins().flatten();
        let singletons = forwardable_spends(offer, inputs, &settlement_coins, genesis_challenge)?;

        Ok(Self {
            genesis_challenge,
            inputs: inputs
                .iter()
                .map(|input| input.coin.coin_id())
                .filter(|id| !singletons.contains_key(id))
                .collect(),
            settlement_coin_ids: settlement_coins.iter().map(Coin::coin_id).collect(),
            solution_hashes: offer
                .spend_bundle()
                .coin_spends
                .iter()
                .filter(|spend| !singletons.contains_key(&spend.coin.coin_id()))
                .map(|coin_spend| {
                    (
                        coin_spend.coin.coin_id(),
                        tree_hash_from_bytes(&coin_spend.solution).ok(),
                    )
                })
                .collect(),
            singletons,
        })
    }

    /// The settlement coins and all the maker inputs to look up together.
    pub fn coin_ids(&self) -> impl Iterator<Item = Bytes32> + '_ {
        self.settlement_coin_ids
            .iter()
            .chain(self.solution_hashes.keys())
            .chain(self.singletons.keys())
            .copied()
    }

    /// Only return a terminal status when this peer has enough information to decide it.
    pub(crate) async fn status(
        &self,
        peer: &WalletPeer,
        coin_states: &HashMap<Bytes32, CoinState>,
        lookup: &mut OfferLookup,
    ) -> Result<Option<OfferStatus>, WalletError> {
        let height = self.settlement_height(peer, coin_states, lookup).await?;
        if height.is_none()
            && self.inputs.iter().any(|id| {
                coin_states
                    .get(id)
                    .is_some_and(|s| s.spent_height.is_some())
            })
        {
            return Ok(Some(OfferStatus::Cancelled));
        }

        // A rollover alone doesn't cancel an offer. Until the fixed spends settle,
        // the singleton only needs to have a live successor. Once they settle, its
        // exact spend must be in the same block or the coins went to another offer.
        // Two different inputs can be ancestors of the same coin. Each maker
        // spend must account for its own confirmation.
        let mut matched = HashSet::new();
        if height.is_some() && !self.singletons.is_empty() {
            matched.extend(self.solution_hashes.keys().copied());
        }
        for (id, spend) in &self.singletons {
            let Some(state) = coin_states.get(id) else {
                if height.is_some() {
                    return Ok(Some(OfferStatus::Cancelled));
                }
                continue;
            };
            let found = follow_singleton(
                peer,
                self.genesis_challenge,
                spend,
                *state,
                height,
                &mut matched,
                lookup,
            )
            .await?;
            if !found {
                // The offer could have settled and the tip moved again after
                // the initial lookup. Never cancel on a mix of two snapshots.
                let before = self
                    .coin_ids()
                    .filter_map(|id| coin_states.get(&id).copied());
                let now = peer
                    .fetch_coins(self.coin_ids().collect(), self.genesis_challenge)
                    .await?;
                if before.ne(now) {
                    return Err(WalletError::Reorg);
                }
                return Ok(Some(OfferStatus::Cancelled));
            }
        }

        Ok(height.map(|_| OfferStatus::Completed))
    }

    /// The block that created the settlement coins and confirmed all the maker's
    /// fixed spends with their original solutions.
    async fn settlement_height(
        &self,
        peer: &WalletPeer,
        coin_states: &HashMap<Bytes32, CoinState>,
        lookup: &mut OfferLookup,
    ) -> Result<Option<u32>, WalletError> {
        // Taking the offer spends all of the maker's coins in one block, creating every
        // settlement coin in it.
        let mut height = None;

        for coin_id in &self.settlement_coin_ids {
            let Some(created_height) = coin_states
                .get(coin_id)
                .and_then(|coin_state| coin_state.created_height)
            else {
                return Ok(None);
            };

            if height.is_some_and(|height| height != created_height) {
                return Ok(None);
            }

            height = Some(created_height);
        }

        let Some(height) = height else {
            return Ok(None);
        };

        if self.solution_hashes.keys().any(|id| {
            coin_states
                .get(id)
                .is_none_or(|s| s.spent_height != Some(height))
        }) {
            return Ok(None);
        }

        for (&coin_id, &solution_hash) in &self.solution_hashes {
            let Some(solution_hash) = solution_hash else {
                return Ok(None);
            };

            if lookup.solution_hash(peer, coin_id, height).await? != solution_hash {
                return Ok(None);
            }
        }

        Ok(Some(height))
    }

    /// Tries each peer in turn until one answers. The coin states
    /// are still the ones the caller fetched, so a peer that's behind them reports an error for a
    /// missing spend rather than that the offer wasn't taken.
    pub async fn status_on_peers(
        &self,
        peers: &[WalletPeer],
        coin_states: &HashMap<Bytes32, CoinState>,
        peak_height: u32,
    ) -> Result<Option<OfferStatus>, WalletError> {
        let mut last_error = WalletError::NoPeers;

        for peer in peers.iter().take(MAX_PEER_ATTEMPTS) {
            match self
                .status(peer, coin_states, &mut OfferLookup::at_peak(peak_height))
                .await
            {
                Ok(status) => return Ok(status),
                Err(error) => {
                    warn!(
                        "Failed to check offer settlement with peer {}: {error}",
                        peer.socket_addr()
                    );
                    last_error = error;
                }
            }
        }

        Err(last_error)
    }
}

/// Apply the mempool's eligibility rules to the maker spends. A maker bundle
/// on its own need not satisfy the announcements provided by the taker, so
/// process its spends without validating the whole bundle.
fn forwardable_spends(
    offer: &Offer,
    inputs: &[CoinSpend],
    settlement_coins: &[Coin],
    genesis_challenge: Bytes32,
) -> Result<HashMap<Bytes32, CoinSpend>, WalletError> {
    let settlement_parents = settlement_coins
        .iter()
        .map(|coin| coin.parent_coin_info)
        .collect::<HashSet<_>>();
    let mut candidates = HashMap::new();
    let mut allocator = Allocator::new();
    for spend in inputs {
        // Taking the offer spends each settlement coin in the same bundle, binding
        // its parent to a specific coin id just like any other ephemeral output.
        if spend.coin.amount % 2 == 0 || settlement_parents.contains(&spend.coin.coin_id()) {
            continue;
        }
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let solution = spend.solution.to_clvm(&mut allocator)?;
        // A canonical encoding alone doesn't guarantee a valid rewrite. In
        // particular, the proof must have the same parent amount as the new one.
        if supports_fast_forward(&allocator, puzzle, solution)
            && fast_forward_singleton(
                &mut allocator,
                puzzle,
                solution,
                &spend.coin,
                &successor(&spend.coin),
                &spend.coin,
            )
            .is_ok()
        {
            candidates.insert(spend.coin.coin_id(), spend.clone());
        }
    }
    if candidates.is_empty() {
        return Ok(candidates);
    }

    let mut state = ParseState::default();
    let mut bundle = SpendBundleConditions::default();
    // Only classify the spends here. The node enforces the block's cost rules
    // and the signatures when the complete offer is submitted.
    let constants = default_constants(genesis_challenge, genesis_challenge);
    let mut cost = u64::MAX;
    for spend in &offer.spend_bundle().coin_spends {
        let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let solution = spend.solution.to_clvm(&mut allocator)?;
        let conditions = run_puzzle(&mut allocator, puzzle, solution)?;
        let parent = spend.coin.parent_coin_info.to_clvm(&mut allocator)?;
        let puzzle_hash = spend.coin.puzzle_hash.to_clvm(&mut allocator)?;
        let amount = spend.coin.amount.to_clvm(&mut allocator)?;
        if process_single_spend::<MempoolVisitor>(
            &allocator,
            &mut bundle,
            &mut state,
            parent,
            puzzle_hash,
            amount,
            conditions,
            ConsensusFlags::COST_CONDITIONS | ConsensusFlags::DONT_VALIDATE_SIGNATURE,
            &mut cost,
            0,
            0,
            0,
            &constants,
        )
        .is_err()
        {
            return Ok(HashMap::new());
        }
    }
    if MempoolVisitor::post_process(&allocator, &state, &mut bundle).is_err() {
        return Ok(HashMap::new());
    }
    for spend in bundle.spends {
        if spend.flags & ELIGIBLE_FOR_FF == 0 {
            candidates.remove(spend.coin_id.as_ref());
        }
    }
    Ok(candidates)
}

const SUCCESSORS_PER_REQUEST: usize = 64;
const SINGLETON_PROGRESS_TIMEOUT: Duration = Duration::from_secs(30);

fn successor(coin: &Coin) -> Coin {
    Coin::new(coin.coin_id(), coin.puzzle_hash, coin.amount)
}

/// With a settlement height, find the exact spend in that block, including
/// when several generations were spent together. Otherwise look for a live tip.
async fn follow_singleton(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    spend: &CoinSpend,
    mut state: CoinState,
    settlement_height: Option<u32>,
    matched: &mut HashSet<Bytes32>,
    lookup: &mut OfferLookup,
) -> Result<bool, WalletError> {
    // A fast-forward needs the original puzzle and amount on the target
    // and its immediate parent. Intermediate generations may differ.
    let matches =
        |coin: Coin| coin.puzzle_hash == spend.coin.puzzle_hash && coin.amount == spend.coin.amount;
    // Even a single block can require many solution lookups. Allow each
    // verified link its own budget within the known chain, bounded by the
    // block's spend limit. Beyond our snapshot, keep the same deadline.
    let limit = settlement_height.unwrap_or(lookup.peak_height);
    let mut last_height = 0;
    let mut spends_in_block = 0;
    let mut deadline = Instant::now() + SINGLETON_PROGRESS_TIMEOUT;
    let mut parent = None;
    while let Some(height) = state.spent_height {
        if settlement_height.is_some_and(|target| height > target) {
            return Ok(false);
        }
        if height != last_height {
            last_height = height;
            spends_in_block = 0;
        }
        spends_in_block += 1;
        if spends_in_block > MAX_SPENDS_PER_BLOCK {
            return Err(WalletError::PeerMisbehaved);
        }
        if height <= limit {
            deadline = Instant::now() + SINGLETON_PROGRESS_TIMEOUT;
        }
        let id = state.coin.coin_id();
        if settlement_height == Some(height)
            && !matched.contains(&id)
            && matches(state.coin)
            && parent.is_none_or(matches)
        {
            let expected = if let Some(parent) = parent {
                let mut allocator = Allocator::new();
                let puzzle = spend.puzzle_reveal.to_clvm(&mut allocator)?;
                let solution = spend.solution.to_clvm(&mut allocator)?;
                let Ok(forwarded) = fast_forward_singleton(
                    &mut allocator,
                    puzzle,
                    solution,
                    &spend.coin,
                    &state.coin,
                    &parent,
                ) else {
                    return Ok(false);
                };
                tree_hash(&allocator, forwarded)
            } else {
                tree_hash_from_bytes(&spend.solution)?
            };
            if timeout_at(deadline, lookup.solution_hash(peer, id, height)).await?? == expected {
                matched.insert(id);
                return Ok(true);
            }
        }

        if !lookup.successors.contains_key(&state) {
            timeout_at(
                deadline,
                fetch_successors(peer, genesis_challenge, state, &mut lookup.successors),
            )
            .await??;
        }
        let Some(Some(child)) = lookup.successors.get(&state) else {
            return Ok(false);
        };
        parent = Some(state.coin);
        state = *child;
    }
    // A live tip may return to the original puzzle and amount. Keep watching
    // until settlement, a fixed input is spent elsewhere, or the singleton melts.
    Ok(settlement_height.is_none())
}

/// Cache contiguous links for offers sharing a singleton on this peer.
async fn fetch_successors(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    state: CoinState,
    successors: &mut HashMap<CoinState, Option<CoinState>>,
) -> Result<(), WalletError> {
    // The next ids are predictable. Include the starting coin to distinguish
    // a broken lineage from a peer behind the first lookup.
    let ids = std::iter::successors(Some(state.coin), |coin| Some(successor(coin)))
        .take(1 + SUCCESSORS_PER_REQUEST)
        .map(|coin| coin.coin_id())
        .collect();
    let mut batch = peer.fetch_coins(ids, genesis_challenge).await?.into_iter();
    if batch.next() != Some(state) {
        return Err(WalletError::PeerMisbehaved);
    }

    // A change of puzzle or amount breaks the prediction. Follow the
    // singleton's actual odd child, if any, and resume from there.
    if batch.len() == 0 {
        let child = actual_successor(peer, genesis_challenge, state).await?;
        successors.insert(state, child);
        return Ok(());
    }
    // fetch_coins preserves request order and omits unknown coins.
    let mut previous = state;
    for child in batch {
        let Some(created) = child.created_height else {
            return Err(WalletError::PeerMisbehaved);
        };
        if child.coin != successor(&previous.coin)
            || Some(created) != previous.spent_height
            || child.spent_height.is_some_and(|spent| spent < created)
        {
            return Err(WalletError::PeerMisbehaved);
        }
        successors.insert(previous, Some(child));
        previous = child;
    }
    Ok(())
}

async fn actual_successor(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    state: CoinState,
) -> Result<Option<CoinState>, WalletError> {
    let id = state.coin.coin_id();
    let Some(child) = peer.try_fetch_singleton_child(id).await? else {
        // A rollback of just the last spend doesn't affect the original
        // offer inputs. Confirm this descendant is still spent before calling it a melt.
        if peer.fetch_optional_coin(id, genesis_challenge).await? != Some(state) {
            return Err(WalletError::Reorg);
        }
        return Ok(None);
    };
    if child.created_height != state.spent_height
        || child
            .spent_height
            .is_some_and(|height| Some(height) < state.spent_height)
    {
        return Err(WalletError::PeerMisbehaved);
    }
    Ok(Some(child))
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::test::PeerSimulator;

    use super::*;

    #[tokio::test]
    async fn missing_child_after_rollback_is_not_a_melt() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        let coin = sim.lock().await.new_coin([7; 32].into(), 1);
        let genesis = TESTNET11_CONSTANTS.genesis_challenge;
        let mut previous = peer.fetch_coin(coin.coin_id(), genesis).await?;
        // The successor prediction saw a spent descendant. Its spend is
        // rolled back by the time we request the actual child.
        previous.spent_height = Some(10);
        assert!(matches!(
            actual_successor(&peer, genesis, previous).await,
            Err(WalletError::Reorg)
        ));
        Ok(())
    }
}
