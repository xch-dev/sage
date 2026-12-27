use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{
    chia::consensus::{
        conditions::{
            ELIGIBLE_FOR_FF, MempoolVisitor, ParseState, SpendBundleConditions,
            process_single_spend,
        },
        fast_forward::{fast_forward_singleton, supports_fast_forward},
        flags::ConsensusFlags,
        spend_visitor::SpendVisitor,
    },
    clvm_utils::{TreeHash, tree_hash, tree_hash_from_bytes},
    prelude::*,
};
use sage_database::OfferStatus;
use tokio::time::timeout;
use tracing::warn;

use crate::{FETCH_COINS_TIMEOUT, MAX_PEER_ATTEMPTS, WalletError, WalletPeer};

/// What taking an offer leaves on-chain: its settlement coins, created by the maker's spends.
///
/// A settlement coin's id only depends on its parent, the settlement puzzle hash, and the amount,
/// so another offer which spends the same coin for the same amount creates the same settlement
/// coin. The offer's terms, such as what it requests and when it expires, are often only in the
/// conditions of one of the maker's spends, which may not create a settlement coin. So the offer
/// was only taken if every one of the maker's spends was confirmed as it is in the offer.
#[derive(Debug, Clone)]
pub struct OfferSettlement {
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
    pub fn new(offer: &Offer, inputs: &[CoinSpend]) -> Result<Self, WalletError> {
        let settlement_coins = offer.offered_coins().flatten();
        let singletons = forwardable_spends(offer, inputs, &settlement_coins)?;

        Ok(Self {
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

    /// The coins whose states [`Self::status`] needs: the settlement coins, and the coins of
    /// the maker's spends.
    pub fn coin_ids(&self) -> impl Iterator<Item = Bytes32> + '_ {
        self.settlement_coin_ids
            .iter()
            .chain(self.solution_hashes.keys())
            .chain(self.singletons.keys())
            .copied()
    }

    /// Only return a terminal status when this peer has enough information to decide it.
    pub async fn status(
        &self,
        peer: &WalletPeer,
        coin_states: &HashMap<Bytes32, CoinState>,
    ) -> Result<Option<OfferStatus>, WalletError> {
        let height = self.settlement_height(peer, coin_states).await?;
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
        for (id, spend) in &self.singletons {
            let Some(state) = coin_states.get(id) else {
                if height.is_some() {
                    return Ok(Some(OfferStatus::Cancelled));
                }
                continue;
            };
            if !timeout(
                FETCH_COINS_TIMEOUT,
                follow_singleton(peer, spend, *state, height),
            )
            .await??
            {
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

            let (_puzzle, solution) = peer.fetch_puzzle_solution(coin_id, height).await?;

            if tree_hash_from_bytes(&solution).ok() != Some(solution_hash) {
                return Ok(None);
            }
        }

        Ok(Some(height))
    }

    /// Like [`Self::status`], but tries each peer in turn until one answers. The coin states
    /// are still the ones the caller fetched, so a peer that's behind them reports an error for a
    /// missing spend rather than that the offer wasn't taken.
    pub async fn status_on_peers(
        &self,
        peers: &[WalletPeer],
        coin_states: &HashMap<Bytes32, CoinState>,
    ) -> Result<Option<OfferStatus>, WalletError> {
        let mut last_error = WalletError::NoPeers;

        for peer in peers.iter().take(MAX_PEER_ATTEMPTS) {
            match self.status(peer, coin_states).await {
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
        if supports_fast_forward(&allocator, puzzle, solution) {
            candidates.insert(spend.coin.coin_id(), spend.clone());
        }
    }
    if candidates.is_empty() {
        return Ok(candidates);
    }

    let mut state = ParseState::default();
    let mut bundle = SpendBundleConditions::default();
    let mut cost = MAINNET_CONSTANTS.max_block_cost_clvm;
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
            ConsensusFlags::empty(),
            &mut cost,
            0,
            0,
            0,
            &MAINNET_CONSTANTS,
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

/// With a settlement height, find the exact spend in that block, including
/// when several generations were spent together. Otherwise look for a live tip.
async fn follow_singleton(
    peer: &WalletPeer,
    spend: &CoinSpend,
    mut state: CoinState,
    settlement_height: Option<u32>,
) -> Result<bool, WalletError> {
    let mut parent = None;
    while let Some(height) = state.spent_height {
        if settlement_height.is_some_and(|target| height > target) {
            return Ok(false);
        }
        if settlement_height == Some(height) {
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
            let (_, solution) = peer
                .fetch_puzzle_solution(state.coin.coin_id(), height)
                .await?;
            if tree_hash_from_bytes(&solution).ok() == Some(expected) {
                return Ok(true);
            }
        }

        let Some(child) = peer.try_fetch_singleton_child(state.coin.coin_id()).await? else {
            // A peer behind the original coin states also returns no children.
            // Make sure it knows the spend before treating a missing child as a melt.
            if settlement_height != Some(height) {
                peer.fetch_puzzle_solution(state.coin.coin_id(), height)
                    .await?;
            }
            return Ok(false);
        };
        if child.coin.puzzle_hash != state.coin.puzzle_hash
            || child.coin.amount != state.coin.amount
        {
            return Ok(false);
        }
        if child.created_height != Some(height)
            || child.spent_height.is_some_and(|spent| spent < height)
        {
            return Err(WalletError::PeerMisbehaved);
        }
        parent = Some(state.coin);
        state = child;
    }
    Ok(settlement_height.is_none())
}
