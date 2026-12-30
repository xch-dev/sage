use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use chia_traits::Streamable;
use chia_wallet_sdk::{
    chia::protocol::{
        ChiaProtocolMessage, CoinStateFilters, Message, RejectCoinState, RejectPuzzleSolution,
        RejectPuzzleState, RejectStateReason, RequestBlockHeader, RequestChildren,
        RequestCoinState, RequestPeers, RequestPuzzleSolution, RequestPuzzleState,
        RequestRemoveCoinSubscriptions, RequestRemovePuzzleSubscriptions, RespondBlockHeader,
        RespondChildren, RespondCoinState, RespondPeers, RespondPuzzleSolution, RespondPuzzleState,
        RespondRemoveCoinSubscriptions, RespondRemovePuzzleSubscriptions, SendTransaction,
        TransactionAck,
    },
    client::{ClientError, PeerOptions, RateLimiter, V2_RATE_LIMITS},
    prelude::*,
};
use futures_util::future::join_all;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tracing::warn;

use crate::{WalletError, is_final};

/// How long a single peer has to answer a coin state request.
pub const FETCH_COINS_TIMEOUT: Duration = Duration::from_secs(10);

/// How many peers to try before giving up on a request.
pub const MAX_PEER_ATTEMPTS: usize = 3;

/// Fetches coin states from the first of `peers` that answers, trying up to
/// [`MAX_PEER_ATTEMPTS`] of them in order. A connection can die without closing, so a peer that
/// doesn't answer in time shouldn't fail the request while other peers are connected.
pub async fn fetch_coins_from_peers(
    peers: &[WalletPeer],
    coin_ids: Vec<Bytes32>,
    genesis_challenge: Bytes32,
    attempt_timeout: Duration,
) -> Result<Vec<CoinState>, WalletError> {
    let mut last_error = WalletError::NoPeers;

    for peer in peers.iter().take(MAX_PEER_ATTEMPTS) {
        match peer
            .fetch_coins_within(coin_ids.clone(), genesis_challenge, attempt_timeout)
            .await
        {
            Ok(coin_states) => return Ok(coin_states),
            Err(error) => {
                warn!(
                    "Failed to fetch coin states from peer {}: {error}",
                    peer.socket_addr()
                );
                last_error = error;
            }
        }
    }

    Err(last_error)
}

/// Whether most peers say so, and none of the others disagree. A single wrong peer can't make
/// something look final that way, unless it's the only one.
pub async fn do_peers_agree<T>(
    peers: &[(WalletPeer, u32)],
    check: impl Fn(WalletPeer, u32) -> T,
) -> bool
where
    T: Future<Output = Result<bool, WalletError>>,
{
    let answers = join_all(
        peers
            .iter()
            .map(|(peer, peak_height)| check(peer.clone(), *peak_height)),
    )
    .await;
    let mut agreed = 0;

    for answer in answers {
        match answer {
            Ok(true) => agreed += 1,
            Ok(false) => return false,
            Err(error) => warn!("Failed to check whether something is final: {error}"),
        }
    }

    agreed * 2 > peers.len()
}

/// Whether a coin was spent so long ago that a reorg can't change it.
pub fn is_finally_spent(coin: Option<CoinState>, peak_height: u32) -> bool {
    coin.and_then(|coin| coin.spent_height)
        .is_some_and(|height| is_final(height, peak_height))
}

/// How far below the peak to look for a transaction block. They're usually only a few blocks apart.
const MAX_TIP_LOOKBACK: u32 = 16;

/// A block with transactions, which are the only ones that have a timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransactionBlock {
    pub height: u32,
    pub header_hash: Bytes32,
    pub timestamp: u64,
}

/// How long the reply to a request that was sent can take, even if nothing waits for it anymore.
const LATE_REPLY_TIMEOUT: Duration = Duration::from_mins(2);

/// What the clones of a [`WalletPeer`] share.
#[derive(Debug)]
struct Requests {
    /// Mirrors the client's own rate limiter, which can't be checked from outside, so that a
    /// request normally only starts once it can be sent right away. That relies on peers being
    /// connected with the default [`PeerOptions`].
    rate_limiter: Mutex<RateLimiter>,
    /// Closes when the last clone is dropped. Nothing is ever sent on it.
    peer_dropped: watch::Sender<()>,
}

#[derive(Debug, Clone)]
pub struct WalletPeer {
    peer: Peer,
    requests: Arc<Requests>,
    pending_coin_states: HashMap<Bytes32, CoinState>,
    pending_coin_spends: HashMap<Bytes32, CoinSpend>,
    /// Coins that the peer leaves out of its replies, as a faulty or dishonest one could.
    #[cfg(test)]
    hidden_coins: Vec<Bytes32>,
    /// The timestamp of every block, since the simulator doesn't reply with block headers.
    #[cfg(test)]
    block_timestamp: Option<u64>,
    #[cfg(test)]
    non_transaction_height: Option<u32>,
}

impl WalletPeer {
    pub fn new(peer: Peer) -> Self {
        Self {
            peer,
            requests: Arc::new(Requests {
                rate_limiter: Mutex::new(RateLimiter::new(
                    false,
                    60,
                    PeerOptions::default().rate_limit_factor,
                    V2_RATE_LIMITS.clone(),
                )),
                peer_dropped: watch::Sender::new(()),
            }),
            pending_coin_states: HashMap::new(),
            pending_coin_spends: HashMap::new(),
            #[cfg(test)]
            hidden_coins: Vec::new(),
            #[cfg(test)]
            block_timestamp: None,
            #[cfg(test)]
            non_transaction_height: None,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn hiding(&self, hidden_coins: Vec<Bytes32>) -> Self {
        Self {
            hidden_coins,
            ..self.clone()
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn with_block_timestamp(&self, block_timestamp: u64) -> Self {
        Self {
            block_timestamp: Some(block_timestamp),
            ..self.clone()
        }
    }

    #[cfg(test)]
    fn without_hidden(&self, mut coin_states: Vec<CoinState>) -> Vec<CoinState> {
        coin_states.retain(|state| !self.hidden_coins.contains(&state.coin.coin_id()));
        coin_states
    }

    #[must_use]
    pub fn with_pending(
        &self,
        pending_coin_states: HashMap<Bytes32, CoinState>,
        pending_coin_spends: HashMap<Bytes32, CoinSpend>,
    ) -> Self {
        Self {
            peer: self.peer.clone(),
            requests: self.requests.clone(),
            pending_coin_states,
            pending_coin_spends,
            #[cfg(test)]
            hidden_coins: self.hidden_coins.clone(),
            #[cfg(test)]
            block_timestamp: self.block_timestamp,
            #[cfg(test)]
            non_transaction_height: self.non_transaction_height,
        }
    }

    pub fn socket_addr(&self) -> SocketAddr {
        self.peer.socket_addr()
    }

    /// Sends a request, and gives up waiting for the reply after `duration`.
    ///
    /// The client reuses the ID of a request as soon as it's dropped, but the peer still replies
    /// to it, and the connection closes when a reply doesn't belong to any request. So once a
    /// request is sent, it runs until its reply arrives or [`LATE_REPLY_TIMEOUT`] passes, even if
    /// the caller stops waiting, such as when another wallet is opened. That ends early if the
    /// peer itself is dropped, since the connection only closes once nothing uses it.
    async fn request<T, B, F>(
        &self,
        duration: Duration,
        body: B,
        send: impl FnOnce(Peer, B) -> F,
    ) -> Result<T, WalletError>
    where
        T: Send + 'static,
        B: Streamable + ChiaProtocolMessage,
        F: Future<Output = Result<T, ClientError>> + Send + 'static,
    {
        timeout(duration, async {
            // Requests that are abandoned before this is done are never sent.
            self.wait_for_rate_limit(&body).await?;

            let reply = send(self.peer.clone(), body);
            let mut peer_dropped = self.requests.peer_dropped.subscribe();

            let reply = tokio::spawn(async move {
                tokio::select! {
                    reply = timeout(LATE_REPLY_TIMEOUT, reply) => Ok(reply??),
                    // The caller borrows the peer, so nothing is waiting for this.
                    _ = peer_dropped.changed() => Err(WalletError::NoPeers),
                }
            });

            reply.await?
        })
        .await?
    }

    /// Waits until the client can send a request without exceeding the peer's rate limits.
    async fn wait_for_rate_limit<B>(&self, body: &B) -> Result<(), WalletError>
    where
        B: Streamable + ChiaProtocolMessage,
    {
        let message = Message {
            msg_type: B::msg_type(),
            id: None,
            data: body.to_bytes().map_err(ClientError::from)?.into(),
        };

        while !self
            .requests
            .rate_limiter
            .lock()
            .expect("rate limiter lock")
            .handle_message(&message)
        {
            sleep(Duration::from_secs(1)).await;
        }

        Ok(())
    }

    /// Sends a request that's answered with either `T` or the rejection `E`.
    async fn request_fallible<T, E, B>(
        &self,
        duration: Duration,
        body: B,
    ) -> Result<Result<T, E>, WalletError>
    where
        T: Streamable + ChiaProtocolMessage + Send + 'static,
        E: Streamable + ChiaProtocolMessage + Send + 'static,
        B: Streamable + ChiaProtocolMessage + Send + 'static,
    {
        self.request(duration, body, |peer, body| async move {
            peer.request_fallible(body).await
        })
        .await
    }

    /// Sends a request that's always answered with `T`.
    async fn request_infallible<T, B>(&self, duration: Duration, body: B) -> Result<T, WalletError>
    where
        T: Streamable + ChiaProtocolMessage + Send + 'static,
        B: Streamable + ChiaProtocolMessage + Send + 'static,
    {
        self.request(duration, body, |peer, body| async move {
            peer.request_infallible(body).await
        })
        .await
    }

    /// Requests the state of coins, and checks that the reply is only about those.
    async fn request_coin_state(
        &self,
        duration: Duration,
        coin_ids: Vec<Bytes32>,
        previous_height: Option<u32>,
        header_hash: Bytes32,
        subscribe: bool,
    ) -> Result<Result<RespondCoinState, RejectCoinState>, WalletError> {
        let requested: HashSet<Bytes32> = coin_ids.iter().copied().collect();

        let response = self
            .request_fallible::<RespondCoinState, _, _>(
                duration,
                RequestCoinState::new(coin_ids, previous_height, header_hash, subscribe),
            )
            .await?;

        if let Ok(response) = &response
            && !response
                .coin_states
                .iter()
                .all(|state| requested.contains(&state.coin.coin_id()))
        {
            return Err(WalletError::PeerMisbehaved);
        }

        Ok(response)
    }

    pub async fn fetch_coin(
        &self,
        coin_id: Bytes32,
        genesis_challenge: Bytes32,
    ) -> Result<CoinState, WalletError> {
        self.fetch_optional_coin(coin_id, genesis_challenge)
            .await?
            .ok_or(WalletError::MissingCoin(coin_id))
    }

    pub async fn fetch_optional_coin(
        &self,
        coin_id: Bytes32,
        genesis_challenge: Bytes32,
    ) -> Result<Option<CoinState>, WalletError> {
        if let Some(coin_state) = self.pending_coin_states.get(&coin_id) {
            return Ok(Some(*coin_state));
        }

        let coin_states = self
            .request_coin_state(
                Duration::from_secs(5),
                vec![coin_id],
                None,
                genesis_challenge,
                false,
            )
            .await?
            .map_err(|_| WalletError::PeerMisbehaved)?
            .coin_states;

        #[cfg(test)]
        let coin_states = self.without_hidden(coin_states);

        Ok(coin_states.into_iter().next())
    }

    pub async fn fetch_coins(
        &self,
        coin_ids: Vec<Bytes32>,
        genesis_challenge: Bytes32,
    ) -> Result<Vec<CoinState>, WalletError> {
        self.fetch_coins_within(coin_ids, genesis_challenge, FETCH_COINS_TIMEOUT)
            .await
    }

    async fn fetch_coins_within(
        &self,
        coin_ids: Vec<Bytes32>,
        genesis_challenge: Bytes32,
        duration: Duration,
    ) -> Result<Vec<CoinState>, WalletError> {
        let mut coin_states = HashMap::new();
        let mut unknown_coin_ids = Vec::new();

        for &coin_id in &coin_ids {
            if let Some(coin_state) = self.pending_coin_states.get(&coin_id) {
                coin_states.insert(coin_id, *coin_state);
            } else {
                unknown_coin_ids.push(coin_id);
            }
        }

        let peer_coins = self
            .request_coin_state(duration, unknown_coin_ids, None, genesis_challenge, false)
            .await?
            .map_err(|_| WalletError::PeerMisbehaved)?
            .coin_states;

        for coin_state in peer_coins {
            coin_states.insert(coin_state.coin.coin_id(), coin_state);
        }

        let mut all_coins = Vec::new();

        for coin_id in coin_ids {
            if let Some(coin_state) = coin_states.get(&coin_id) {
                all_coins.push(*coin_state);
            }
        }

        Ok(all_coins)
    }

    pub async fn fetch_puzzle_solution(
        &self,
        coin_id: Bytes32,
        spent_height: u32,
    ) -> Result<(Program, Program), WalletError> {
        if let Some(coin_spend) = self.pending_coin_spends.get(&coin_id) {
            return Ok((
                coin_spend.puzzle_reveal.clone(),
                coin_spend.solution.clone(),
            ));
        }

        let response = self
            .request_fallible::<RespondPuzzleSolution, RejectPuzzleSolution, _>(
                Duration::from_secs(15),
                RequestPuzzleSolution::new(coin_id, spent_height),
            )
            .await?
            .map_err(|_| WalletError::MissingSpend(coin_id))?
            .response;

        if response.coin_name != coin_id {
            return Err(WalletError::PeerMisbehaved);
        }

        Ok((response.puzzle, response.solution))
    }

    pub async fn fetch_coin_spend(
        &self,
        coin_id: Bytes32,
        genesis_challenge: Bytes32,
    ) -> Result<CoinSpend, WalletError> {
        Ok(self
            .fetch_coin_spend_with_height(coin_id, genesis_challenge)
            .await?
            .0)
    }

    pub(crate) async fn fetch_coin_spend_with_height(
        &self,
        coin_id: Bytes32,
        genesis_challenge: Bytes32,
    ) -> Result<(CoinSpend, Option<u32>), WalletError> {
        if let Some(coin_spend) = self.pending_coin_spends.get(&coin_id) {
            return Ok((coin_spend.clone(), None));
        }

        let coin_state = self.fetch_coin(coin_id, genesis_challenge).await?;
        let spent_height = coin_state.spent_height.ok_or(WalletError::PeerMisbehaved)?;
        let (puzzle_reveal, solution) = self.fetch_puzzle_solution(coin_id, spent_height).await?;
        Ok((
            CoinSpend::new(coin_state.coin, puzzle_reveal, solution),
            Some(spent_height),
        ))
    }

    pub async fn fetch_optional_coin_spend(
        &self,
        coin_id: Bytes32,
        genesis_challenge: Bytes32,
    ) -> Result<Option<CoinSpend>, WalletError> {
        if let Some(coin_spend) = self.pending_coin_spends.get(&coin_id) {
            return Ok(Some(coin_spend.clone()));
        }

        let Some(coin_state) = self.fetch_optional_coin(coin_id, genesis_challenge).await? else {
            return Ok(None);
        };

        let spent_height = coin_state.spent_height.ok_or(WalletError::PeerMisbehaved)?;
        let (puzzle_reveal, solution) = self.fetch_puzzle_solution(coin_id, spent_height).await?;

        Ok(Some(CoinSpend::new(
            coin_state.coin,
            puzzle_reveal,
            solution,
        )))
    }

    pub fn is_pending_spend(&self, coin_id: Bytes32) -> bool {
        self.pending_coin_spends.contains_key(&coin_id)
    }

    pub async fn try_fetch_singleton_child(
        &self,
        coin_id: Bytes32,
    ) -> Result<Option<CoinState>, WalletError> {
        if let Some(child) = self
            .pending_coin_states
            .values()
            .find(|state| state.coin.parent_coin_info == coin_id && state.coin.amount % 2 == 1)
        {
            return Ok(Some(*child));
        }

        let children = self
            .request_infallible::<RespondChildren, _>(
                Duration::from_secs(5),
                RequestChildren::new(coin_id),
            )
            .await?
            .coin_states;

        if children
            .iter()
            .any(|child| child.coin.parent_coin_info != coin_id)
        {
            return Err(WalletError::PeerMisbehaved);
        }

        Ok(children
            .into_iter()
            .find(|child| child.coin.amount % 2 == 1))
    }

    pub async fn send_transaction(
        &self,
        spend_bundle: SpendBundle,
    ) -> Result<TransactionAck, WalletError> {
        self.request_infallible(Duration::from_secs(15), SendTransaction::new(spend_bundle))
            .await
    }

    pub async fn unsubscribe(&self) -> Result<(), WalletError> {
        // A slow reply for either kind shouldn't prevent clearing the other.
        let (puzzles, coins) = tokio::join!(
            self.request_infallible::<RespondRemovePuzzleSubscriptions, _>(
                Duration::from_secs(10),
                RequestRemovePuzzleSubscriptions::new(None),
            ),
            self.request_infallible::<RespondRemoveCoinSubscriptions, _>(
                Duration::from_secs(10),
                RequestRemoveCoinSubscriptions::new(None),
            ),
        );
        puzzles?;
        coins?;

        Ok(())
    }

    pub async fn request_peers(&self) -> Result<RespondPeers, WalletError> {
        match self
            .request_infallible(Duration::from_secs(15), RequestPeers::new())
            .await
        {
            Err(WalletError::Elapsed(..)) => Ok(RespondPeers::new(Vec::new())),
            result => result,
        }
    }

    pub async fn subscribe_coins(
        &self,
        coin_ids: Vec<Bytes32>,
        previous_height: Option<u32>,
        header_hash: Bytes32,
    ) -> Result<Vec<CoinState>, WalletError> {
        let response = self
            .request_coin_state(
                Duration::from_secs(15),
                coin_ids,
                previous_height,
                header_hash,
                true,
            )
            .await?
            .map_err(|error| match error.reason {
                RejectStateReason::ExceededSubscriptionLimit => {
                    WalletError::SubscriptionLimitReached
                }
                RejectStateReason::Reorg => WalletError::Reorg,
            })?;

        #[cfg(test)]
        return Ok(self.without_hidden(response.coin_states));

        #[cfg(not(test))]
        Ok(response.coin_states)
    }

    pub async fn subscribe_puzzles(
        &self,
        puzzle_hashes: Vec<Bytes32>,
        previous_height: Option<u32>,
        header_hash: Bytes32,
        filters: CoinStateFilters,
    ) -> Result<RespondPuzzleState, WalletError> {
        self.request_fallible::<_, RejectPuzzleState, _>(
            Duration::from_secs(45),
            RequestPuzzleState::new(puzzle_hashes, previous_height, header_hash, filters, true),
        )
        .await?
        .map_err(|error| match error.reason {
            RejectStateReason::ExceededSubscriptionLimit => WalletError::SubscriptionLimitReached,
            RejectStateReason::Reorg => WalletError::Reorg,
        })
    }

    /// Looks up every coin with one of the puzzle hashes, without subscribing to them.
    pub async fn fetch_coins_by_puzzle_hash(
        &self,
        puzzle_hashes: Vec<Bytes32>,
        filters: CoinStateFilters,
        genesis_challenge: Bytes32,
    ) -> Result<Vec<CoinState>, WalletError> {
        let mut coin_states = HashMap::new();
        let mut previous_height = None;
        let mut header_hash = genesis_challenge;

        // Peers only send so many at once, and expect to be asked for the rest.
        loop {
            let response = self
                .request_fallible::<RespondPuzzleState, RejectPuzzleState, _>(
                    Duration::from_secs(45),
                    RequestPuzzleState::new(
                        puzzle_hashes.clone(),
                        previous_height,
                        header_hash,
                        filters.clone(),
                        false,
                    ),
                )
                .await?
                .map_err(|error| match error.reason {
                    RejectStateReason::Reorg => WalletError::Reorg,
                    RejectStateReason::ExceededSubscriptionLimit => WalletError::PeerMisbehaved,
                })?;

            for state in response.coin_states {
                coin_states.insert(state.coin.coin_id(), state);
            }

            if response.is_finished {
                break;
            }

            // It would never end otherwise.
            if previous_height.is_some_and(|previous| response.height <= previous) {
                return Err(WalletError::PeerMisbehaved);
            }

            previous_height = Some(response.height);
            header_hash = response.header_hash;
        }

        let coin_states = coin_states.into_values().collect();

        #[cfg(test)]
        let coin_states = self.without_hidden(coin_states);

        Ok(coin_states)
    }

    /// Looks up the unspent coins with a puzzle hash, without subscribing to it. Also returns
    /// whether the peer sent all of them, since it may only send the first batch.
    pub async fn fetch_unspent_coins_by_puzzle_hash(
        &self,
        puzzle_hash: Bytes32,
        genesis_challenge: Bytes32,
    ) -> Result<(Vec<CoinState>, bool), WalletError> {
        let response = self
            .request_fallible::<RespondPuzzleState, RejectPuzzleState, _>(
                Duration::from_secs(10),
                RequestPuzzleState::new(
                    vec![puzzle_hash],
                    None,
                    genesis_challenge,
                    CoinStateFilters::new(false, true, false, 0),
                    false,
                ),
            )
            .await?
            .map_err(|_| WalletError::PeerMisbehaved)?;

        let coin_states = response
            .coin_states
            .into_iter()
            .filter(|state| state.coin.puzzle_hash == puzzle_hash && state.spent_height.is_none())
            .collect();

        Ok((coin_states, response.is_finished))
    }

    pub async fn unsubscribe_coins(&self, coin_ids: Vec<Bytes32>) -> Result<(), WalletError> {
        self.request_infallible::<RespondRemoveCoinSubscriptions, _>(
            Duration::from_secs(10),
            RequestRemoveCoinSubscriptions::new(Some(coin_ids)),
        )
        .await?;

        Ok(())
    }

    pub async fn block_timestamp(&self, height: u32) -> Result<(Bytes32, u64), WalletError> {
        let (header_hash, timestamp) = self.block_header_timestamp(height).await?;
        Ok((header_hash, timestamp.ok_or(WalletError::PeerMisbehaved)?))
    }

    /// Returns the timestamp of the block at the given height, or `None` if it isn't a
    /// transaction block and therefore has no timestamp.
    pub async fn block_timestamp_if_transaction_block(
        &self,
        height: u32,
    ) -> Result<Option<u64>, WalletError> {
        Ok(self.block_header_timestamp(height).await?.1)
    }

    /// Finds the latest transaction block at or below the peak, whose timestamp is what time locks
    /// are checked against.
    pub async fn latest_transaction_block(
        &self,
        peak_height: u32,
    ) -> Result<TransactionBlock, WalletError> {
        for height in (peak_height.saturating_sub(MAX_TIP_LOOKBACK)..=peak_height).rev() {
            if let (header_hash, Some(timestamp)) = self.block_header_timestamp(height).await? {
                return Ok(TransactionBlock {
                    height,
                    header_hash,
                    timestamp,
                });
            }
        }

        Err(WalletError::PeerMisbehaved)
    }

    /// Use the rules in effect at the preceding transaction block. Only
    /// look up headers when the gap could straddle an activation height.
    pub(crate) async fn replay_flags(
        &self,
        genesis: Bytes32,
        height: Option<u32>,
    ) -> Result<chia_wallet_sdk::clvmr::ClvmFlags, WalletError> {
        use chia_wallet_sdk::types::{consensus_flags, default_clvm_flags};
        let Some(height) = height else {
            return Ok(default_clvm_flags());
        };
        let network = if genesis == MAINNET_CONSTANTS.genesis_challenge {
            &*MAINNET_CONSTANTS
        } else if genesis == TESTNET11_CONSTANTS.genesis_challenge {
            &*TESTNET11_CONSTANTS
        } else {
            return Ok(default_clvm_flags());
        };
        let flags = |h| consensus_flags(network, Some(h)).to_clvm_flags();
        let previous = height.saturating_sub(1);
        let latest = flags(previous);
        if latest == flags(previous.saturating_sub(MAX_TIP_LOOKBACK)) {
            return Ok(latest);
        }
        Ok(flags(self.latest_transaction_block(previous).await?.height))
    }

    async fn block_header_timestamp(
        &self,
        height: u32,
    ) -> Result<(Bytes32, Option<u64>), WalletError> {
        #[cfg(test)]
        if self.non_transaction_height == Some(height) {
            return Ok((Bytes32::default(), None));
        }
        #[cfg(test)]
        if let Some(timestamp) = self.block_timestamp {
            return check_timestamp(Some(timestamp))
                .map(|()| (Bytes32::default(), Some(timestamp)));
        }

        let header_block = self
            .request_infallible::<RespondBlockHeader, _>(
                Duration::from_secs(5),
                RequestBlockHeader::new(height),
            )
            .await?
            .header_block;

        let timestamp = header_block
            .foliage_transaction_block
            .as_ref()
            .map(|block| block.timestamp);

        check_timestamp(timestamp)?;

        Ok((header_block.header_hash(), timestamp))
    }
}

/// Turns down a time that's too far in the future for the database to store.
fn check_timestamp(timestamp: Option<u64>) -> Result<(), WalletError> {
    match timestamp.map(i64::try_from) {
        Some(Err(_)) => Err(WalletError::PeerMisbehaved),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::{fmt::Debug, net::Ipv4Addr, time::Instant};

    use anyhow::Context;
    use chia_wallet_sdk::{
        chia::protocol::{ProtocolMessageTypes, PuzzleSolutionResponse},
        test::PeerSimulator,
    };
    use futures_util::{SinkExt, StreamExt, future::join_all};
    use tokio::{
        net::{TcpListener, TcpStream},
        task::JoinSet,
    };
    use tokio_tungstenite::{WebSocketStream, accept_async, connect_async};

    use crate::unresponsive_peer;

    use super::*;

    const ATTEMPT_TIMEOUT: Duration = Duration::from_millis(500);

    /// Connects to a node that the test plays itself, and returns its end of the connection.
    async fn connect_to_test() -> anyhow::Result<(WalletPeer, WebSocketStream<TcpStream>)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("ws://{}", listener.local_addr()?);

        let (client, node) = tokio::join!(connect_async(url), async {
            anyhow::Ok(accept_async(listener.accept().await?.0).await?)
        });
        let (peer, _receiver) = Peer::from_websocket(client?.0, PeerOptions::default())?;

        Ok((WalletPeer::new(peer), node?))
    }

    #[tokio::test]
    async fn replay_flags_use_the_previous_transaction_block() -> anyhow::Result<()> {
        use chia_wallet_sdk::types::{consensus_flags, default_clvm_flags};

        let peer = connect_to_test().await?.0.with_block_timestamp(5);
        for network in [&*MAINNET_CONSTANTS, &*TESTNET11_CONSTANTS] {
            let genesis = network.genesis_challenge;
            let height = network.soft_fork8_height;
            let before = consensus_flags(network, Some(height - 1)).to_clvm_flags();
            let after = consensus_flags(network, Some(height)).to_clvm_flags();
            assert_ne!(before, after);
            assert_eq!(peer.replay_flags(genesis, Some(height)).await?, before);
            assert_eq!(peer.replay_flags(genesis, Some(height + 1)).await?, after);
            let mut skipped = peer.clone();
            skipped.non_transaction_height = Some(height);
            assert_eq!(
                skipped.replay_flags(genesis, Some(height + 1)).await?,
                before
            );
            assert_eq!(
                peer.replay_flags(genesis, None).await?,
                default_clvm_flags()
            );
        }
        Ok(())
    }

    async fn next_request(node: &mut WebSocketStream<TcpStream>) -> anyhow::Result<Message> {
        let message = node.next().await.context("disconnected")??;
        Ok(Message::from_bytes(&message.into_data())?)
    }

    async fn reply<T>(
        node: &mut WebSocketStream<TcpStream>,
        request: &Message,
        body: &T,
    ) -> anyhow::Result<()>
    where
        T: Streamable + ChiaProtocolMessage,
    {
        let message = Message {
            msg_type: T::msg_type(),
            id: request.id,
            data: body.to_bytes()?.into(),
        };
        node.send(message.to_bytes()?.into()).await?;
        Ok(())
    }

    async fn answer_next<T>(node: &mut WebSocketStream<TcpStream>, body: &T) -> anyhow::Result<()>
    where
        T: Streamable + ChiaProtocolMessage,
    {
        let request = next_request(node).await?;
        reply(node, &request, body).await
    }

    fn coin_state(parent_coin_info: Bytes32, amount: u64) -> CoinState {
        let coin = Coin::new(parent_coin_info, Bytes32::default(), amount);
        CoinState::new(coin, None, Some(1))
    }

    #[tokio::test]
    async fn unsubscribe_requires_both_replies() -> anyhow::Result<()> {
        for reply_to_coins in [true, false] {
            let (peer, mut node) = connect_to_test().await?;
            let task = tokio::spawn(async move { peer.unsubscribe().await });
            // Both removals must be sent even if the first one isn't answered.
            let (mut puzzles, mut coins) = timeout(ATTEMPT_TIMEOUT, async {
                anyhow::Ok((
                    next_request(&mut node).await?,
                    next_request(&mut node).await?,
                ))
            })
            .await??;
            if puzzles.msg_type == ProtocolMessageTypes::RequestRemoveCoinSubscriptions {
                std::mem::swap(&mut puzzles, &mut coins);
            }
            assert_eq!(
                puzzles.msg_type,
                ProtocolMessageTypes::RequestRemovePuzzleSubscriptions
            );
            assert_eq!(
                coins.msg_type,
                ProtocolMessageTypes::RequestRemoveCoinSubscriptions
            );
            if reply_to_coins {
                reply(
                    &mut node,
                    &coins,
                    &RespondRemoveCoinSubscriptions::new(vec![]),
                )
                .await?;
            } else {
                reply(
                    &mut node,
                    &puzzles,
                    &RespondRemovePuzzleSubscriptions::new(vec![]),
                )
                .await?;
            }
            tokio::time::pause();
            assert!(matches!(task.await?, Err(WalletError::Elapsed(..))));
            tokio::time::resume();
        }
        Ok(())
    }

    /// Switching wallets stops everything that's still waiting for a reply. The replies still
    /// arrive, which must not affect the next request or close the connection.
    #[tokio::test]
    async fn abandoned_requests_keep_the_connection_open() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        let genesis = sim.config().genesis_challenge;
        let id = Bytes32::default();

        let mut lock = sim.lock().await;
        let coin_id = lock.new_coin(id, 1).coin_id();

        let mut abandoned = JoinSet::new();
        macro_rules! abandon {
            ( $( $method:ident ( $( $arg:expr ),* ) ),* $(,)? ) => { $( {
                let peer = peer.clone();
                abandoned.spawn(async move { peer.$method($( $arg ),*).await.is_ok() });
            } )* };
        }
        abandon!(
            fetch_coin(id, genesis),
            fetch_optional_coin(id, genesis),
            fetch_coins(vec![id], genesis),
            fetch_puzzle_solution(id, 1),
            try_fetch_singleton_child(id),
            send_transaction(SpendBundle::new(Vec::new(), Signature::default())),
            unsubscribe(),
            request_peers(),
            subscribe_coins(vec![id], None, genesis),
            subscribe_puzzles(
                vec![id],
                None,
                genesis,
                CoinStateFilters::new(true, true, true, 0)
            ),
            fetch_unspent_coins_by_puzzle_hash(id, genesis),
            unsubscribe_coins(vec![id]),
        );

        // The simulator can't answer until it's unlocked.
        sleep(Duration::from_millis(200)).await;
        assert!(abandoned.try_join_next().is_none());
        abandoned.shutdown().await;

        let next = tokio::spawn({
            let peer = peer.clone();
            async move { peer.fetch_coin(coin_id, genesis).await }
        });
        sleep(Duration::from_millis(100)).await;
        drop(lock);

        assert_eq!(next.await??.coin.coin_id(), coin_id);

        // By now every late reply has arrived, since the simulator answers in order.
        assert_eq!(
            peer.fetch_coin(coin_id, genesis).await?.coin.coin_id(),
            coin_id
        );
        Ok(())
    }

    /// The same goes for a request that the wallet stopped waiting for because it took too long.
    #[tokio::test]
    async fn late_replies_keep_the_connection_open() -> anyhow::Result<()> {
        let (peer, mut node) = connect_to_test().await?;
        let genesis = Bytes32::default();
        let (first, second) = (coin_state(genesis, 1), coin_state(genesis, 2));

        let result = peer
            .fetch_coins_within(vec![first.coin.coin_id()], genesis, ATTEMPT_TIMEOUT)
            .await;
        assert!(matches!(result, Err(WalletError::Elapsed(..))));
        let late = next_request(&mut node).await?;

        // The late reply arrives while the next request is waiting for its own.
        let reply_late = RespondCoinState::new(vec![], vec![first]);
        let reply_next = RespondCoinState::new(vec![], vec![second]);
        let (found, sent) = tokio::join!(peer.fetch_coin(second.coin.coin_id(), genesis), async {
            let next = next_request(&mut node).await?;
            reply(&mut node, &late, &reply_late).await?;
            reply(&mut node, &next, &reply_next).await
        });
        sent?;
        assert_eq!(found?, second);

        let (found, sent) = tokio::join!(
            peer.fetch_coin(second.coin.coin_id(), genesis),
            answer_next(&mut node, &reply_next)
        );
        sent?;
        assert_eq!(found?, second);
        Ok(())
    }

    /// Sage disconnects from a peer by dropping it, even if it still owes replies.
    #[tokio::test]
    async fn abandoned_requests_do_not_keep_a_dropped_peer_connected() -> anyhow::Result<()> {
        let (peer, mut node) = connect_to_test().await?;

        assert!(
            timeout(ATTEMPT_TIMEOUT, peer.request_peers())
                .await
                .is_err()
        );
        next_request(&mut node).await?;
        assert_eq!(peer.requests.peer_dropped.receiver_count(), 1);
        drop(peer);

        let closed = timeout(Duration::from_secs(5), node.next()).await?;
        assert!(!matches!(closed, Some(Ok(_))));
        Ok(())
    }

    #[tokio::test]
    async fn requests_abandoned_at_the_rate_limit_are_never_sent() -> anyhow::Result<()> {
        let (peer, mut node) = connect_to_test().await?;
        let limiter = |factor| RateLimiter::new(false, 60, factor, V2_RATE_LIMITS.clone());

        *peer.requests.rate_limiter.lock().unwrap() = limiter(0.0);
        assert!(
            timeout(ATTEMPT_TIMEOUT, peer.unsubscribe_coins(Vec::new()))
                .await
                .is_err()
        );
        assert_eq!(peer.requests.peer_dropped.receiver_count(), 0);

        // It would have been tried again by now.
        *peer.requests.rate_limiter.lock().unwrap() = limiter(1.0);
        sleep(Duration::from_secs(1)).await;

        timeout(ATTEMPT_TIMEOUT, peer.request_peers()).await.ok();
        assert_eq!(
            next_request(&mut node).await?.msg_type,
            ProtocolMessageTypes::RequestPeers
        );
        Ok(())
    }

    /// If the client allowed fewer requests than this does, the rest would wait in the client,
    /// which still sends them after they're abandoned.
    #[tokio::test]
    async fn the_rate_limit_matches_the_client() -> anyhow::Result<()> {
        let (peer, mut node) = connect_to_test().await?;

        // Only 6 of these are allowed each minute.
        let requests = (0..8).map(|_| timeout(ATTEMPT_TIMEOUT, peer.request_peers()));
        for result in join_all(requests).await {
            assert!(result.is_err());
        }

        let mut received = 0;
        while let Ok(request) = timeout(ATTEMPT_TIMEOUT, next_request(&mut node)).await {
            request?;
            received += 1;
        }
        assert!(received >= 6);
        assert_eq!(peer.requests.peer_dropped.receiver_count(), received);
        Ok(())
    }

    #[tokio::test]
    async fn abandoned_requests_end_if_the_peer_never_replies() -> anyhow::Result<()> {
        let (peer, mut node) = connect_to_test().await?;

        timeout(ATTEMPT_TIMEOUT, peer.request_peers()).await.ok();
        next_request(&mut node).await?;

        tokio::time::pause();
        tokio::time::advance(LATE_REPLY_TIMEOUT / 2).await;
        sleep(Duration::from_millis(1)).await;
        assert_eq!(peer.requests.peer_dropped.receiver_count(), 1);

        tokio::time::advance(LATE_REPLY_TIMEOUT / 2).await;
        sleep(Duration::from_millis(1)).await;
        assert_eq!(peer.requests.peer_dropped.receiver_count(), 0);
        Ok(())
    }

    /// Checks that the reply was used if it matches the request, and is the peer's fault if not.
    fn check<T: Debug + PartialEq>(found: Result<T, WalletError>, expected: &T, matches: bool) {
        if matches {
            assert_eq!(&found.unwrap(), expected);
        } else {
            assert!(matches!(found, Err(WalletError::PeerMisbehaved)));
        }
    }

    #[tokio::test]
    async fn coin_replies_are_matched_to_the_request() -> anyhow::Result<()> {
        let (peer, mut node) = connect_to_test().await?;
        let genesis = Bytes32::default();
        let parent = Bytes32::new([1; 32]);
        let (other, state) = (coin_state(genesis, 1), coin_state(parent, 1));
        let coin_id = state.coin.coin_id();

        for (replied, matches) in [
            (vec![state], true),
            (vec![other], false),
            (vec![state, other], false),
        ] {
            let coin_states = RespondCoinState::new(vec![coin_id], replied.clone());
            let (found, sent) = tokio::join!(
                peer.fetch_optional_coin(coin_id, genesis),
                answer_next(&mut node, &coin_states)
            );
            sent?;
            check(found, &Some(state), matches);

            let (found, sent) = tokio::join!(
                peer.fetch_coins(vec![coin_id], genesis),
                answer_next(&mut node, &coin_states)
            );
            sent?;
            check(found, &vec![state], matches);

            let children = RespondChildren::new(replied);
            let (found, sent) = tokio::join!(
                peer.try_fetch_singleton_child(parent),
                answer_next(&mut node, &children)
            );
            sent?;
            check(found, &Some(state), matches);
        }

        let program = Program::default();
        for (coin_name, matches) in [(coin_id, true), (parent, false)] {
            let spend = RespondPuzzleSolution::new(PuzzleSolutionResponse::new(
                coin_name,
                1,
                program.clone(),
                program.clone(),
            ));
            let (found, sent) = tokio::join!(
                peer.fetch_puzzle_solution(coin_id, 1),
                answer_next(&mut node, &spend)
            );
            sent?;
            check(found, &(program.clone(), program.clone()), matches);
        }
        Ok(())
    }

    #[tokio::test]
    async fn test_most_peers_have_to_agree() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        let no_answer = || Err(WalletError::PeerMisbehaved);

        for (answers, expected) in [
            (vec![], false),
            (vec![Ok(true)], true),
            (vec![Ok(true), Ok(true), Ok(false)], false),
            (vec![Ok(true), Ok(true), no_answer()], true),
            (vec![Ok(true), no_answer()], false),
            (vec![Ok(true), no_answer(), no_answer()], false),
        ] {
            let peers = vec![(peer.clone(), 1); answers.len()];
            let answers = std::sync::Mutex::new(answers);
            let next = |_, _| {
                let answer = answers.lock().expect("not poisoned").pop();
                async { answer.expect("one for each peer") }
            };
            assert_eq!(do_peers_agree(&peers, next).await, expected);
        }

        Ok(())
    }

    #[tokio::test]
    async fn test_turn_down_impossible_timestamp() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let peer = WalletPeer::new(sim.connect().await?);
        let nonsense = peer.with_block_timestamp(u64::MAX).block_timestamp(1).await;
        assert!(matches!(nonsense, Err(WalletError::PeerMisbehaved)));
        let possible = peer.with_block_timestamp(5).block_timestamp(1).await?;
        assert_eq!(possible.1, 5);
        Ok(())
    }

    #[tokio::test]
    async fn fetch_coins_from_peers_skips_unresponsive_peer() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let coin = sim.lock().await.new_coin(Bytes32::default(), 1);
        let responsive = WalletPeer::new(sim.connect().await?);
        let peers = [unresponsive_peer().await?, responsive];

        let coin_states = fetch_coins_from_peers(
            &peers,
            vec![coin.coin_id()],
            TESTNET11_CONSTANTS.genesis_challenge,
            ATTEMPT_TIMEOUT,
        )
        .await?;

        assert_eq!(coin_states.len(), 1);
        assert_eq!(coin_states[0].coin, coin);

        Ok(())
    }

    #[tokio::test]
    async fn fetch_coins_from_peers_times_out_when_no_peer_answers() -> anyhow::Result<()> {
        let peers = [unresponsive_peer().await?, unresponsive_peer().await?];
        let start = Instant::now();

        let result = fetch_coins_from_peers(
            &peers,
            vec![Bytes32::default()],
            TESTNET11_CONSTANTS.genesis_challenge,
            ATTEMPT_TIMEOUT,
        )
        .await;

        assert!(matches!(result, Err(WalletError::Elapsed(..))));
        assert!(start.elapsed() >= ATTEMPT_TIMEOUT * 2);

        Ok(())
    }

    #[tokio::test]
    async fn fetch_coins_from_peers_stops_after_max_attempts() -> anyhow::Result<()> {
        let mut peers = Vec::new();
        for _ in 0..=MAX_PEER_ATTEMPTS {
            peers.push(unresponsive_peer().await?);
        }
        let start = Instant::now();

        let result = fetch_coins_from_peers(
            &peers,
            vec![Bytes32::default()],
            TESTNET11_CONSTANTS.genesis_challenge,
            ATTEMPT_TIMEOUT,
        )
        .await;

        assert!(matches!(result, Err(WalletError::Elapsed(..))));
        assert!(start.elapsed() < ATTEMPT_TIMEOUT * u32::try_from(MAX_PEER_ATTEMPTS + 1)?);

        Ok(())
    }

    #[tokio::test]
    async fn fetch_coins_from_peers_requires_a_peer() {
        let result = fetch_coins_from_peers(
            &[],
            vec![Bytes32::default()],
            TESTNET11_CONSTANTS.genesis_challenge,
            ATTEMPT_TIMEOUT,
        )
        .await;

        assert!(matches!(result, Err(WalletError::NoPeers)));
    }
}
