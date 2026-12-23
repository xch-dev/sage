use std::{
    collections::HashSet,
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use chia_traits::Streamable;
use chia_wallet_sdk::{
    chia::protocol::{
        CoinStateUpdate, MempoolItemsAdded, MempoolItemsRemoved, Message, NewPeakWallet,
        ProtocolMessageTypes,
    },
    client::{ClientError, Connector},
    prelude::*,
};
use futures_lite::future::poll_once;
use indexmap::IndexMap;
use itertools::Itertools;
use mempool_updates::{
    AnnouncedMempoolItem, FinalRemovals, MAX_PENDING_MEMPOOL_ITEMS, MEMPOOL_RETRY_DELAYS,
    MempoolLookup, UnfinishedLookups, discover_mempool_items, remove_mempool_items,
};
use sage_config::Network;
use tokio::{
    sync::{Mutex, mpsc},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tracing::{debug, info, warn};

use crate::{
    BlockTimeQueue, CatQueue, NftUriQueue, OfferQueue, PuzzleQueue, TransactionQueue,
    VaultOperationQueue, VaultWatchQueue, Wallet, WalletError,
};

mod dns;
mod mempool_source;
mod mempool_updates;
mod options;
mod peer_discovery;
mod peer_state;
mod sync_command;
mod sync_event;
mod wallet_sync;

pub use mempool_source::*;
pub use options::*;
pub use peer_state::*;
pub use sync_command::*;
pub use sync_event::*;
pub use wallet_sync::*;

pub struct SyncManager {
    options: SyncOptions,
    state: Arc<Mutex<PeerState>>,
    wallet: Option<Arc<Wallet>>,
    network: Network,
    connector: Connector,
    event_sender: mpsc::Sender<SyncEvent>,
    command_sender: mpsc::Sender<SyncCommand>,
    command_receiver: mpsc::Receiver<SyncCommand>,
    initial_wallet_sync: InitialWalletSync,
    puzzle_lookup_task: Option<JoinHandle<Result<(), WalletError>>>,
    cat_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    nft_uri_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    transaction_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    offer_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    vault_operation_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    vault_watch_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    blocktime_queue_task: Option<JoinHandle<Result<(), WalletError>>>,
    mempool_discovery_task: Option<JoinHandle<UnfinishedLookups>>,
    pending_coin_subscriptions: Vec<Bytes32>,
    pending_puzzle_subscriptions: Vec<Bytes32>,
    /// Transactions announced by peers, by id, and when to look each one up. They're looked up
    /// once the initial sync has finished, so that the coins they spend and the derivations they
    /// pay to are already known. New ones are due right away, and ones that weren't found are
    /// due again after a backoff.
    mempool_queue: IndexMap<Bytes32, (Instant, MempoolLookup)>,
    /// The transactions the running discovery batch is looking up. One that leaves the mempool
    /// in the meantime, for any reason, is taken out, so its lookup isn't tried again.
    mempool_in_flight: HashSet<Bytes32>,
    final_mempool_removals: FinalRemovals,
    /// Where announced transactions are fetched from, or `None` if the network has nowhere.
    mempool_source: Option<Arc<dyn MempoolSource>>,
    /// When the wallet can be synced again after a local error, such as a failed database
    /// write. Retrying right away would likely fail the same way.
    retry_sync_at: Option<Instant>,
}

/// How long to wait before syncing again after a local error.
const LOCAL_ERROR_RETRY_DELAY: Duration = Duration::from_secs(10);

impl fmt::Debug for SyncManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncManager").finish()
    }
}

#[derive(Default)]
enum InitialWalletSync {
    #[default]
    Idle,
    Syncing {
        ip: IpAddr,
        task: JoinHandle<Result<(), WalletError>>,
    },
    Subscribed(IpAddr),
}

impl Drop for SyncManager {
    fn drop(&mut self) {
        if let InitialWalletSync::Syncing { task, .. } = &mut self.initial_wallet_sync {
            task.abort();
        }
        if let Some(task) = &mut self.puzzle_lookup_task {
            task.abort();
        }
        if let Some(task) = &mut self.cat_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.nft_uri_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.transaction_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.offer_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.vault_operation_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.vault_watch_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.blocktime_queue_task {
            task.abort();
        }
        if let Some(task) = &mut self.mempool_discovery_task {
            task.abort();
        }
    }
}

/// Tests never look anything up with the real Coinset API, and set their own source instead.
fn default_mempool_source(
    options: &SyncOptions,
    network: &Network,
) -> Option<Arc<dyn MempoolSource>> {
    if options.testing {
        None
    } else {
        coinset_mempool(network)
    }
}

impl SyncManager {
    pub fn new(
        options: SyncOptions,
        state: Arc<Mutex<PeerState>>,
        wallet: Option<Arc<Wallet>>,
        network: Network,
        connector: Connector,
    ) -> (Self, mpsc::Sender<SyncCommand>, mpsc::Receiver<SyncEvent>) {
        let (command_sender, command_receiver) = mpsc::channel(100);
        let (event_sender, event_receiver) = mpsc::channel(100);

        let manager = Self {
            mempool_source: default_mempool_source(&options, &network),
            options,
            state,
            wallet,
            network,
            connector,
            event_sender,
            command_sender: command_sender.clone(),
            command_receiver,
            initial_wallet_sync: InitialWalletSync::Idle,
            puzzle_lookup_task: None,
            cat_queue_task: None,
            nft_uri_queue_task: None,
            transaction_queue_task: None,
            offer_queue_task: None,
            vault_operation_queue_task: None,
            vault_watch_queue_task: None,
            blocktime_queue_task: None,
            mempool_discovery_task: None,
            pending_coin_subscriptions: Vec::new(),
            pending_puzzle_subscriptions: Vec::new(),
            mempool_queue: IndexMap::new(),
            mempool_in_flight: HashSet::new(),
            final_mempool_removals: FinalRemovals::default(),
            retry_sync_at: None,
        };

        (manager, command_sender, event_receiver)
    }

    pub async fn sync(mut self) {
        loop {
            self.process_commands().await;
            self.update().await;
            self.subscribe().await;
            self.start_mempool_discovery();
            sleep(self.options.timeouts.sync_delay).await;
        }
    }

    async fn process_commands(&mut self) {
        while let Ok(command) = self.command_receiver.try_recv() {
            match command {
                SyncCommand::SwitchWallet { wallet, delta_sync } => {
                    self.switch_wallet(wallet, delta_sync).await;
                }
                SyncCommand::SwitchNetwork(network) => {
                    let is_different_network = self.network.network_id() != network.network_id()
                        || self.network.genesis_challenge != network.genesis_challenge
                        || self.network.default_port != network.default_port;

                    // Settings that don't change which network this is, such as whether silent
                    // peers are dropped, still have to take effect.
                    self.network = *network;
                    self.mempool_source = default_mempool_source(&self.options, &self.network);

                    if is_different_network {
                        self.state.lock().await.reset();
                        self.abort_wallet_tasks().await;
                        self.retry_sync_at = None;
                        let _ = self
                            .event_sender
                            .send(SyncEvent::NetworkChanged {
                                network_id: self.network.network_id(),
                            })
                            .await;
                    }
                }
                SyncCommand::HandleMessage { ip, message } => {
                    if let Err(error) = self.handle_message(ip, message).await {
                        warn!("Failed to handle message from {ip}: {error}");
                        self.handle_sync_error(ip, &error, "failed to handle message")
                            .await;
                    }
                }
                SyncCommand::ConnectPeer { ip, user_managed } => {
                    self.connect_batch(
                        &[SocketAddr::new(ip, self.network.default_port)],
                        true,
                        user_managed,
                    )
                    .await;
                }
                SyncCommand::AddPeer { peer, receiver } => {
                    self.try_add_peer(peer, receiver, true, false).await;
                }
                SyncCommand::SubscribeCoins { coin_ids } => {
                    self.pending_coin_subscriptions.extend(coin_ids);
                }
                SyncCommand::SubscribePuzzles { puzzle_hashes } => {
                    self.pending_puzzle_subscriptions.extend(puzzle_hashes);
                }
                SyncCommand::ConnectionClosed(ip) => {
                    self.state.lock().await.remove_peer(ip);
                    debug!("Peer {ip} disconnected");
                }
                SyncCommand::SetTargetPeers(target_peers) => {
                    self.options.target_peers = target_peers;
                }
                SyncCommand::SetDiscoverPeers(discover_peers) => {
                    self.options.discover_peers = discover_peers;
                }
                SyncCommand::SetMempoolDiscovery(mempool_discovery) => {
                    self.set_mempool_discovery(mempool_discovery);
                }
            }
        }
    }

    async fn switch_wallet(&mut self, wallet: Option<Arc<Wallet>>, delta_sync: bool) {
        let previous_fingerprint = self.wallet.as_ref().map(|wallet| wallet.fingerprint);
        let fingerprint = wallet.as_ref().map(|wallet| wallet.fingerprint);

        // The sync has to end first, since it would keep subscribing otherwise.
        self.abort_wallet_tasks().await;
        self.clear_subscriptions().await;

        // Queued subscriptions belong to the previous wallet. Syncing them under the
        // new one would put its coin states in the wrong database.
        self.pending_coin_subscriptions.clear();
        self.pending_puzzle_subscriptions.clear();

        self.wallet = wallet;
        self.options.delta_sync = delta_sync;

        // The delay after a local error was for the previous wallet.
        self.retry_sync_at = None;

        if previous_fingerprint != fingerprint {
            let _ = self
                .event_sender
                .send(SyncEvent::WalletChanged { fingerprint })
                .await;
        }
    }

    async fn subscribe(&mut self) {
        if self.pending_coin_subscriptions.is_empty()
            && self.pending_puzzle_subscriptions.is_empty()
        {
            return;
        }

        let InitialWalletSync::Subscribed(ip) = self.initial_wallet_sync else {
            return;
        };

        let Some(peer) = self
            .state
            .lock()
            .await
            .peer(ip)
            .map(|info| info.peer.clone())
        else {
            return;
        };

        let Some(wallet) = self.wallet.as_ref() else {
            return;
        };

        if let Err(error) = add_new_subscriptions(
            wallet,
            &peer,
            self.pending_coin_subscriptions.clone(),
            self.pending_puzzle_subscriptions.clone(),
            self.event_sender.clone(),
            self.command_sender.clone(),
        )
        .await
        {
            warn!("Failed to add new subscriptions: {error}");

            // The pending subscriptions are kept either way, and added once the wallet is
            // subscribed again.
            self.handle_sync_error(ip, &error, "failed to add new subscriptions")
                .await;
        } else {
            self.pending_coin_subscriptions.clear();
            self.pending_puzzle_subscriptions.clear();
        }
    }

    /// The peer the wallet is syncing from or subscribed to, if any.
    fn sync_peer_ip(&self) -> Option<IpAddr> {
        match self.initial_wallet_sync {
            InitialWalletSync::Idle => None,
            InitialWalletSync::Syncing { ip, .. } | InitialWalletSync::Subscribed(ip) => Some(ip),
        }
    }

    /// Handles an error syncing with or handling a message from the peer at `ip`. If the peer
    /// caused it, the peer is banned, and the wallet syncs with another one. Otherwise the error
    /// is local, such as a failed database write, and what it lost is synced again from the last
    /// peak once [`LOCAL_ERROR_RETRY_DELAY`] has passed. The peer did nothing wrong, so it stays
    /// connected and can be chosen again.
    async fn handle_sync_error(&mut self, ip: IpAddr, error: &WalletError, reason: &str) {
        if !error.is_peer_fault() {
            self.retry_sync_later().await;
            return;
        }

        self.state
            .lock()
            .await
            .ban(ip, Duration::from_mins(5), reason);

        if self.sync_peer_ip() == Some(ip) {
            self.stop_sync().await;
        }
    }

    /// Stops syncing, and syncs again from the last peak once [`LOCAL_ERROR_RETRY_DELAY`] has
    /// passed, after an error that wasn't the peer's fault.
    async fn retry_sync_later(&mut self) {
        self.delay_sync();
        self.stop_sync().await;
    }

    fn delay_sync(&mut self) {
        self.retry_sync_at = Some(Instant::now() + LOCAL_ERROR_RETRY_DELAY);
    }

    /// Stops the initial sync or subscription, if there is one, so the wallet syncs again.
    async fn stop_sync(&mut self) {
        match std::mem::take(&mut self.initial_wallet_sync) {
            InitialWalletSync::Idle => return,
            InitialWalletSync::Syncing { task, .. } => task.abort(),
            InitialWalletSync::Subscribed(_) => {}
        }

        self.event_sender.send(SyncEvent::Stop).await.ok();
    }

    /// The source to fetch announced transactions from, if mempool discovery is turned on and
    /// the network has one.
    fn active_mempool_source(&self) -> Option<&Arc<dyn MempoolSource>> {
        if !self.options.mempool_discovery {
            return None;
        }
        self.mempool_source.as_ref()
    }

    fn set_mempool_discovery(&mut self, mempool_discovery: bool) {
        self.options.mempool_discovery = mempool_discovery;

        // Nothing more is looked up once it's turned off. Transactions it misses are announced
        // again the next time the wallet subscribes, if it's turned back on.
        if !mempool_discovery {
            self.abort_mempool_discovery();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_mempool_source(&mut self, mempool_source: Option<Arc<dyn MempoolSource>>) {
        self.mempool_source = mempool_source;
    }

    fn queue_mempool_items(&mut self, ip: IpAddr, transaction_ids: Vec<Bytes32>) {
        info!(
            "Peer {ip} announced {} mempool items for the wallet",
            transaction_ids.len()
        );

        if self.active_mempool_source().is_none() {
            debug!("Mempool discovery is off, so the announced items aren't looked up");
            return;
        }

        let now = Instant::now();

        for transaction_id in transaction_ids {
            // It's already queued, waiting to be looked up again, or being looked up.
            if self.mempool_queue.contains_key(&transaction_id)
                || self.mempool_in_flight.contains(&transaction_id)
            {
                continue;
            }

            if self.mempool_queue.len() + self.mempool_in_flight.len() >= MAX_PENDING_MEMPOOL_ITEMS
            {
                debug!("Too many pending mempool items, ignoring the rest from peer {ip}");
                break;
            }

            let item = AnnouncedMempoolItem { ip, transaction_id };
            self.mempool_queue
                .insert(transaction_id, (now, MempoolLookup { item, misses: 0 }));
        }
    }

    /// Stops the running discovery batch and drops everything queued.
    fn abort_mempool_discovery(&mut self) {
        if let Some(task) = self.mempool_discovery_task.take() {
            task.abort();
        }
        self.mempool_queue.clear();
        self.mempool_in_flight.clear();
    }

    /// Drops lookups of transactions that left the mempool, including ones the running batch
    /// is doing, so they aren't tried again.
    fn forget_mempool_items(&mut self, transaction_ids: &HashSet<Bytes32>) {
        self.mempool_queue
            .retain(|transaction_id, _| !transaction_ids.contains(transaction_id));
        self.mempool_in_flight
            .retain(|transaction_id| !transaction_ids.contains(transaction_id));
    }

    /// Queues another lookup of each transaction from the batch that wasn't found, after a
    /// backoff, until it has been tried as many times as there are retry delays. Lookups that
    /// were deferred without being tried keep their count.
    fn retry_mempool_lookups(&mut self, unfinished: UnfinishedLookups, now: Instant) {
        let missed = unfinished.missed.into_iter().map(|lookup| (lookup, true));
        let deferred = unfinished
            .deferred
            .into_iter()
            .map(|lookup| (lookup, false));

        for (lookup, tried) in missed.chain(deferred) {
            let transaction_id = lookup.item.transaction_id;

            // It left the mempool while it was being looked up, so it won't be found.
            if !self.mempool_in_flight.remove(&transaction_id) {
                continue;
            }

            let misses = if tried {
                lookup.misses + 1
            } else {
                lookup.misses
            };

            let Some(&delay) = MEMPOOL_RETRY_DELAYS.get(misses.saturating_sub(1)) else {
                info!(
                    "Giving up on mempool item {transaction_id}, which wasn't found after \
                     {misses} lookups"
                );
                continue;
            };

            if self.mempool_queue.len() + self.mempool_in_flight.len() >= MAX_PENDING_MEMPOOL_ITEMS
            {
                debug!("Too many pending mempool items, not looking up {transaction_id} again");
                continue;
            }

            if tried {
                info!(
                    "Mempool item {transaction_id} wasn't found, looking it up again in {}s",
                    delay.as_secs()
                );
            }

            self.mempool_queue.insert(
                transaction_id,
                (
                    now + delay,
                    MempoolLookup {
                        item: lookup.item,
                        misses,
                    },
                ),
            );
        }
    }

    /// Handles the end of a discovery batch.
    fn finish_mempool_discovery(&mut self, unfinished: UnfinishedLookups, now: Instant) {
        self.retry_mempool_lookups(unfinished, now);
        self.mempool_in_flight.clear();
    }

    fn start_mempool_discovery(&mut self) {
        self.start_mempool_discovery_at(Instant::now());
    }

    fn start_mempool_discovery_at(&mut self, now: Instant) {
        if self.mempool_discovery_task.is_some()
            || !self.mempool_queue.values().any(|(due, _)| *due <= now)
        {
            return;
        }

        // Until the initial sync finishes, the wallet may not know the coins a transaction
        // spends, or have derived the addresses it pays to.
        if !matches!(self.initial_wallet_sync, InitialWalletSync::Subscribed(_)) {
            return;
        }

        let Some(wallet) = self.wallet.clone() else {
            return;
        };

        let Some(mempool_source) = self.active_mempool_source().cloned() else {
            self.abort_mempool_discovery();
            return;
        };

        let mut lookups = Vec::new();
        self.mempool_queue.retain(|_, (due, lookup)| {
            if *due <= now {
                lookups.push(*lookup);
                false
            } else {
                true
            }
        });

        self.mempool_in_flight = lookups
            .iter()
            .map(|lookup| lookup.item.transaction_id)
            .collect();

        // Removals that arrived before now were applied to the queue, so only ones that
        // arrive during this batch matter to it.
        self.final_mempool_removals
            .lock()
            .expect("final removals lock")
            .clear();

        self.mempool_discovery_task = Some(tokio::spawn(discover_mempool_items(
            wallet,
            self.state.clone(),
            mempool_source,
            lookups,
            self.final_mempool_removals.clone(),
            self.event_sender.clone(),
            self.command_sender.clone(),
        )));
    }

    async fn abort_wallet_tasks(&mut self) {
        if let InitialWalletSync::Syncing { task, .. } =
            std::mem::take(&mut self.initial_wallet_sync)
        {
            task.abort();
            task.await.ok();
        }
        if let Some(task) = self.puzzle_lookup_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.cat_queue_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.nft_uri_queue_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.transaction_queue_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.offer_queue_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.vault_operation_queue_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.vault_watch_queue_task.take() {
            task.abort();
        }
        if let Some(task) = &mut self.blocktime_queue_task.take() {
            task.abort();
        }
        self.abort_mempool_discovery();
    }

    async fn handle_message(&mut self, ip: IpAddr, message: Message) -> Result<(), WalletError> {
        match message.msg_type {
            ProtocolMessageTypes::NewPeakWallet => {
                let message =
                    NewPeakWallet::from_bytes(&message.data).map_err(ClientError::from)?;

                let previous_peak = {
                    let mut state = self.state.lock().await;
                    let previous_peak = state.peak_of(ip).map(|(height, _)| height);
                    state.update_peak(ip, message.height, message.header_hash);
                    previous_peak
                };

                // When the chain is extended, the fork point is the previous peak. A fork point
                // below it means blocks were rolled back, so handle mappings verified against
                // them must be verified again. The peer can only have rolled back blocks up to
                // its previous peak, so a lagging peer doesn't affect anything verified above.
                if let Some(wallet) = self.wallet.as_ref()
                    && let Some(previous_peak) = previous_peak
                    && message.fork_point_with_previous_peak < previous_peak
                {
                    let fork = message.fork_point_with_previous_peak;
                    if let Err(error) = wallet
                        .shared_db
                        .invalidate_xchandles_between(fork, previous_peak)
                        .await
                    {
                        warn!("Failed to invalidate handle mappings after a reorg: {error}");
                    }
                    if self.sync_peer_ip() == Some(ip) {
                        let peer = self
                            .state
                            .lock()
                            .await
                            .peer(ip)
                            .map(|info| info.peer.clone());
                        if let Some(peer) = peer {
                            replay_partial_offers(
                                wallet,
                                &peer,
                                Some(fork),
                                None,
                                &self.event_sender,
                            )
                            .await?;

                            if wallet.follow_vault(&peer, Some(fork)).await? {
                                self.event_sender.send(SyncEvent::VaultUpdated).await.ok();
                            }
                        }
                    }
                }
            }
            ProtocolMessageTypes::CoinStateUpdate => {
                let message =
                    CoinStateUpdate::from_bytes(&message.data).map_err(ClientError::from)?;

                // The wallet only subscribes with the sync peer, so other peers have no reason
                // to send coin states. Their updates aren't trusted, since any connected peer
                // could otherwise write coin states into the wallet.
                if self.sync_peer_ip() != Some(ip) {
                    debug!("Ignoring coin state update from peer {ip}, which isn't the sync peer");
                    return Ok(());
                }

                if let Some(wallet) = self.wallet.as_ref() {
                    let unspent_count = message
                        .items
                        .iter()
                        .filter(|item| item.spent_height.is_none())
                        .count();

                    // A reorg can only be noticed if the vault's coins stay subscribed to.
                    let mut vault_coin_ids = HashSet::new();
                    for item in &message.items {
                        if wallet.is_vault_coin(item.coin).await? {
                            vault_coin_ids.insert(item.coin.coin_id());
                        }
                    }

                    let spent_coin_ids = message
                        .items
                        .iter()
                        .filter(|item| item.spent_height.is_some())
                        .map(|item| item.coin.coin_id())
                        .filter(|coin_id| !vault_coin_ids.contains(coin_id))
                        .collect_vec();

                    let spent_count = spent_coin_ids.len();

                    // The peer is cloned out so the peer state isn't locked while waiting on it.
                    let subscribed_peer = if spent_coin_ids.is_empty() {
                        None
                    } else if let InitialWalletSync::Subscribed(ip) = self.initial_wallet_sync {
                        self.state
                            .lock()
                            .await
                            .peer(ip)
                            .map(|info| info.peer.clone())
                    } else {
                        None
                    };

                    if let Some(peer) = subscribed_peer {
                        // TODO: Handle cases
                        peer.unsubscribe_coins(spent_coin_ids).await.ok();
                    }

                    incremental_sync(
                        wallet,
                        message.items,
                        true,
                        &self.event_sender,
                        &self.command_sender,
                    )
                    .await?;

                    if !vault_coin_ids.is_empty() {
                        let peer = self
                            .state
                            .lock()
                            .await
                            .peer(ip)
                            .map(|info| info.peer.clone());

                        if let Some(peer) = peer
                            && wallet.follow_vault(&peer, None).await?
                        {
                            self.event_sender.send(SyncEvent::VaultUpdated).await.ok();
                        }
                    }

                    info!(
                        "Received {} unspent coins, {} spent coins, and synced to peak {} with header hash {}",
                        unspent_count, spent_count, message.height, message.peak_hash
                    );
                } else {
                    debug!("Received coin state update but no database to update");
                }
            }
            ProtocolMessageTypes::MempoolItemsAdded => {
                let message =
                    MempoolItemsAdded::from_bytes(&message.data).map_err(ClientError::from)?;
                self.queue_mempool_items(ip, message.transaction_ids);
            }
            ProtocolMessageTypes::MempoolItemsRemoved => {
                let message =
                    MempoolItemsRemoved::from_bytes(&message.data).map_err(ClientError::from)?;

                // An item that's still waiting to be fetched would only be removed again.
                let removed: HashSet<Bytes32> = message
                    .removed_items
                    .iter()
                    .map(|item| item.transaction_id)
                    .collect();
                self.forget_mempool_items(&removed);

                if let Some(wallet) = self.wallet.as_ref() {
                    remove_mempool_items(
                        wallet,
                        message.removed_items,
                        &self.final_mempool_removals,
                        &self.event_sender,
                    )
                    .await?;
                }
            }
            _ => {
                debug!("Received unexpected message type: {:?}", message.msg_type);
            }
        }

        Ok(())
    }

    async fn update(&mut self) {
        self.drop_silent_peers().await;

        let peer_count = self.state.lock().await.peer_count();

        if peer_count < self.options.target_peers && self.options.discover_peers {
            if peer_count > 0 {
                if !self.peer_discovery().await && !self.dns_discovery().await {
                    self.introducer_discovery().await;
                }
            } else if !self.dns_discovery().await {
                self.introducer_discovery().await;
            }
        }

        self.update_tasks().await;
        self.poll_tasks().await;
    }

    /// Removes silent peers without banning them. After the computer wakes from sleep, live
    /// peers can look silent too, and a fresh connection to one is fine.
    async fn drop_silent_peers(&self) {
        if !self.network.drop_silent_peers {
            return;
        }

        let mut state = self.state.lock().await;

        for ip in state.silent_peers(Instant::now(), self.options.timeouts.peer_silence) {
            info!("Dropping peer {ip}, which stopped sending new peaks");
            state.remove_peer(ip);
        }
    }

    async fn update_tasks(&mut self) {
        // A capable peer can arrive after the wallet has subscribed. Finish any
        // initial sync first, and avoid polling the database for a settled wallet.
        let choose_peer = match self.initial_wallet_sync {
            InitialWalletSync::Idle => self.state.lock().await.peer_count() > 0,
            InitialWalletSync::Syncing { .. } => false,
            InitialWalletSync::Subscribed(ip) => {
                self.active_mempool_source().is_some()
                    && self.state.lock().await.mempool_upgrade(ip, 0).is_some()
            }
        };

        // A peer below a known spend returns that coin as unspent on replay. A checkpoint
        // alone isn't a reliable floor: it may be a bogus claim, or absent after a resync.
        // Read before locking peer state, only when about to choose a sync peer.
        let minimum_height = if choose_peer
            && self
                .retry_sync_at
                .is_none_or(|retry| Instant::now() >= retry)
            && let Some(wallet) = &self.wallet
        {
            match wallet.db.latest_coin_height().await {
                Ok(height) => Some(height),
                Err(error) => {
                    warn!("Failed to read the latest coin height: {error}");
                    // Delay another attempt without tearing down a working subscription.
                    self.delay_sync();
                    None
                }
            }
        } else {
            None
        };
        let mut state = self.state.lock().await;
        state.poll_subscription_cleanups();
        let selected = match (minimum_height, &self.initial_wallet_sync) {
            (Some(height), InitialWalletSync::Idle) => {
                if self.options.discover_peers {
                    // Leave room for discovery even when every slot is occupied by stale nodes.
                    state.drop_lagging_peers(height, self.options.target_peers);
                }
                state.sync_peer_at_least(height)
            }
            (Some(height), InitialWalletSync::Subscribed(ip)) => {
                // Recheck the wallet's floor after the database read. Only the
                // previous connection needs to wait for its cleanup to finish.
                let peer = state.mempool_upgrade(*ip, height).cloned();
                if peer.is_some() {
                    state.clear_peer_subscriptions(*ip);
                    self.event_sender.send(SyncEvent::Stop).await.ok();
                }
                peer
            }
            _ => None,
        };

        match &mut self.initial_wallet_sync {
            sync if let Some(peer) = selected
                && let Some(wallet) = self.wallet.clone() =>
            {
                self.retry_sync_at = None;
                let ip = peer.socket_addr().ip();

                if self.options.mempool_discovery
                    && !state
                        .peer(ip)
                        .is_some_and(|info| info.sends_mempool_updates)
                {
                    info!(
                        "Peer {ip} doesn't send mempool updates, so pending transactions will \
                             only show up once they're confirmed"
                    );
                }

                let task = tokio::spawn(sync_wallet(
                    wallet,
                    peer,
                    self.state.clone(),
                    self.event_sender.clone(),
                    self.command_sender.clone(),
                    self.options.delta_sync,
                ));
                *sync = InitialWalletSync::Syncing { ip, task };
                self.event_sender.send(SyncEvent::Start(ip)).await.ok();
            }
            InitialWalletSync::Syncing { ip, task }
                if !state.is_connected(*ip) || self.wallet.is_none() =>
            {
                task.abort();
                self.initial_wallet_sync = InitialWalletSync::Idle;
                self.event_sender.send(SyncEvent::Stop).await.ok();
            }
            InitialWalletSync::Subscribed(ip)
                if !state.is_connected(*ip) || self.wallet.is_none() =>
            {
                self.initial_wallet_sync = InitialWalletSync::Idle;
                self.event_sender.send(SyncEvent::Stop).await.ok();
            }
            _ => {}
        }

        state.sync_peer = self.sync_peer_ip();

        if let Some(wallet) = self.wallet.clone() {
            if self.puzzle_lookup_task.is_none() {
                let task = tokio::spawn(
                    PuzzleQueue::new(
                        wallet.clone(),
                        self.options.puzzle_batch_size_per_peer,
                        self.state.clone(),
                        self.event_sender.clone(),
                        self.command_sender.clone(),
                    )
                    .start(self.options.timeouts.puzzle_delay),
                );
                self.puzzle_lookup_task = Some(task);
            }

            if self.cat_queue_task.is_none() && !self.options.testing {
                let mainnet = self.network.genesis_challenge == MAINNET_CONSTANTS.genesis_challenge;
                let testnet =
                    self.network.genesis_challenge == TESTNET11_CONSTANTS.genesis_challenge;

                if mainnet || testnet {
                    let task = tokio::spawn(
                        CatQueue::new(wallet.db.clone(), testnet, self.event_sender.clone())
                            .start(self.options.timeouts.cat_delay),
                    );
                    self.cat_queue_task = Some(task);
                }
            }

            if self.nft_uri_queue_task.is_none() && !self.options.testing {
                let task = tokio::spawn(
                    NftUriQueue::new(
                        wallet.db.clone(),
                        self.event_sender.clone(),
                        self.network.clone(),
                    )
                    .start(self.options.timeouts.nft_uri_delay),
                );
                self.nft_uri_queue_task = Some(task);
            }

            if self.transaction_queue_task.is_none() {
                let task = tokio::spawn(
                    TransactionQueue::new(
                        wallet.db.clone(),
                        self.state.clone(),
                        self.event_sender.clone(),
                        self.command_sender.clone(),
                        wallet.genesis_challenge,
                        wallet.kind.launcher_id(),
                    )
                    .start(self.options.timeouts.transaction_delay),
                );
                self.transaction_queue_task = Some(task);
            }

            if self.offer_queue_task.is_none() {
                let task = tokio::spawn(
                    OfferQueue::new(
                        wallet.db.clone(),
                        wallet.kind.launcher_id(),
                        wallet.genesis_challenge,
                        self.state.clone(),
                        self.event_sender.clone(),
                    )
                    .start(self.options.timeouts.offer_delay),
                );
                self.offer_queue_task = Some(task);
            }

            if self.vault_operation_queue_task.is_none()
                && let Some(launcher_id) = wallet.kind.launcher_id()
            {
                let task = tokio::spawn(
                    VaultOperationQueue::new(
                        wallet.db.clone(),
                        launcher_id,
                        wallet.genesis_challenge,
                        self.state.clone(),
                        self.event_sender.clone(),
                        !self.options.testing,
                    )
                    .start(self.options.timeouts.vault_operation_delay),
                );
                self.vault_operation_queue_task = Some(task);
            }

            if self.vault_watch_queue_task.is_none()
                && let Some(launcher_id) = wallet.kind.launcher_id()
            {
                let task = tokio::spawn(
                    VaultWatchQueue::new(
                        wallet.db.clone(),
                        launcher_id,
                        wallet.genesis_challenge,
                        self.state.clone(),
                        self.event_sender.clone(),
                        !self.options.testing,
                    )
                    .start(self.options.timeouts.vault_operation_delay),
                );
                self.vault_watch_queue_task = Some(task);
            }

            if self.blocktime_queue_task.is_none() && !self.options.testing {
                let task = tokio::spawn(
                    BlockTimeQueue::new(
                        wallet.db.clone(),
                        self.state.clone(),
                        self.event_sender.clone(),
                    )
                    .start(self.options.timeouts.blocktime_delay),
                );
                self.blocktime_queue_task = Some(task);
            }
        } else {
            self.puzzle_lookup_task = None;
            self.cat_queue_task = None;
            self.nft_uri_queue_task = None;
            self.transaction_queue_task = None;
            self.offer_queue_task = None;
            self.vault_operation_queue_task = None;
            self.vault_watch_queue_task = None;
            self.blocktime_queue_task = None;
            self.mempool_discovery_task = None;
        }
    }

    async fn poll_tasks(&mut self) {
        // Set when initial sync just finished, so the analyze below happens after
        // the borrow of `initial_wallet_sync` has been released.
        let mut initial_sync_completed = false;

        if let InitialWalletSync::Syncing { ip, task } = &mut self.initial_wallet_sync
            && let Ok(Some(result)) = timeout(Duration::from_secs(1), poll_once(task)).await
        {
            match result {
                Ok(Ok(())) => {
                    self.initial_wallet_sync = InitialWalletSync::Subscribed(*ip);
                    self.event_sender.send(SyncEvent::Subscribed).await.ok();
                    initial_sync_completed = true;
                }
                Ok(Err(error)) => {
                    warn!("Initial wallet sync failed: {error}");
                    let ip = *ip;
                    self.handle_sync_error(ip, &error, "wallet sync failed")
                        .await;
                }
                Err(error) => {
                    // A panic is a bug in the wallet, not something the peer did.
                    warn!("Initial wallet sync panicked: {error}");
                    self.retry_sync_later().await;
                }
            }
        }

        if let Some(task) = &mut self.puzzle_lookup_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("Puzzle lookup queue failed with panic: {error}");
                    self.puzzle_lookup_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("Puzzle lookup queue failed with error: {error}");
                    self.puzzle_lookup_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.puzzle_lookup_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.cat_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("CAT lookup queue failed with panic: {error}");
                    self.cat_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("CAT lookup queue failed with error: {error}");
                    self.cat_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.cat_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.nft_uri_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("NFT URI queue failed with panic: {error}");
                    self.nft_uri_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("NFT URI queue failed with error: {error}");
                    self.nft_uri_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.nft_uri_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.transaction_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("Transaction queue failed with panic: {error}");
                    self.transaction_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("Transaction queue failed with error: {error}");
                    self.transaction_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.transaction_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.offer_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("Offer queue failed with panic: {error}");
                    self.offer_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("Offer queue failed with error: {error}");
                    self.offer_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.offer_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.vault_operation_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("Vault operation queue failed with panic: {error}");
                    self.vault_operation_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("Vault operation queue failed with error: {error}");
                    self.vault_operation_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.vault_operation_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.vault_watch_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("Vault watch queue failed with panic: {error}");
                    self.vault_watch_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("Vault watch queue failed with error: {error}");
                    self.vault_watch_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.vault_watch_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.blocktime_queue_task {
            match poll_once(task).await {
                Some(Err(error)) => {
                    warn!("Blocktime queue failed with panic: {error}");
                    self.blocktime_queue_task = None;
                }
                Some(Ok(Err(error))) => {
                    warn!("Blocktime queue failed with error: {error}");
                    self.blocktime_queue_task = None;
                }
                Some(Ok(Ok(()))) => {
                    self.blocktime_queue_task = None;
                }
                None => {}
            }
        }

        if let Some(task) = &mut self.mempool_discovery_task
            && let Some(result) = poll_once(task).await
        {
            self.mempool_discovery_task = None;
            let unfinished = result.unwrap_or_else(|error| {
                warn!("Mempool discovery failed with panic: {error}");
                UnfinishedLookups::default()
            });
            self.finish_mempool_discovery(unfinished, Instant::now());
        }

        // The startup analyze writes nothing for a wallet whose tables were still
        // empty, so a first sync would otherwise run with no statistics at all.
        if initial_sync_completed && let Some(wallet) = self.wallet.clone() {
            if let Err(error) = wallet.db.analyze().await {
                warn!("Failed to refresh query planner statistics: {error}");
            } else {
                info!("Refreshed query planner statistics after initial sync");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::{
        chia::{
            bls::master_to_wallet_hardened,
            protocol::{MempoolRemoveReason, RemovedMempoolItem},
            puzzle_types::DeriveSynthetic,
        },
        client::Connector,
        test::{PeerSimulator, to_program, to_puzzle},
    };
    use sage_config::TESTNET11;

    use crate::{
        FakeMempool, TestWallet, WalletPeer, closed_peer, default_test_options, slow_peer,
        unresponsive_peer,
    };

    use super::{mempool_updates::MEMPOOL_UPDATES_CAPABILITY, wallet_sync::MAX_PEAK_FALLBACKS, *};

    #[tokio::test]
    async fn switching_wallets_drops_pending_subscriptions() -> anyhow::Result<()> {
        let options = SyncOptions {
            target_peers: 0,
            discover_peers: false,
            mempool_discovery: false,
            dns_batch_size: 0,
            connection_batch_size: 0,
            max_peer_age_seconds: 0,
            delta_sync: true,
            puzzle_batch_size_per_peer: 0,
            timeouts: Timeouts::default(),
            testing: true,
        };

        let (mut manager, sender, _events) = SyncManager::new(
            options,
            Arc::new(Mutex::new(PeerState::default())),
            None,
            TESTNET11.clone(),
            Connector::Plain,
        );

        sender
            .send(SyncCommand::SubscribeCoins {
                coin_ids: vec![Bytes32::new([1; 32])],
            })
            .await?;
        sender
            .send(SyncCommand::SubscribePuzzles {
                puzzle_hashes: vec![Bytes32::new([2; 32])],
            })
            .await?;
        manager.process_commands().await;

        assert_eq!(manager.pending_coin_subscriptions.len(), 1);
        assert_eq!(manager.pending_puzzle_subscriptions.len(), 1);

        sender
            .send(SyncCommand::SwitchWallet {
                wallet: None,
                delta_sync: true,
            })
            .await?;
        manager.process_commands().await;

        assert!(manager.pending_coin_subscriptions.is_empty());
        assert!(manager.pending_puzzle_subscriptions.is_empty());

        Ok(())
    }

    /// A slow peer still owes replies to the wallet that was open before, which must not cost
    /// the wallet its connection.
    #[tokio::test]
    async fn switching_wallets_quickly_keeps_slow_peers_connected() -> anyhow::Result<()> {
        let alice = TestWallet::new(100).await?;
        let bob = alice.next(200).await?;
        let (mut manager, sender, mut events) = manager_with_events(None);
        manager.options.timeouts.sync_delay = Duration::from_millis(1);
        let state = manager.state.clone();

        let (peer, receiver) = slow_peer(&alice.sim).await?;
        assert!(manager.try_add_peer(peer, receiver, true, false).await);
        let task = tokio::spawn(manager.sync());

        for round in 0..10 {
            let test = if round % 2 == 0 { &alice } else { &bob };
            sender
                .send(SyncCommand::SwitchWallet {
                    wallet: Some(test.wallet.clone()),
                    delta_sync: false,
                })
                .await?;
            // Some of these stop the sync partway. The last one has to, so that it's still
            // going to finish below.
            sleep(Duration::from_millis(300 + round * 67 % 300)).await;
            while events.try_recv().is_ok() {}
            assert_eq!(
                state.lock().await.peer_count(),
                1,
                "disconnected after {round} switches"
            );
        }

        timeout(Duration::from_secs(10), async {
            while !matches!(events.recv().await, Some(SyncEvent::Subscribed)) {}
        })
        .await?;

        task.abort();
        Ok(())
    }

    /// The sync must not keep subscribing while the wallet's subscriptions are being cleared,
    /// since what's left would stay on the connection for the next wallet.
    #[tokio::test]
    async fn switching_wallets_mid_sync_clears_every_subscription() -> anyhow::Result<()> {
        let alice = TestWallet::new(100).await?;
        let (mut manager, _sender, _events) = manager_with_events(None);

        let (peer, receiver) = slow_peer(&alice.sim).await?;
        assert!(
            manager
                .try_add_peer(peer.clone(), receiver, true, false)
                .await
        );

        // The sync has two batches of puzzle hashes to subscribe to, and these stop it at each.
        for delay in [50, 150] {
            manager
                .switch_wallet(Some(alice.wallet.clone()), false)
                .await;
            manager.update().await;
            sleep(Duration::from_millis(delay)).await;
            assert!(matches!(
                &manager.initial_wallet_sync,
                InitialWalletSync::Syncing { task, .. } if !task.is_finished()
            ));
            manager.switch_wallet(None, false).await;

            // The peer replies with everything that was still subscribed.
            let removed = peer.remove_puzzle_subscriptions(None).await?;
            assert_eq!(removed.puzzle_hashes, [], "stopped after {delay} ms");
        }
        Ok(())
    }

    fn bare_manager(wallet: Option<Arc<Wallet>>) -> (SyncManager, mpsc::Sender<SyncCommand>) {
        let (manager, sender, _events) = manager_with_events(wallet);
        (manager, sender)
    }

    /// Like [`bare_manager`], but keeps the event receiver.
    fn manager_with_events(
        wallet: Option<Arc<Wallet>>,
    ) -> (
        SyncManager,
        mpsc::Sender<SyncCommand>,
        mpsc::Receiver<SyncEvent>,
    ) {
        let (mut manager, sender, events) = SyncManager::new(
            default_test_options(),
            Arc::new(Mutex::new(PeerState::default())),
            wallet,
            TESTNET11.clone(),
            Connector::Plain,
        );
        manager.set_mempool_source(Some(Arc::new(FakeMempool::default())));
        (manager, sender, events)
    }

    fn id(byte: u8) -> Bytes32 {
        Bytes32::new([byte; 32])
    }

    fn lookup(ip: IpAddr, byte: u8, misses: usize) -> MempoolLookup {
        MempoolLookup {
            item: AnnouncedMempoolItem {
                ip,
                transaction_id: id(byte),
            },
            misses,
        }
    }

    fn missed(lookups: Vec<MempoolLookup>) -> UnfinishedLookups {
        UnfinishedLookups {
            missed: lookups,
            deferred: Vec::new(),
        }
    }

    /// Queues retries of lookups, as if a batch had just missed them.
    fn miss(manager: &mut SyncManager, lookups: Vec<MempoolLookup>, now: Instant) {
        manager
            .mempool_in_flight
            .extend(lookups.iter().map(|lookup| lookup.item.transaction_id));
        manager.retry_mempool_lookups(missed(lookups), now);
    }

    fn queued(manager: &SyncManager) -> Vec<Bytes32> {
        manager.mempool_queue.keys().copied().collect()
    }

    fn removal(byte: u8, reason: MempoolRemoveReason) -> anyhow::Result<Message> {
        Ok(Message {
            msg_type: ProtocolMessageTypes::MempoolItemsRemoved,
            id: None,
            data: MempoolItemsRemoved::new(vec![RemovedMempoolItem::new(id(byte), reason)])
                .to_bytes()?
                .into(),
        })
    }

    /// Makes the manager look like a discovery batch for `in_flight` is running.
    fn start_fake_batch(manager: &mut SyncManager, in_flight: &[u8]) {
        manager.mempool_discovery_task = Some(tokio::spawn(std::future::pending()));
        manager.mempool_in_flight = in_flight.iter().map(|&byte| id(byte)).collect();
    }

    #[tokio::test]
    async fn announced_mempool_items_are_queued_once_and_capped() -> anyhow::Result<()> {
        let (mut manager, _sender) = bare_manager(None);
        let ip = IpAddr::from([10, 0, 0, 1]);

        let message = Message {
            msg_type: ProtocolMessageTypes::MempoolItemsAdded,
            id: None,
            data: MempoolItemsAdded::new(vec![id(1), id(1)])
                .to_bytes()?
                .into(),
        };
        manager.handle_message(ip, message).await?;
        assert_eq!(queued(&manager), [id(1)]);

        // Another peer announcing it doesn't queue it twice.
        manager.queue_mempool_items(IpAddr::from([10, 0, 0, 2]), vec![id(1)]);
        assert_eq!(queued(&manager), [id(1)]);
        assert_eq!(manager.mempool_queue[&id(1)].1.item.ip, ip);

        let many = (0..u16::try_from(MAX_PENDING_MEMPOOL_ITEMS)? + 10)
            .map(|i| {
                let mut bytes = [0; 32];
                bytes[..2].copy_from_slice(&i.to_be_bytes());
                bytes[31] = 2;
                Bytes32::new(bytes)
            })
            .collect();
        manager.queue_mempool_items(ip, many);
        assert_eq!(manager.mempool_queue.len(), MAX_PENDING_MEMPOOL_ITEMS);

        Ok(())
    }

    #[tokio::test]
    async fn the_cap_counts_lookups_in_flight_and_retries() -> anyhow::Result<()> {
        let (mut manager, _sender) = bare_manager(None);
        let ip = IpAddr::from([10, 0, 0, 1]);

        start_fake_batch(&mut manager, &[1, 2]);
        miss(&mut manager, vec![lookup(ip, 3, 0)], Instant::now());

        let many: Vec<Bytes32> = (0..u16::try_from(MAX_PENDING_MEMPOOL_ITEMS)?)
            .map(|i| {
                let mut bytes = [0; 32];
                bytes[..2].copy_from_slice(&i.to_be_bytes());
                bytes[31] = 4;
                Bytes32::new(bytes)
            })
            .collect();
        manager.queue_mempool_items(ip, many);
        assert_eq!(manager.mempool_queue.len(), MAX_PENDING_MEMPOOL_ITEMS - 2);

        // The batch's misses take the room it held, and once the queue is full there's no room
        // for more retries.
        manager.finish_mempool_discovery(
            missed(vec![lookup(ip, 1, 0), lookup(ip, 2, 0)]),
            Instant::now(),
        );
        assert_eq!(manager.mempool_queue.len(), MAX_PENDING_MEMPOOL_ITEMS);

        miss(&mut manager, vec![lookup(ip, 5, 0)], Instant::now());
        assert!(!manager.mempool_queue.contains_key(&id(5)));

        Ok(())
    }

    #[tokio::test]
    async fn mempool_items_being_looked_up_are_not_queued_again() -> anyhow::Result<()> {
        let (mut manager, _sender) = bare_manager(None);
        let ip = IpAddr::from([10, 0, 0, 1]);

        start_fake_batch(&mut manager, &[1]);
        manager.queue_mempool_items(ip, vec![id(1), id(2)]);
        assert_eq!(queued(&manager), [id(2)]);

        Ok(())
    }

    #[tokio::test]
    async fn removed_mempool_items_are_dropped_from_the_queue() -> anyhow::Result<()> {
        let (mut manager, _sender) = bare_manager(None);
        let ip = IpAddr::from([10, 0, 0, 1]);

        manager.queue_mempool_items(ip, vec![id(1), id(2)]);
        miss(&mut manager, vec![lookup(ip, 3, 0)], Instant::now());

        for byte in [1, 3] {
            manager
                .handle_message(ip, removal(byte, MempoolRemoveReason::BlockInclusion)?)
                .await?;
        }

        assert_eq!(queued(&manager), [id(2)]);

        Ok(())
    }

    #[tokio::test]
    async fn mempool_items_removed_during_a_batch_are_not_looked_up_again() -> anyhow::Result<()> {
        let (mut manager, _sender) = bare_manager(None);
        let ip = IpAddr::from([10, 0, 0, 1]);

        // Being included in a block is the usual way a transaction leaves the mempool, and
        // the lookup that was running when it did can't find it any more.
        start_fake_batch(&mut manager, &[1, 2]);
        manager
            .handle_message(ip, removal(1, MempoolRemoveReason::BlockInclusion)?)
            .await?;

        manager.finish_mempool_discovery(
            missed(vec![lookup(ip, 1, 0), lookup(ip, 2, 0)]),
            Instant::now(),
        );
        assert_eq!(queued(&manager), [id(2)]);
        assert!(manager.mempool_in_flight.is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn mempool_items_are_fetched_only_after_the_initial_sync() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, _sender) = bare_manager(Some(test.wallet.clone()));
        let ip = IpAddr::from([10, 0, 0, 1]);

        manager.queue_mempool_items(ip, vec![id(1)]);

        manager.start_mempool_discovery();
        assert!(manager.mempool_discovery_task.is_none());
        assert_eq!(queued(&manager), [id(1)]);

        manager.initial_wallet_sync = InitialWalletSync::Syncing {
            ip,
            task: tokio::spawn(std::future::pending()),
        };
        manager.start_mempool_discovery();
        assert!(manager.mempool_discovery_task.is_none());
        assert_eq!(queued(&manager), [id(1)]);

        manager.initial_wallet_sync = InitialWalletSync::Subscribed(ip);
        manager.start_mempool_discovery();
        assert!(manager.mempool_discovery_task.is_some());
        assert!(manager.mempool_queue.is_empty());
        assert_eq!(manager.mempool_in_flight, HashSet::from([id(1)]));

        Ok(())
    }

    #[tokio::test]
    async fn switching_wallets_or_networks_drops_queued_mempool_items() -> anyhow::Result<()> {
        let ip = IpAddr::from([10, 0, 0, 1]);

        let custom = Network {
            name: "custom".to_string(),
            network_id: Some("custom".to_string()),
            genesis_challenge: Bytes32::new([1; 32]),
            ..TESTNET11.clone()
        };

        for command in [
            SyncCommand::SwitchWallet {
                wallet: None,
                delta_sync: true,
            },
            SyncCommand::SwitchNetwork(Box::new(custom)),
        ] {
            let (mut manager, sender) = bare_manager(None);
            manager.queue_mempool_items(ip, vec![id(1)]);
            miss(&mut manager, vec![lookup(ip, 2, 0)], Instant::now());
            start_fake_batch(&mut manager, &[3]);

            sender.send(command).await?;
            manager.process_commands().await;

            assert!(manager.mempool_queue.is_empty());
            assert!(manager.mempool_in_flight.is_empty());
            assert!(manager.mempool_discovery_task.is_none());
        }

        Ok(())
    }

    #[tokio::test]
    async fn missed_mempool_lookups_are_retried_with_backoff_then_dropped() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, _sender) = bare_manager(Some(test.wallet.clone()));
        let ip = IpAddr::from([10, 0, 0, 1]);
        manager.initial_wallet_sync = InitialWalletSync::Subscribed(ip);
        let now = Instant::now();

        miss(&mut manager, vec![lookup(ip, 1, 0)], now);
        assert_eq!(
            manager.mempool_queue[&id(1)],
            (now + MEMPOOL_RETRY_DELAYS[0], lookup(ip, 1, 1))
        );

        // Announcing it again doesn't look it up any sooner.
        manager.queue_mempool_items(ip, vec![id(1)]);
        assert_eq!(
            manager.mempool_queue[&id(1)].0,
            now + MEMPOOL_RETRY_DELAYS[0]
        );

        manager.start_mempool_discovery_at(now);
        assert!(manager.mempool_discovery_task.is_none());

        manager.start_mempool_discovery_at(now + MEMPOOL_RETRY_DELAYS[0]);
        assert!(manager.mempool_discovery_task.is_some());
        assert!(manager.mempool_queue.is_empty());
        if let Some(task) = manager.mempool_discovery_task.take() {
            task.abort();
        }

        // Each miss waits longer, until it has been tried after every delay.
        manager.finish_mempool_discovery(missed(vec![lookup(ip, 1, 1)]), now);
        assert_eq!(
            manager.mempool_queue[&id(1)],
            (now + MEMPOOL_RETRY_DELAYS[1], lookup(ip, 1, 2))
        );
        manager.mempool_queue.clear();

        let last = MEMPOOL_RETRY_DELAYS.len() - 1;
        miss(&mut manager, vec![lookup(ip, 1, last)], now);
        assert_eq!(
            manager.mempool_queue[&id(1)],
            (now + MEMPOOL_RETRY_DELAYS[last], lookup(ip, 1, last + 1))
        );
        manager.mempool_queue.clear();

        miss(
            &mut manager,
            vec![lookup(ip, 1, MEMPOOL_RETRY_DELAYS.len())],
            now,
        );
        assert!(manager.mempool_queue.is_empty());

        // Lookups deferred without being tried keep their count.
        manager.mempool_in_flight.insert(id(2));
        manager.retry_mempool_lookups(
            UnfinishedLookups {
                missed: Vec::new(),
                deferred: vec![lookup(ip, 2, 2)],
            },
            now,
        );
        assert_eq!(
            manager.mempool_queue[&id(2)],
            (now + MEMPOOL_RETRY_DELAYS[1], lookup(ip, 2, 2))
        );

        Ok(())
    }

    #[tokio::test]
    async fn announced_mempool_items_are_ignored_without_mempool_discovery() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, sender) = bare_manager(Some(test.wallet.clone()));
        let ip = IpAddr::from([10, 0, 0, 1]);
        manager.initial_wallet_sync = InitialWalletSync::Subscribed(ip);

        // Turning it off drops what's queued and stops the batch that's looking things up.
        manager.queue_mempool_items(ip, vec![id(1)]);
        miss(&mut manager, vec![lookup(ip, 2, 0)], Instant::now());
        start_fake_batch(&mut manager, &[3]);
        sender.send(SyncCommand::SetMempoolDiscovery(false)).await?;
        manager.process_commands().await;
        assert!(manager.mempool_queue.is_empty());
        assert!(manager.mempool_in_flight.is_empty());
        assert!(manager.mempool_discovery_task.is_none());

        manager.queue_mempool_items(ip, vec![id(4)]);
        assert!(manager.mempool_queue.is_empty());

        // Nor is anything looked up on a network that has nowhere to look it up.
        sender.send(SyncCommand::SetMempoolDiscovery(true)).await?;
        manager.process_commands().await;
        manager.set_mempool_source(None);
        manager.queue_mempool_items(ip, vec![id(5)]);
        assert!(manager.mempool_queue.is_empty());

        manager.set_mempool_source(Some(Arc::new(FakeMempool::default())));
        manager.queue_mempool_items(ip, vec![id(6)]);
        assert_eq!(queued(&manager), [id(6)]);

        Ok(())
    }

    #[test]
    fn tests_never_use_the_real_coinset_api() {
        assert!(default_mempool_source(&default_test_options(), &TESTNET11).is_none());

        let mut options = default_test_options();
        options.testing = false;
        assert!(default_mempool_source(&options, &TESTNET11).is_some());
    }

    /// Returns the simulator too, so the peer's connection stays open.
    async fn manager_with_sim_peer(
        network: Network,
    ) -> anyhow::Result<(SyncManager, PeerSimulator)> {
        let mut options = default_test_options();
        options.timeouts.peer_silence = Duration::ZERO;

        let (mut manager, _sender, _events) = SyncManager::new(
            options,
            Arc::new(Mutex::new(PeerState::default())),
            None,
            network,
            Connector::Plain,
        );

        let sim = PeerSimulator::new().await?;
        let (peer, receiver) = sim.connect_raw().await?;
        assert!(manager.try_add_peer(peer, receiver, true, false).await);

        Ok((manager, sim))
    }

    #[tokio::test]
    async fn silent_peer_is_dropped() -> anyhow::Result<()> {
        let (manager, _sim) = manager_with_sim_peer(TESTNET11.clone()).await?;

        manager.drop_silent_peers().await;

        assert_eq!(manager.state.lock().await.peer_count(), 0);

        Ok(())
    }

    #[tokio::test]
    async fn silent_peer_is_kept_when_disabled_for_network() -> anyhow::Result<()> {
        let (manager, _sim) = manager_with_sim_peer(Network {
            drop_silent_peers: false,
            ..TESTNET11.clone()
        })
        .await?;

        manager.drop_silent_peers().await;

        assert_eq!(manager.state.lock().await.peer_count(), 1);

        Ok(())
    }

    #[tokio::test]
    async fn network_settings_apply_without_switching_network() -> anyhow::Result<()> {
        let mut options = default_test_options();
        options.timeouts.peer_silence = Duration::ZERO;

        let (mut manager, sender, _events) = SyncManager::new(
            options,
            Arc::new(Mutex::new(PeerState::default())),
            None,
            TESTNET11.clone(),
            Connector::Plain,
        );

        let sim = PeerSimulator::new().await?;
        let (peer, receiver) = sim.connect_raw().await?;
        assert!(manager.try_add_peer(peer, receiver, true, false).await);

        sender
            .send(SyncCommand::SwitchNetwork(Box::new(Network {
                drop_silent_peers: false,
                ..TESTNET11.clone()
            })))
            .await?;
        manager.process_commands().await;

        // The network is the same, so the peer is kept, and the new setting stops it being dropped.
        manager.drop_silent_peers().await;

        assert_eq!(manager.state.lock().await.peer_count(), 1);

        Ok(())
    }

    fn coin_state_update(items: Vec<CoinState>) -> anyhow::Result<Message> {
        Ok(Message {
            msg_type: ProtocolMessageTypes::CoinStateUpdate,
            id: None,
            data: CoinStateUpdate::new(1, 1, Bytes32::default(), items)
                .to_bytes()?
                .into(),
        })
    }

    fn unspent_coin_state(byte: u8, puzzle_hash: Bytes32) -> CoinState {
        CoinState::new(Coin::new(id(byte), puzzle_hash, 1), None, Some(1))
    }

    /// A manager subscribed to a peer at `ip`, with another peer connected at `other_ip`.
    async fn subscribed_manager(
        wallet: Arc<Wallet>,
        ip: IpAddr,
        other_ip: IpAddr,
    ) -> anyhow::Result<(
        SyncManager,
        mpsc::Sender<SyncCommand>,
        mpsc::Receiver<SyncEvent>,
    )> {
        let (mut manager, sender, events) = manager_with_events(Some(wallet));
        {
            let mut state = manager.state.lock().await;
            state.add_peer_at(ip, unresponsive_peer().await?);
            state.add_peer_at(other_ip, unresponsive_peer().await?);
        }
        manager.initial_wallet_sync = InitialWalletSync::Subscribed(ip);
        Ok((manager, sender, events))
    }

    #[tokio::test]
    async fn a_silent_old_peer_does_not_delay_pending_payments() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let sim = PeerSimulator::with_mempool().await?;
        let (mut manager, _sender) = bare_manager(Some(test.wallet.clone()));
        manager.options.target_peers = 2;
        let old = IpAddr::from([10, 0, 0, 1]);
        manager
            .state
            .lock()
            .await
            .add_peer_at(old, unresponsive_peer().await?);
        manager.initial_wallet_sync = InitialWalletSync::Subscribed(old);

        // The payment is already pending when the capable peer connects. Its
        // subscription should replay the announcement without a block being farmed.
        let (puzzle_hash, puzzle) = to_puzzle(1)?;
        let coin = sim.lock().await.new_coin(puzzle_hash, 1000);
        let payment = CreateCoin::<Vec<Bytes32>>::new(test.puzzle_hash, 1000, Memos::None);
        let spend = CoinSpend::new(coin, puzzle, to_program(vec![payment])?);
        let bundle = SpendBundle::new(vec![spend], Signature::default());
        let transaction_id = bundle.name();
        assert_eq!(
            sim.connect()
                .await?
                .send_transaction(bundle.clone())
                .await?
                .status,
            1
        );
        let source = Arc::new(FakeMempool::default());
        source.add(bundle);
        manager.set_mempool_source(Some(source));

        let (peer, receiver) = sim
            .connect_raw_with_capabilities(vec![(MEMPOOL_UPDATES_CAPABILITY, "1".into())])
            .await?;
        let ip = peer.socket_addr().ip();
        assert!(manager.try_add_peer(peer, receiver, false, false).await);
        manager.state.lock().await.set_sends_mempool_updates(ip);
        timeout(Duration::from_secs(4), async {
            loop {
                manager.process_commands().await;
                manager.update().await;
                manager.subscribe().await;
                manager.start_mempool_discovery();
                if !test.wallet.db.mempool_items().await?.is_empty() {
                    return anyhow::Ok(());
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        let items = test.wallet.db.mempool_items_with_coins().await?;
        assert_eq!(items[0].hash, transaction_id);
        assert_eq!(items[0].created[0].coin.puzzle_hash, test.puzzle_hash);

        // Losing the new peer must not race new subscriptions against pending removals.
        let mut state = manager.state.lock().await;
        state.remove_peer(ip);
        assert!(state.is_connected(old));
        assert!(state.acquire_sync_peer().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_late_mempool_peer_gets_the_wallet_subscriptions() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, _sender, mut events) = manager_with_events(Some(test.wallet.clone()));
        manager.options.target_peers = 2;

        // Both simulator connections use loopback, so give the older peer a distinct IP.
        let old_ip = IpAddr::from([10, 0, 0, 1]);
        let (old, _receiver) = test.sim.connect_raw().await?;
        manager
            .state
            .lock()
            .await
            .add_peer_at(old_ip, WalletPeer::new(old.clone()));
        manager.initial_wallet_sync = InitialWalletSync::Subscribed(old_ip);
        manager.pending_coin_subscriptions.push(id(40));
        manager.pending_puzzle_subscriptions.push(test.puzzle_hash);
        manager.subscribe().await;
        assert!(manager.pending_coin_subscriptions.is_empty());
        assert!(manager.pending_puzzle_subscriptions.is_empty());

        let (new, receiver) = test.sim.connect_raw().await?;
        let new_ip = new.socket_addr().ip();
        assert!(
            manager
                .try_add_peer(new.clone(), receiver, false, false)
                .await
        );
        manager.state.lock().await.set_sends_mempool_updates(new_ip);

        // Subscriptions queued during the handoff must reach the new peer too.
        manager.pending_coin_subscriptions.push(id(41));
        manager.pending_puzzle_subscriptions.push(id(42));
        manager.update().await;
        wait_for_initial_sync(&mut manager).await?;
        manager.subscribe().await;
        manager.update().await;

        let subscribed = new.remove_puzzle_subscriptions(None).await?.puzzle_hashes;
        assert!(subscribed.contains(&test.puzzle_hash));
        assert!(subscribed.contains(&id(42)));
        assert_eq!(
            new.remove_coin_subscriptions(None).await?.coin_ids,
            [id(41)]
        );
        assert_eq!(manager.sync_peer_ip(), Some(new_ip));
        assert_eq!(events.try_recv()?, SyncEvent::Stop);
        assert_eq!(events.try_recv()?, SyncEvent::Start(new_ip));
        assert_eq!(events.try_recv()?, SyncEvent::Subscribed);
        assert!(events.try_recv().is_err());

        // Drive the normal cleanup poll before the former peer can be used again.
        timeout(Duration::from_secs(5), async {
            loop {
                manager.update_tasks().await;
                let state = manager.state.lock().await;
                if matches!(
                    state.peer(old_ip).unwrap().subscription_cleanup,
                    SubscriptionCleanup::Ready
                ) {
                    break;
                }
                drop(state);
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        manager.state.lock().await.remove_peer(new_ip);
        assert!(manager.state.lock().await.acquire_sync_peer().is_some());
        assert!(
            old.remove_coin_subscriptions(None)
                .await?
                .coin_ids
                .is_empty()
        );
        assert!(
            old.remove_puzzle_subscriptions(None)
                .await?
                .puzzle_hashes
                .is_empty()
        );
        assert!(manager.state.lock().await.is_connected(old_ip));
        Ok(())
    }

    #[tokio::test]
    async fn a_mempool_peer_must_have_reached_known_spends() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let coin = Coin::new(id(1), test.puzzle_hash, 10);
        let mut tx = test.wallet.db.tx().await?;
        tx.insert_height(1).await?;
        tx.insert_height(2).await?;
        tx.insert_coin(CoinState::new(coin, Some(2), Some(1)))
            .await?;
        tx.commit().await?;

        let old = IpAddr::from([10, 0, 0, 1]);
        let new = IpAddr::from([10, 0, 0, 2]);
        let (mut manager, _sender, mut events) =
            subscribed_manager(test.wallet.clone(), old, new).await?;
        {
            let mut state = manager.state.lock().await;
            state.update_peak(old, 2, id(2));
            state.update_peak(new, 1, id(1));
            state.set_sends_mempool_updates(new);
        }
        manager.update().await;
        assert_eq!(manager.sync_peer_ip(), Some(old));
        assert!(events.try_recv().is_err());

        // A database error should delay rechecking without losing a working subscription.
        test.pool.close().await;
        manager.update_tasks().await;
        assert!(manager.retry_sync_at.is_some());
        assert_eq!(manager.sync_peer_ip(), Some(old));
        assert!(events.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_mempool_peer_needs_active_discovery_and_a_finished_sync() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let old = IpAddr::from([10, 0, 0, 1]);
        let new = IpAddr::from([10, 0, 0, 2]);
        let (mut manager, _sender, mut events) =
            subscribed_manager(test.wallet.clone(), old, new).await?;
        manager.state.lock().await.set_sends_mempool_updates(new);
        manager.set_mempool_discovery(false);
        manager.update().await;
        assert_eq!(manager.sync_peer_ip(), Some(old));
        manager.set_mempool_source(None);
        manager.set_mempool_discovery(true);
        manager.update().await;
        assert_eq!(manager.sync_peer_ip(), Some(old));

        manager.set_mempool_source(Some(Arc::new(FakeMempool::default())));
        manager.initial_wallet_sync = InitialWalletSync::Syncing {
            ip: old,
            task: tokio::spawn(std::future::pending()),
        };
        manager.update().await;
        assert_eq!(manager.sync_peer_ip(), Some(old));
        assert!(events.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn coin_states_are_only_accepted_from_the_sync_peer() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let sync_ip = IpAddr::from([10, 0, 0, 1]);
        let other_ip = IpAddr::from([10, 0, 0, 2]);
        let (mut manager, sender, _events) =
            subscribed_manager(test.wallet.clone(), sync_ip, other_ip).await?;

        sender
            .send(SyncCommand::HandleMessage {
                ip: other_ip,
                message: coin_state_update(vec![unspent_coin_state(1, test.puzzle_hash)])?,
            })
            .await?;
        manager.process_commands().await;
        assert_eq!(test.wallet.db.xch_balance().await?, 0);
        assert!(manager.state.lock().await.is_connected(other_ip));

        sender
            .send(SyncCommand::HandleMessage {
                ip: sync_ip,
                message: coin_state_update(vec![unspent_coin_state(2, test.puzzle_hash)])?,
            })
            .await?;
        manager.process_commands().await;
        assert_eq!(test.wallet.db.xch_balance().await?, 1);

        // The peer being synced from sends updates before the initial sync finishes too.
        manager.initial_wallet_sync = InitialWalletSync::Syncing {
            ip: sync_ip,
            task: tokio::spawn(std::future::pending()),
        };
        for (ip, byte) in [(other_ip, 3), (sync_ip, 4)] {
            sender
                .send(SyncCommand::HandleMessage {
                    ip,
                    message: coin_state_update(vec![unspent_coin_state(byte, test.puzzle_hash)])?,
                })
                .await?;
        }
        manager.process_commands().await;
        assert_eq!(test.wallet.db.xch_balance().await?, 2);

        // Nor are they accepted from anyone while nothing is being synced.
        manager.stop_sync().await;
        sender
            .send(SyncCommand::HandleMessage {
                ip: sync_ip,
                message: coin_state_update(vec![unspent_coin_state(5, test.puzzle_hash)])?,
            })
            .await?;
        manager.process_commands().await;
        assert_eq!(test.wallet.db.xch_balance().await?, 2);

        Ok(())
    }

    #[tokio::test]
    async fn local_errors_resync_without_banning_the_sync_peer() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let sync_ip = IpAddr::from([10, 0, 0, 1]);
        let other_ip = IpAddr::from([10, 0, 0, 2]);
        let (mut manager, sender, mut events) =
            subscribed_manager(test.wallet.clone(), sync_ip, other_ip).await?;

        // Fail the update, then allow the retry to read the wallet again.
        sqlx::query("CREATE TRIGGER fail_update BEFORE INSERT ON coins BEGIN SELECT RAISE(ABORT, 'failed update'); END")
            .execute(&test.pool).await?;

        sender
            .send(SyncCommand::HandleMessage {
                ip: sync_ip,
                message: coin_state_update(vec![unspent_coin_state(1, test.puzzle_hash)])?,
            })
            .await?;
        manager.process_commands().await;

        let mut state = manager.state.lock().await;
        assert!(state.is_connected(sync_ip));
        assert!(state.banned_peers().is_empty());
        drop(state);

        // The lost update is synced again from the last peak, after a delay.
        assert!(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Idle
        ));
        assert!(matches!(events.try_recv(), Ok(SyncEvent::Stop)));
        assert!(
            manager
                .retry_sync_at
                .is_some_and(|retry_sync_at| retry_sync_at > Instant::now())
        );
        manager.update_tasks().await;
        assert!(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Idle
        ));

        // Once the delay has passed, it syncs again.
        sqlx::query("DROP TRIGGER fail_update")
            .execute(&test.pool)
            .await?;
        manager.retry_sync_at = Some(Instant::now());
        manager.update_tasks().await;
        assert!(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Syncing { .. }
        ));
        assert!(manager.retry_sync_at.is_none());

        Ok(())
    }

    #[tokio::test]
    async fn switching_wallets_or_networks_skips_the_delay_after_a_local_error()
    -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, sender, _events) = manager_with_events(Some(test.wallet.clone()));
        manager.retry_sync_at = Some(Instant::now() + LOCAL_ERROR_RETRY_DELAY);

        sender
            .send(SyncCommand::SwitchWallet {
                wallet: Some(test.wallet.clone()),
                delta_sync: true,
            })
            .await?;
        manager.process_commands().await;
        assert!(manager.retry_sync_at.is_none());

        // Nor does one on another network.
        manager.retry_sync_at = Some(Instant::now() + LOCAL_ERROR_RETRY_DELAY);
        sender
            .send(SyncCommand::SwitchNetwork(Box::new(Network {
                default_port: TESTNET11.default_port + 1,
                ..TESTNET11.clone()
            })))
            .await?;
        manager.process_commands().await;
        assert!(manager.retry_sync_at.is_none());

        Ok(())
    }

    #[tokio::test]
    async fn local_errors_adding_subscriptions_keep_them_and_the_peer() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, _sender, mut events) = manager_with_events(Some(test.wallet.clone()));
        let (peer, receiver) = test.sim.connect_raw().await?;
        let ip = peer.socket_addr().ip();
        assert!(manager.try_add_peer(peer, receiver, true, false).await);
        manager.initial_wallet_sync = InitialWalletSync::Subscribed(ip);
        manager.pending_puzzle_subscriptions.push(id(1));

        // The peer answers, but marking the puzzle hash synced fails.
        test.pool.close().await;
        manager.subscribe().await;

        let state = manager.state.lock().await;
        assert!(state.is_connected(ip));
        assert!(!state.is_banned(ip));
        drop(state);

        assert_eq!(manager.pending_puzzle_subscriptions, [id(1)]);
        assert!(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Idle
        ));
        assert!(matches!(events.try_recv(), Ok(SyncEvent::Stop)));
        assert!(manager.retry_sync_at.is_some());

        Ok(())
    }

    #[tokio::test]
    async fn local_errors_during_the_initial_sync_do_not_ban_the_peer() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, _sender) = bare_manager(Some(test.wallet.clone()));
        let ip = test.peer.socket_addr().ip();
        manager
            .state
            .lock()
            .await
            .add_peer_at(ip, WalletPeer::new(test.peer.clone()));
        test.pool.close().await;

        manager.update_tasks().await;
        assert!(manager.retry_sync_at.is_some());
        let mut state = manager.state.lock().await;
        assert_eq!(state.peer_count(), 1);
        assert!(state.banned_peers().is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn messages_the_peer_got_wrong_still_ban_it() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let sync_ip = IpAddr::from([10, 0, 0, 1]);
        let other_ip = IpAddr::from([10, 0, 0, 2]);
        let (mut manager, sender, _events) =
            subscribed_manager(test.wallet.clone(), sync_ip, other_ip).await?;

        sender
            .send(SyncCommand::HandleMessage {
                ip: other_ip,
                message: Message {
                    msg_type: ProtocolMessageTypes::CoinStateUpdate,
                    id: None,
                    data: vec![1, 2, 3].into(),
                },
            })
            .await?;
        manager.process_commands().await;

        let state = manager.state.lock().await;
        assert!(!state.is_connected(other_ip));
        assert!(state.is_banned(other_ip));
        assert!(state.is_connected(sync_ip));

        Ok(())
    }

    async fn wait_for_initial_sync(manager: &mut SyncManager) -> anyhow::Result<()> {
        timeout(Duration::from_secs(10), async {
            while matches!(
                manager.initial_wallet_sync,
                InitialWalletSync::Syncing { .. }
            ) {
                manager.poll_tasks().await;
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }

    // Connect just this peer and let any initial sync finish before the next reconnect.
    async fn sync_once(test: &TestWallet, sim: &PeerSimulator) -> anyhow::Result<bool> {
        let (mut manager, _sender, _events) = manager_with_events(Some(test.wallet.clone()));
        let (peer, receiver) = sim.connect_raw().await?;
        assert!(manager.try_add_peer(peer, receiver, true, false).await);
        manager.update_tasks().await;
        wait_for_initial_sync(&mut manager).await?;
        assert!(manager.state.lock().await.banned_peers().is_empty());
        Ok(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Subscribed(_)
        ))
    }

    #[tokio::test]
    async fn deleting_coin_data_recovers_from_an_impossible_height() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let sim = PeerSimulator::new().await?;
        let coin = sim.lock().await.new_coin(test.puzzle_hash, 1000);
        let mut tx = test.wallet.db.tx().await?;
        tx.insert_height(100).await?;
        tx.insert_coin(CoinState::new(coin, None, Some(100)))
            .await?;
        tx.commit().await?;

        test.wallet.db.remove_peaks_from(0).await?;
        assert!(!sync_once(&test, &sim).await?);
        sqlx::query("DELETE FROM coins").execute(&test.pool).await?;
        assert!(sync_once(&test, &sim).await?);
        assert_eq!(test.wallet.db.latest_coin_height().await?, 0);
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        Ok(())
    }

    #[tokio::test]
    async fn stale_replay_cannot_restore_a_spent_coin() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let stale = PeerSimulator::new().await?;
        let current = PeerSimulator::new().await?;
        let coin = stale.lock().await.new_coin(test.hardened_puzzle_hash, 1000);
        let sk = master_to_wallet_hardened(&test.master_sk, 0).derive_synthetic();
        let mut ctx = SpendContext::new();
        StandardLayer::new(sk.public_key()).spend(&mut ctx, coin, Conditions::new())?;

        // Leave a valid checkpoint after the spend even if the three newest are rejected.
        let mut chain = current.lock().await;
        chain.insert_coin(coin);
        chain.create_block();
        let spent = chain.spend_coins(ctx.take(), &[sk])?[&coin.coin_id()];
        for _ in 0..=MAX_PEAK_FALLBACKS {
            chain.create_block();
            test.wallet
                .db
                .insert_block(chain.height(), chain.header_hash(), None, true)
                .await?;
        }
        drop(chain);
        incremental_sync(
            &test.wallet,
            vec![spent],
            false,
            &mpsc::channel(10).0,
            &test.sender,
        )
        .await?;
        let checkpoint = test.wallet.db.latest_peak().await?;

        assert!(!sync_once(&test, &stale).await?);
        assert_eq!(test.wallet.db.latest_peak().await?, checkpoint);
        assert!(sync_once(&test, &current).await?);
        assert_eq!(test.wallet.db.xch_balance().await?, 0);
        assert_eq!(test.wallet.db.latest_peak().await?, checkpoint);

        // A light resync clears checkpoints but retains the spend. A stale node
        // must not be allowed to overwrite it even on a replay from genesis.
        test.wallet.db.remove_peaks_from(0).await?;
        assert!(!sync_once(&test, &stale).await?);
        assert_eq!(test.wallet.db.xch_balance().await?, 0);
        assert!(sync_once(&test, &current).await?);
        assert_eq!(test.wallet.db.latest_peak().await?, checkpoint);

        // The two chains share height zero. A delta after that checkpoint would omit
        // this coin on the competing chain: it was created at zero and never spent.
        test.wallet
            .db
            .insert_block(0, Bytes32::default(), None, true)
            .await?;

        // A competing chain that has caught up but never included the spend can undo it.
        for _ in 0..=checkpoint.unwrap().0 {
            stale.lock().await.create_block();
        }
        // Interrupt the fallback after coins are written but before saving its new peak.
        sqlx::query("CREATE TRIGGER fail_peak BEFORE INSERT ON blocks WHEN NEW.is_peak BEGIN SELECT RAISE(ABORT, 'failed peak'); END")
            .execute(&test.pool).await?;
        assert!(!sync_once(&test, &stale).await?);
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        assert_eq!(test.wallet.db.latest_peak().await?, None);
        sqlx::query("DROP TRIGGER fail_peak")
            .execute(&test.pool)
            .await?;

        // Both branches are now caught up. Replaying either must recover its own balance.
        assert!(sync_once(&test, &current).await?);
        assert_eq!(test.wallet.db.xch_balance().await?, 0);
        assert!(sync_once(&test, &stale).await?);
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);
        Ok(())
    }

    #[tokio::test]
    async fn replay_respects_live_spends_and_the_checkpoint_boundary() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let coin = Coin::new(id(8), test.puzzle_hash, 1000);
        let mut tx = test.wallet.db.tx().await?;
        for height in 1..=3 {
            tx.insert_height(height).await?;
        }
        tx.insert_coin(CoinState::new(coin, Some(2), Some(1)))
            .await?;
        tx.commit().await?;
        let expected = test
            .wallet
            .db
            .coin_heights_by_ids(&[coin.coin_id()])
            .await?;
        let events = mpsc::channel(10).0;
        let replay = |states, height| {
            apply_replayed_spends(
                &test.wallet,
                expected.clone(),
                states,
                Some(height),
                &events,
                &test.sender,
            )
        };
        assert!(matches!(
            replay(vec![], 1).await,
            Err(WalletError::PeerMisbehaved)
        ));
        replay(vec![], 0).await?;

        // A newer live spend commits after we requested the earlier state.
        let mut tx = test.wallet.db.tx().await?;
        tx.insert_coin(CoinState::new(coin, Some(3), Some(1)))
            .await?;
        tx.commit().await?;
        replay(vec![CoinState::new(coin, None, Some(1))], 1).await?;
        let mut tx = test.wallet.db.read_tx().await?;
        assert_eq!(
            tx.coin_heights(coin.coin_id()).await?.unwrap().spent_height,
            Some(3)
        );
        Ok(())
    }

    #[tokio::test]
    async fn mixed_subscription_reply_preserves_a_newer_live_spend() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let first = Coin::new(id(1), test.puzzle_hash, 1000);
        let second = Coin::new(id(2), test.puzzle_hash, 500);
        let mut tx = test.wallet.db.tx().await?;
        for height in 1..=3 {
            tx.insert_height(height).await?;
        }
        for coin in [first, second] {
            tx.insert_coin(CoinState::new(coin, None, Some(1))).await?;
        }
        tx.commit().await?;
        let restored = [first.coin_id(), second.coin_id()];
        resubscribe_restored(
            &test.wallet,
            &restored,
            async {
                let mut tx = test.wallet.db.tx().await?;
                tx.mark_coin_spent(second.coin_id(), 3).await?;
                tx.commit().await?;
                Ok(vec![
                    CoinState::new(first, Some(2), Some(1)),
                    CoinState::new(second, None, Some(1)),
                ])
            },
            &mpsc::channel(10).0,
            &test.sender,
        )
        .await?;
        let mut tx = test.wallet.db.read_tx().await?;
        for (coin, height) in [(first, 2), (second, 3)] {
            assert_eq!(
                tx.coin_heights(coin.coin_id()).await?.unwrap().spent_height,
                Some(height)
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn restored_clawback_is_subscribed_by_id() -> anyhow::Result<()> {
        for genesis in [false, true] {
            check_replayed_clawback(genesis, false, 0).await?;
            check_replayed_clawback(genesis, true, 0).await?;
        }
        check_replayed_clawback(false, false, 1).await
    }

    async fn check_replayed_clawback(
        genesis: bool,
        respent: bool,
        creation: u32,
    ) -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let fork = PeerSimulator::new().await?;
        let sender = fork.lock().await.bls(1000);
        let clawback = ClawbackV2::new(sender.puzzle_hash, test.puzzle_hash, 1000, 400, false);
        for _ in 0..creation {
            fork.lock().await.create_block();
        }
        let coin = fork.lock().await.new_coin(clawback.tree_hash().into(), 400);
        fork.lock().await.create_block();
        if respent {
            let mut chain = fork.lock().await;
            chain.create_block();
            let mut ctx = SpendContext::new();
            clawback.recover_coin_spend(
                &mut ctx,
                coin,
                &StandardLayer::new(sender.pk),
                Conditions::new(),
            )?;
            chain.spend_coins(ctx.take(), &[sender.sk])?;
        }
        let mut tx = test.wallet.db.tx().await?;
        tx.insert_height(creation).await?;
        tx.insert_height(creation + 1).await?;
        tx.insert_clawback_p2_puzzle(clawback).await?;
        tx.insert_coin(CoinState::new(coin, Some(creation + 1), Some(creation)))
            .await?;
        tx.update_coin(coin.coin_id(), Bytes32::default(), coin.puzzle_hash)
            .await?;
        tx.commit().await?;

        let (mut manager, _sender, _events) = manager_with_events(Some(test.wallet.clone()));
        if genesis {
            test.wallet.db.remove_peaks_from(0).await?;
        }
        let (peer, receiver) = fork.connect_raw().await?;
        assert!(
            manager
                .try_add_peer(peer.clone(), receiver, true, false)
                .await
        );
        manager.update_tasks().await;
        wait_for_initial_sync(&mut manager).await?;
        if respent {
            let mut tx = test.wallet.db.read_tx().await?;
            assert_eq!(
                tx.coin_heights(coin.coin_id()).await?.unwrap().spent_height,
                Some(2)
            );
            return Ok(());
        }
        assert_eq!(
            test.wallet.db.subscription_coin_ids().await?,
            [coin.coin_id()]
        );
        assert_eq!(
            peer.remove_coin_subscriptions(None).await?.coin_ids,
            [coin.coin_id()]
        );
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_delta_restores_the_input_without_its_change() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let fork = PeerSimulator::new().await?;
        let coin = fork.lock().await.new_coin(test.puzzle_hash, 1000);
        let change = Coin::new(coin.coin_id(), test.puzzle_hash, 400);
        let other = fork.lock().await.new_coin(test.puzzle_hash, 500);
        // The peer still knows this second child by ID even though its delta
        // omitted it. A contradictory parent alone must not delete it.
        let retained = Coin::new(coin.coin_id(), test.puzzle_hash, 350);
        fork.lock().await.insert_coin(retained);
        let pending = Coin::new(retained.coin_id(), test.puzzle_hash, 300);
        let mut tx = test.wallet.db.tx().await?;
        tx.insert_height(0).await?;
        tx.insert_height(1).await?;
        // The spend and change were committed but the new checkpoint never was.
        tx.insert_coin(CoinState::new(coin, Some(1), Some(0)))
            .await?;
        tx.insert_coin(CoinState::new(change, None, Some(1)))
            .await?;
        tx.insert_coin(CoinState::new(pending, None, None)).await?;
        tx.insert_coin(CoinState::new(other, None, Some(0))).await?;
        tx.insert_coin(CoinState::new(retained, None, Some(1)))
            .await?;
        for output in [coin, change, pending, other, retained] {
            tx.update_coin(output.coin_id(), Bytes32::default(), test.puzzle_hash)
                .await?;
        }
        // A pending spend of the orphan must not leave it spendable on cancellation.
        tx.insert_mempool_item(id(9), Signature::default(), 0)
            .await?;
        tx.insert_mempool_item(id(8), Signature::default(), 0)
            .await?;
        tx.insert_mempool_coin(id(8), retained.coin_id(), true, false)
            .await?;
        tx.insert_mempool_coin(id(8), pending.coin_id(), false, true)
            .await?;
        tx.insert_mempool_coin(id(9), other.coin_id(), true, false)
            .await?;
        tx.set_children_synced(coin.coin_id()).await?;
        tx.set_children_synced(other.coin_id()).await?;
        tx.insert_mempool_coin(id(9), change.coin_id(), true, false)
            .await?;
        tx.commit().await?;
        assert_eq!(test.wallet.db.latest_peak().await?.unwrap().0, 0);
        fork.lock().await.create_block();
        assert!(sync_once(&test, &fork).await?);
        let mut tx = test.wallet.db.read_tx().await?;
        assert_eq!(
            tx.coin_heights(coin.coin_id()).await?.unwrap().spent_height,
            None
        );
        assert!(!tx.is_known_coin(change.coin_id()).await?);
        let items = test.wallet.db.mempool_items_with_coins().await?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].hash, id(8));
        assert_eq!(items[0].created[0].coin, pending);
        assert_eq!(items[0].spent[0].coin, retained);
        drop(tx);
        let mut tx = test.wallet.db.tx().await?;
        tx.mark_coin_spent(coin.coin_id(), 1).await?;
        assert!(
            !tx.is_coin_spent_with_children_synced(coin.coin_id())
                .await?
        );
        tx.mark_coin_spent(other.coin_id(), 1).await?;
        assert!(
            !tx.is_coin_spent_with_children_synced(other.coin_id())
                .await?
        );
        Ok(())
    }

    /// Stores peaks with header hashes the simulator's chain doesn't have at each of `heights`,
    /// as if they had been reorged out, then syncs the wallet again.
    async fn resync_with_orphaned_peaks(
        test: &TestWallet,
        heights: impl IntoIterator<Item = u32>,
    ) -> anyhow::Result<()> {
        for height in heights {
            test.wallet
                .db
                .insert_block(height, Bytes32::new([42; 32]), None, true)
                .await?;
        }

        test.sender
            .send(SyncCommand::SwitchWallet {
                wallet: Some(test.wallet.clone()),
                delta_sync: true,
            })
            .await?;

        Ok(())
    }

    #[tokio::test]
    async fn orphaned_peaks_fall_back_to_an_earlier_one() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;
        let good_peak = test.wallet.db.latest_peak().await?.expect("no peak");
        // Two common checkpoints distinguish using the earlier one from clearing
        // everything and recording the same tip again after a full replay.
        test.sim.lock().await.create_block();
        let tip = test.sim.lock().await.header_hash();
        test.state
            .lock()
            .await
            .update_peak(test.peer.socket_addr().ip(), good_peak.0 + 1, tip);
        test.wallet
            .db
            .insert_block(good_peak.0 + 1, tip, None, true)
            .await?;
        let orphaned_heights =
            (1..MAX_PEAK_FALLBACKS as u32).map(|offset| good_peak.0 + 1 + offset);

        resync_with_orphaned_peaks(&test, orphaned_heights).await?;
        test.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;

        assert_eq!(test.state.lock().await.peer_count(), 1);
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);

        assert_eq!(
            test.wallet.db.latest_peak().await?,
            Some((good_peak.0 + 1, tip))
        );
        assert_eq!(
            test.wallet.db.latest_peak_below(good_peak.0 + 1).await?,
            Some(good_peak)
        );

        Ok(())
    }

    #[tokio::test]
    async fn too_many_orphaned_peaks_fall_back_to_genesis() -> anyhow::Result<()> {
        let mut test = TestWallet::new(1000).await?;
        let good_peak = test.wallet.db.latest_peak().await?.expect("no peak");
        let top = good_peak.0 + MAX_PEAK_FALLBACKS as u32 + 1;

        resync_with_orphaned_peaks(&test, good_peak.0 + 1..=top).await?;
        test.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;

        // The peer isn't banned, since peaks a peer on a fork left behind could be the cause.
        assert_eq!(test.state.lock().await.peer_count(), 1);
        assert_eq!(test.wallet.db.xch_balance().await?, 1000);

        // Genesis replay also invalidates the untested orphan below the fallback limit.
        assert_eq!(test.wallet.db.latest_peak().await?, Some(good_peak));

        Ok(())
    }

    #[tokio::test]
    async fn peer_faults_during_the_initial_sync_ban_the_peer() -> anyhow::Result<()> {
        let test = TestWallet::new(0).await?;
        let (mut manager, _sender, mut events) = manager_with_events(Some(test.wallet.clone()));

        let peer = closed_peer().await?;
        let ip = peer.socket_addr().ip();
        manager.state.lock().await.add_peer_at(ip, peer);

        manager.update_tasks().await;
        assert!(matches!(events.recv().await, Some(SyncEvent::Start(_))));
        wait_for_initial_sync(&mut manager).await?;

        assert!(manager.state.lock().await.is_banned(ip));
        assert!(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Idle
        ));
        assert!(matches!(events.try_recv(), Ok(SyncEvent::Stop)));
        assert!(manager.retry_sync_at.is_none());

        Ok(())
    }

    #[tokio::test]
    async fn a_panicked_initial_sync_does_not_ban_the_peer() -> anyhow::Result<()> {
        let (mut manager, _sender, mut events) = manager_with_events(None);
        let ip = IpAddr::from([10, 0, 0, 1]);
        manager
            .state
            .lock()
            .await
            .add_peer_at(ip, unresponsive_peer().await?);

        let task = tokio::spawn(async { panic!("initial sync panicked") });
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
        manager.initial_wallet_sync = InitialWalletSync::Syncing { ip, task };
        manager.poll_tasks().await;

        let state = manager.state.lock().await;
        assert!(state.is_connected(ip));
        assert!(!state.is_banned(ip));
        drop(state);

        assert!(matches!(
            manager.initial_wallet_sync,
            InitialWalletSync::Idle
        ));
        assert!(matches!(events.try_recv(), Ok(SyncEvent::Stop)));
        assert!(manager.retry_sync_at.is_some());

        Ok(())
    }

    #[tokio::test]
    async fn peers_behind_are_disconnected_without_being_banned() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        for _ in 0..10 {
            sim.lock().await.create_block();
        }
        let height = sim.lock().await.height();

        let (mut manager, _sender) = bare_manager(None);
        manager.options.target_peers = 10;
        let current = IpAddr::from([10, 0, 0, 1]);
        let behind = IpAddr::from([10, 0, 0, 2]);
        {
            let mut state = manager.state.lock().await;
            state.add_peer_at(current, unresponsive_peer().await?);
            state.add_peer_at(behind, unresponsive_peer().await?);
            state.update_peak(current, height, Bytes32::default());
            state.update_peak(behind, height - MAX_PEER_LAG - 1, Bytes32::default());
        }

        let (peer, receiver) = sim.connect_raw().await?;
        let ip = peer.socket_addr().ip();
        assert!(manager.try_add_peer(peer, receiver, true, false).await);

        let state = manager.state.lock().await;
        assert!(state.is_connected(ip));
        assert!(state.is_connected(current));
        assert!(!state.is_connected(behind));
        assert!(!state.is_banned(behind));

        Ok(())
    }

    #[tokio::test]
    async fn a_newcomer_behind_the_agreed_peak_is_not_added() -> anyhow::Result<()> {
        let sim = PeerSimulator::new().await?;
        let height = sim.lock().await.height();

        let (mut manager, _sender) = bare_manager(None);
        manager.options.target_peers = 10;
        let ahead = [IpAddr::from([10, 0, 0, 1]), IpAddr::from([10, 0, 0, 2])];
        {
            let mut state = manager.state.lock().await;
            for ip in ahead {
                state.add_peer_at(ip, unresponsive_peer().await?);
                state.update_peak(ip, height + MAX_PEER_LAG + 1, Bytes32::default());
            }
        }

        let (peer, receiver) = sim.connect_raw().await?;
        assert!(!manager.try_add_peer(peer, receiver, true, false).await);

        let state = manager.state.lock().await;
        assert_eq!(state.peer_count(), 2);
        assert!(ahead.iter().all(|&ip| state.is_connected(ip)));

        Ok(())
    }

    #[test]
    fn only_errors_from_the_peer_are_its_fault() {
        assert!(WalletError::PeerMisbehaved.is_peer_fault());
        assert!(WalletError::Client(ClientError::MissingHandshake).is_peer_fault());
        assert!(WalletError::SubscriptionLimitReached.is_peer_fault());
        assert!(WalletError::Reorg.is_peer_fault());
        assert!(
            !WalletError::Database(sage_database::DatabaseError::InvalidLength(0, 32))
                .is_peer_fault()
        );
    }
}
