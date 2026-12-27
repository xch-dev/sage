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
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tracing::warn;

use crate::WalletError;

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
    /// Notifies lookups on this connection before sync invalidates cached rows.
    reorg: watch::Sender<()>,
}

#[derive(Debug, Clone, Copy)]
pub struct HeaderInfo {
    pub hash: Bytes32,
    pub previous_hash: Bytes32,
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct WalletPeer {
    peer: Peer,
    requests: Arc<Requests>,
    pending_coin_states: HashMap<Bytes32, CoinState>,
    pending_coin_spends: HashMap<Bytes32, CoinSpend>,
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
                reorg: watch::Sender::new(()),
            }),
            pending_coin_states: HashMap::new(),
            pending_coin_spends: HashMap::new(),
        }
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
        }
    }

    pub fn socket_addr(&self) -> SocketAddr {
        self.peer.socket_addr()
    }

    pub(crate) fn reorgs(&self) -> &watch::Sender<()> {
        &self.requests.reorg
    }

    pub(crate) fn same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.requests, &other.requests)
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

        Ok(self
            .request_coin_state(
                Duration::from_secs(5),
                vec![coin_id],
                None,
                genesis_challenge,
                false,
            )
            .await?
            .map_err(|_| WalletError::PeerMisbehaved)?
            .coin_states
            .into_iter()
            .next())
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
        if let Some(coin_spend) = self.pending_coin_spends.get(&coin_id) {
            return Ok(coin_spend.clone());
        }

        let coin_state = self.fetch_coin(coin_id, genesis_challenge).await?;
        let spent_height = coin_state.spent_height.ok_or(WalletError::PeerMisbehaved)?;
        let (puzzle_reveal, solution) = self.fetch_puzzle_solution(coin_id, spent_height).await?;
        Ok(CoinSpend::new(coin_state.coin, puzzle_reveal, solution))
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
        self.request_infallible::<RespondRemovePuzzleSubscriptions, _>(
            Duration::from_secs(10),
            RequestRemovePuzzleSubscriptions::new(None),
        )
        .await?;
        self.request_infallible::<RespondRemoveCoinSubscriptions, _>(
            Duration::from_secs(10),
            RequestRemoveCoinSubscriptions::new(None),
        )
        .await?;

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
        let header = self.header_info(height).await?;
        Ok((
            header.hash,
            header.timestamp.ok_or(WalletError::PeerMisbehaved)?,
        ))
    }

    /// Returns the timestamp of the block at the given height, or `None` if it isn't a
    /// transaction block and therefore has no timestamp.
    pub async fn block_timestamp_if_transaction_block(
        &self,
        height: u32,
    ) -> Result<Option<u64>, WalletError> {
        Ok(self.header_info(height).await?.timestamp)
    }

    pub async fn header_info(&self, height: u32) -> Result<HeaderInfo, WalletError> {
        let header_block = self
            .request_infallible::<RespondBlockHeader, _>(
                Duration::from_secs(5),
                RequestBlockHeader::new(height),
            )
            .await?
            .header_block;
        // The caller supplies the height. Bind the timestamp to the foliage
        // covered by the header hash. This doesn't require hashing a reward
        // chain proof, which the SDK can't do for v2 proofs without pos2.
        let transaction = header_block.foliage_transaction_block.as_ref();
        if header_block.height() != height
            || header_block.is_transaction_block() != transaction.is_some()
            || header_block.foliage.foliage_transaction_block_hash
                != transaction.map(|block| Bytes32::from(block.hash()))
        {
            return Err(WalletError::PeerMisbehaved);
        }

        let timestamp = transaction.map(|block| block.timestamp);

        Ok(HeaderInfo {
            hash: header_block.header_hash(),
            previous_hash: header_block.prev_header_hash(),
            timestamp,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{fmt::Debug, net::Ipv4Addr, time::Instant};

    use anyhow::Context;
    use chia_wallet_sdk::{
        chia::protocol::{HeaderBlock, ProtocolMessageTypes, PuzzleSolutionResponse},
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

    fn transaction_header() -> HeaderBlock {
        use chia_wallet_sdk::chia::protocol::{
            ClassgroupElement, Foliage, FoliageBlockData, FoliageTransactionBlock, PoolTarget,
            ProofOfSpace, RewardChainBlock, VDFInfo, VDFProof,
        };
        let zero = Bytes32::default();
        let proof = VDFProof::new(0, Bytes::default(), false);
        let vdf = VDFInfo::new(zero, 0, ClassgroupElement::default());
        let pos = ProofOfSpace::new(
            zero,
            None,
            Some(zero),
            PublicKey::default(),
            0,
            0,
            0,
            0,
            32,
            Bytes::default(),
        );
        let reward = RewardChainBlock::new(
            0,
            10,
            0,
            0,
            zero,
            pos,
            None,
            Signature::default(),
            vdf.clone(),
            None,
            Signature::default(),
            vdf,
            None,
            None,
            true,
        );
        let tx = FoliageTransactionBlock::new(zero, 1000, zero, zero, zero, zero);
        let foliage = Foliage::new(
            Bytes32::new([8; 32]),
            reward.hash().into(),
            FoliageBlockData::new(zero, PoolTarget::new(zero, 0), None, zero, zero),
            Signature::default(),
            Some(tx.hash().into()),
            Some(Signature::default()),
        );
        HeaderBlock::new(
            vec![],
            reward,
            None,
            proof.clone(),
            None,
            proof,
            None,
            foliage,
            Some(tx),
            Bytes::default(),
            None,
        )
    }

    #[tokio::test]
    async fn header_time_and_height_must_match_the_header() -> anyhow::Result<()> {
        let mut header = transaction_header();
        let (peer, mut node) = connect_to_test().await?;
        let mut read = async |height, block| {
            let response = RespondBlockHeader::new(block);
            let (result, sent) =
                tokio::join!(peer.header_info(height), answer_next(&mut node, &response));
            sent.unwrap();
            result
        };
        let info = read(10, header.clone()).await?;
        assert_eq!(info.hash, header.header_hash());
        assert_eq!(info.timestamp, Some(1000));
        assert_eq!(info.previous_hash, Bytes32::new([8; 32]));

        // Decoding a timestamp must also work with the v2 proof format.
        let mut v2 = header.clone();
        v2.reward_chain_block.proof_of_space.version = 1;
        assert_eq!(read(10, v2).await?.timestamp, Some(1000));
        assert!(matches!(
            read(9, header.clone()).await,
            Err(WalletError::PeerMisbehaved)
        ));

        let tx = header.foliage_transaction_block.take().unwrap();
        assert!(matches!(
            read(10, header.clone()).await,
            Err(WalletError::PeerMisbehaved)
        ));
        header
            .foliage_transaction_block
            .insert(tx.clone())
            .timestamp += 1;
        assert!(matches!(
            read(10, header.clone()).await,
            Err(WalletError::PeerMisbehaved)
        ));
        header.foliage_transaction_block = Some(tx);
        header.reward_chain_block.is_transaction_block = false;
        header.foliage.reward_block_hash = header.reward_chain_block.hash().into();
        assert!(matches!(
            read(10, header.clone()).await,
            Err(WalletError::PeerMisbehaved)
        ));
        header.foliage.foliage_transaction_block_hash = None;
        header.foliage.foliage_transaction_block_signature = None;
        assert!(matches!(
            read(10, header.clone()).await,
            Err(WalletError::PeerMisbehaved)
        ));
        header.foliage_transaction_block = None;
        assert_eq!(read(10, header).await?.timestamp, None);
        Ok(())
    }

    fn coin_state(parent_coin_info: Bytes32, amount: u64) -> CoinState {
        let coin = Coin::new(parent_coin_info, Bytes32::default(), amount);
        CoinState::new(coin, None, Some(1))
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
