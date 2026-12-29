use std::{
    cmp::Reverse,
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chia_streamable_macro::Streamable;
use chia_traits::Streamable;
use chia_wallet_sdk::{
    chia::protocol::{
        ChiaProtocolMessage, Handshake, Message, NewPeakWallet, NodeType, ProtocolMessageTypes,
        TimestampedPeerInfo,
    },
    client::{ClientError, Connector},
    prelude::*,
};
use futures_lite::StreamExt;
use futures_util::stream::FuturesUnordered;
use rand::RngExt;
use tokio::{
    sync::mpsc,
    time::{Instant, timeout},
};
use tracing::{debug, info, warn};

use crate::{SyncCommand, WalletError, WalletPeer};

use super::{
    MAX_PEER_LAG, PeerInfo, SubscriptionCleanup, SyncManager, dns::lookup_all,
    mempool_updates::MEMPOOL_UPDATES_CAPABILITY,
};

#[derive(Streamable)]
struct RequestPeersIntroducer {}

impl ChiaProtocolMessage for RequestPeersIntroducer {
    fn msg_type() -> ProtocolMessageTypes {
        ProtocolMessageTypes::RequestPeersIntroducer
    }
}

#[derive(Streamable)]
struct RespondPeersIntroducer {
    peer_list: Vec<TimestampedPeerInfo>,
}

impl ChiaProtocolMessage for RespondPeersIntroducer {
    fn msg_type() -> ProtocolMessageTypes {
        ProtocolMessageTypes::RespondPeersIntroducer
    }
}

/// Signals support for the second hard fork, as `HARD_FORK_2` in chia-blockchain's
/// `Capability` enum. A full node that has upgraded for the fork closes the connection of a
/// peer that doesn't advertise it, and older full nodes ignore it.
const HARD_FORK_2_CAPABILITY: u16 = 6;

/// Connects to a full node and performs the wallet protocol handshake. Unlike the SDK's
/// `connect_peer`, this opts into the mempool updates from CHIP-26.
///
/// TODO: Go back to `chia_wallet_sdk::client::connect_peer` once a released SDK version can
/// enable the mempool updates capability, and remove this.
async fn connect_peer(
    network_id: String,
    connector: Connector,
    socket_addr: SocketAddr,
    options: PeerOptions,
) -> Result<(Peer, mpsc::Receiver<Message>, bool), ClientError> {
    let (peer, receiver) = Peer::connect(socket_addr, connector, options).await?;
    handshake(peer, receiver, network_id, NodeType::FullNode).await
}

/// Performs the wallet protocol handshake with a peer of the given node type, and returns
/// whether the peer sends mempool updates.
async fn handshake(
    peer: Peer,
    mut receiver: mpsc::Receiver<Message>,
    network_id: String,
    node_type: NodeType,
) -> Result<(Peer, mpsc::Receiver<Message>, bool), ClientError> {
    peer.send(Handshake {
        network_id: network_id.clone(),
        protocol_version: "0.0.37".to_string(),
        software_version: "0.0.0".to_string(),
        server_port: 0,
        node_type: NodeType::Wallet,
        capabilities: vec![
            (1, "1".to_string()),
            (2, "1".to_string()),
            (3, "1".to_string()),
            (MEMPOOL_UPDATES_CAPABILITY, "1".to_string()),
            (HARD_FORK_2_CAPABILITY, "1".to_string()),
        ],
    })
    .await?;

    let Some(message) = receiver.recv().await else {
        return Err(ClientError::MissingHandshake);
    };

    if message.msg_type != ProtocolMessageTypes::Handshake {
        return Err(ClientError::InvalidResponse(
            vec![ProtocolMessageTypes::Handshake],
            message.msg_type,
        ));
    }

    let handshake = Handshake::from_bytes(&message.data)?;

    if handshake.node_type != node_type {
        return Err(ClientError::WrongNodeType(node_type, handshake.node_type));
    }

    if handshake.network_id != network_id {
        return Err(ClientError::WrongNetwork(network_id, handshake.network_id));
    }

    // Older nodes don't send mempool updates, even though they accept the capability.
    let mempool_updates = handshake
        .capabilities
        .contains(&(MEMPOOL_UPDATES_CAPABILITY, "1".to_string()));
    debug!(
        "Peer {} runs version {} and {} mempool updates",
        peer.socket_addr(),
        handshake.software_version,
        if mempool_updates {
            "sends"
        } else {
            "doesn't send"
        }
    );

    Ok((peer, receiver, mempool_updates))
}

impl SyncManager {
    pub(super) async fn clear_subscriptions(&self) {
        let mut futures = FuturesUnordered::new();

        for peer in self.state.lock().await.peers() {
            let ip = peer.socket_addr().ip();

            let puzzle_peer = peer.clone();

            futures.push(async move {
                if let Err(error) = puzzle_peer.unsubscribe().await {
                    debug!("Failed to clear subscriptions from {ip}: {error}");
                }
            });
        }

        while let Some(()) = futures.next().await {}
    }

    pub(super) async fn dns_discovery(&mut self) -> bool {
        let addrs = lookup_all(
            &self.network.dns_introducers(),
            self.network.default_port,
            self.options.timeouts.dns,
            self.options.dns_batch_size,
        )
        .await;

        if addrs.is_empty() {
            return false;
        }

        for addrs in addrs.chunks(self.options.connection_batch_size) {
            if self.connect_batch(addrs, false, false).await {
                break;
            }
        }

        true
    }

    pub(super) async fn introducer_discovery(&mut self) {
        info!(
            "Looking up non-DNS introducers {}",
            self.network.peer_introducers().join(", ")
        );

        let mut futures = FuturesUnordered::new();

        for host in self.network.peer_introducers() {
            let introducer_timeout = self.options.timeouts.introducer;
            let port = self.network.default_port;
            let connector = self.connector.clone();
            let network_id = self.network.network_id();

            futures.push(async move {
                let host_clone = host.clone();

                let result = timeout(introducer_timeout, async move {
                    let (peer, receiver) = Peer::connect_full_uri(
                        &format!("wss://{host_clone}:{port}/ws"),
                        connector,
                        PeerOptions::default(),
                    )
                    .await?;

                    let (peer, _receiver, _) =
                        handshake(peer, receiver, network_id, NodeType::Introducer).await?;

                    let peer_list = peer
                        .request_infallible::<RespondPeersIntroducer, _>(RequestPeersIntroducer {})
                        .await?
                        .peer_list;

                    Result::<_, WalletError>::Ok((peer.socket_addr().ip(), peer_list))
                })
                .await;

                (host, result)
            });
        }

        while let Some((host, result)) = futures.next().await {
            match result {
                Ok(Ok((ip, peer_list))) => {
                    self.handle_peer_list(None, peer_list, ip, false).await;
                }
                Ok(Err(error)) => {
                    debug!("Failed to request peers from {host}: {error}");
                }
                Err(_timeout) => {
                    debug!("Timeout requesting peers from {host}");
                }
            }
        }
    }

    pub(super) async fn peer_discovery(&mut self) -> bool {
        let peers = self.state.lock().await.peers();

        if peers.is_empty() {
            warn!("No existing peers to request new peers from");
            return false;
        }

        let mut futures = FuturesUnordered::new();

        for peer in peers {
            let ip = peer.socket_addr().ip();
            futures.push(async move {
                let result = peer.request_peers().await.map(|result| result.peer_list);
                (ip, result)
            });
        }

        let start = SystemTime::now();
        let since_the_epoch = start
            .duration_since(UNIX_EPOCH)
            .expect("Time went backwards");
        let timestamp = since_the_epoch.as_secs();

        while let Some((ip, result)) = futures.next().await {
            match result {
                Ok(peer_list) => {
                    if self
                        .handle_peer_list(Some(timestamp), peer_list, ip, true)
                        .await
                    {
                        return true;
                    }
                }
                Err(error) => {
                    debug!("Failed to request peers from {}: {}", ip, error);
                    self.state.lock().await.ban(
                        ip,
                        Duration::from_mins(5),
                        "failed to request peers",
                    );
                }
            }
        }

        false
    }

    async fn handle_peer_list(
        &mut self,
        timestamp: Option<u64>,
        mut peer_list: Vec<TimestampedPeerInfo>,
        ip: IpAddr,
        ban: bool,
    ) -> bool {
        if let Some(timestamp) = timestamp {
            peer_list
                .retain(|item| item.timestamp >= timestamp - self.options.max_peer_age_seconds);
        }

        if !peer_list.is_empty() {
            info!("Received {} recent peers from {}", peer_list.len(), ip);
        }

        if timestamp.is_some() {
            peer_list.sort_by_key(|item| Reverse(item.timestamp));
        }

        let mut addrs = Vec::new();

        for item in peer_list {
            let Some(new_ip) = IpAddr::from_str(&item.host).ok() else {
                debug!("Invalid IP address in peer list");

                if ban {
                    self.state.lock().await.ban(
                        ip,
                        Duration::from_mins(5),
                        "invalid ip in peer list",
                    );
                }

                break;
            };
            addrs.push(SocketAddr::new(new_ip, self.network.default_port));
        }

        for addrs in addrs.chunks(self.options.connection_batch_size) {
            if self.connect_batch(addrs, false, false).await {
                return true;
            }
        }

        false
    }

    pub(super) async fn connect_batch(
        &mut self,
        addrs: &[SocketAddr],
        force: bool,
        user_managed: bool,
    ) -> bool {
        let mut futures = FuturesUnordered::new();

        for &socket_addr in addrs {
            let state = self.state.lock().await;
            if state.is_connected(socket_addr.ip()) || state.is_banned(socket_addr.ip()) {
                continue;
            }
            drop(state);

            let network_id = self.network.network_id();
            let connector = self.connector.clone();
            let duration = self.options.timeouts.connection;

            futures.push(async move {
                let result = timeout(
                    duration,
                    connect_peer(network_id, connector, socket_addr, PeerOptions::default()),
                )
                .await;
                (socket_addr, result)
            });
        }

        while let Some((socket_addr, result)) = futures.next().await {
            match result {
                Ok(Ok((peer, receiver, mempool_updates))) => {
                    let ip = peer.socket_addr().ip();

                    if self.try_add_peer(peer, receiver, force, user_managed).await {
                        if mempool_updates {
                            self.state.lock().await.set_sends_mempool_updates(ip);
                        }

                        if self.check_peer_count().await {
                            return true;
                        }
                    } else if !force {
                        self.state.lock().await.ban(
                            socket_addr.ip(),
                            Duration::from_mins(10),
                            "could not add peer",
                        );
                    }
                }
                Ok(Err(error)) => {
                    debug!("Failed to connect to peer {socket_addr}: {error}");
                    if !force {
                        self.state.lock().await.ban(
                            socket_addr.ip(),
                            Duration::from_mins(10),
                            "failed to connect",
                        );
                    }
                }
                Err(_timeout) => {
                    debug!("Connection to peer {socket_addr} timed out");
                    if !force {
                        self.state.lock().await.ban(
                            socket_addr.ip(),
                            Duration::from_mins(10),
                            "connection timed out",
                        );
                    }
                }
            }
        }

        self.check_peer_count().await
    }

    async fn check_peer_count(&mut self) -> bool {
        self.state.lock().await.peer_count() >= self.options.target_peers
    }

    pub(crate) async fn try_add_peer(
        &mut self,
        peer: Peer,
        mut receiver: mpsc::Receiver<Message>,
        force: bool,
        user_managed: bool,
    ) -> bool {
        let Ok(Some(message)) = timeout(self.options.timeouts.initial_peak, receiver.recv()).await
        else {
            debug!(
                "Timeout receiving NewPeakWallet message from peer {}",
                peer.socket_addr()
            );
            return false;
        };

        if message.msg_type != ProtocolMessageTypes::NewPeakWallet {
            debug!(
                "Received unexpected message from peer {}",
                peer.socket_addr()
            );
            return false;
        }

        let Ok(message) = NewPeakWallet::from_bytes(&message.data) else {
            debug!(
                "Invalid NewPeakWallet message from peer {}",
                peer.socket_addr()
            );
            return false;
        };

        let ip = peer.socket_addr().ip();
        let sender = self.command_sender.clone();

        let mut state = self.state.lock().await;

        if !force && state.peer_count() >= self.options.target_peers {
            debug!(
                "Peer {} is trying to connect when we have enough peers",
                peer.socket_addr()
            );
            return false;
        } else if force && state.peer_count() >= self.options.target_peers {
            let mut peers = state.peers_with_heights();
            let mut rng = rand::rng();

            // Sort so user managed are deprioritized, then by height, then randomly
            let mut peer_rng = HashMap::new();

            for (peer, _) in &peers {
                peer_rng.insert(peer.socket_addr(), rng.random_range(0..100));
            }

            peers.sort_by_key(|(peer, height)| {
                let peer_info = state.peer(peer.socket_addr().ip()).expect("peer not found");
                (
                    peer_info.user_managed,
                    *height,
                    peer_rng[&peer.socket_addr()],
                )
            });

            let count = state.peer_count() - self.options.target_peers + 1;

            debug!("Removing {} peers to make room for new peer", count);

            for peer in peers.iter().take(count) {
                state.remove_peer(peer.0.socket_addr().ip());
            }
        }

        // Peers' claimed peaks aren't verified, so the new peer is only compared with the peak
        // most peers agree on, and can't get existing peers dropped by claiming a high one.
        if state.is_behind(message.height) {
            debug!(
                "Peer {} is behind by more than {MAX_PEER_LAG} blocks, disconnecting",
                peer.socket_addr()
            );
            return false;
        }

        // Peers that are behind are disconnected rather than banned, so they can reconnect
        // once they catch up.
        for ip in state.peers_behind(message.height) {
            debug!("Peer {ip} is behind by more than {MAX_PEER_LAG} blocks, disconnecting");
            state.remove_peer(ip);
        }

        state.add_peer(PeerInfo {
            peer: WalletPeer::new(peer),
            claimed_peak: message.height,
            header_hash: message.header_hash,
            last_peak_at: Instant::now(),
            user_managed,
            sends_mempool_updates: false,
            subscription_cleanup: SubscriptionCleanup::Ready,
            receive_message_task: tokio::spawn(async move {
                while let Some(message) = receiver.recv().await {
                    debug!("Received message from peer {}: {:?}", ip, message.msg_type);

                    if sender
                        .send(SyncCommand::HandleMessage { ip, message })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }

                sender.send(SyncCommand::ConnectionClosed(ip)).await.ok();
            }),
        });

        true
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use futures_util::SinkExt;
    use test_log::test;
    use tokio::{net::TcpListener, sync::oneshot};
    use tokio_tungstenite::{accept_async, connect_async, tungstenite::Message as WsMessage};

    use super::*;

    /// Handshakes with a local node that answers with `node_capabilities`, and returns the
    /// capabilities the wallet sent and whether it thinks the node sends mempool updates.
    async fn handshake_with(
        node_capabilities: Vec<(u16, String)>,
    ) -> anyhow::Result<(Vec<(u16, String)>, bool)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let (capabilities_sender, capabilities_receiver) = oneshot::channel();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut ws = accept_async(stream).await?;

            let Some(Ok(message)) = ws.next().await else {
                anyhow::bail!("missing handshake");
            };
            let handshake =
                Handshake::from_bytes(&Message::from_bytes(&message.into_data())?.data)?;
            capabilities_sender
                .send(handshake.capabilities.clone())
                .ok();

            let response = Message {
                msg_type: ProtocolMessageTypes::Handshake,
                id: None,
                data: Handshake {
                    node_type: NodeType::FullNode,
                    capabilities: node_capabilities,
                    ..handshake
                }
                .to_bytes()?
                .into(),
            };
            ws.send(WsMessage::Binary(response.to_bytes()?.into()))
                .await?;

            // Keeps the connection open until the client is done with it.
            while ws.next().await.is_some() {}
            anyhow::Ok(())
        });

        let (ws, _) = connect_async(format!("ws://{addr}")).await?;
        let (peer, receiver) = Peer::from_websocket(ws, PeerOptions::default())?;
        let (_peer, _receiver, sends_mempool_updates) =
            handshake(peer, receiver, "testnet11".to_string(), NodeType::FullNode).await?;

        Ok((capabilities_receiver.await?, sends_mempool_updates))
    }

    #[test(tokio::test)]
    async fn handshake_opts_into_mempool_updates() -> anyhow::Result<()> {
        let base = vec![
            (1, "1".to_string()),
            (2, "1".to_string()),
            (3, "1".to_string()),
        ];
        let mut current = base.clone();
        current.push((MEMPOOL_UPDATES_CAPABILITY, "1".to_string()));

        let (sent, sends_mempool_updates) = handshake_with(current).await?;
        assert!(sent.contains(&(MEMPOOL_UPDATES_CAPABILITY, "1".to_string())));
        assert!(sends_mempool_updates);

        // Nodes from before CHIP-26 don't advertise it, and never send mempool updates.
        let (_, sends_mempool_updates) = handshake_with(base.clone()).await?;
        assert!(!sends_mempool_updates);

        // Nor does a node that advertises it as unsupported.
        let mut disabled = base;
        disabled.push((MEMPOOL_UPDATES_CAPABILITY, "0".to_string()));
        let (_, sends_mempool_updates) = handshake_with(disabled).await?;
        assert!(!sends_mempool_updates);

        Ok(())
    }

    #[test(tokio::test)]
    async fn handshake_advertises_hard_fork_2() -> anyhow::Result<()> {
        // A node upgraded for the second hard fork drops a wallet that doesn't advertise it.
        let (sent, _) = handshake_with(vec![(1, "1".to_string())]).await?;
        assert!(sent.contains(&(HARD_FORK_2_CAPABILITY, "1".to_string())));

        Ok(())
    }
}
