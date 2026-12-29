use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    chia::{
        bls::{
            DerivableKey, master_to_wallet_hardened, master_to_wallet_hardened_intermediate,
            master_to_wallet_unhardened_intermediate,
        },
        protocol::Message,
        puzzle_types::{DeriveSynthetic, standard::StandardArgs},
    },
    client::{Connector, PeerOptions},
    clvm_traits::clvm_quote,
    prelude::*,
    test::PeerSimulator,
};
use futures_util::{StreamExt, future::BoxFuture, stream};
use sage_config::TESTNET11;
use sage_database::{Database, Derivation, SharedDatabase};
use sqlx::{
    SqlitePool, migrate,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};
use tempfile::TempDir;
use tokio::{
    net::TcpListener,
    sync::{
        Mutex,
        mpsc::{Receiver, Sender},
    },
    time::{sleep, timeout},
};
use tokio_tungstenite::{accept_async, connect_async};
use tracing::debug;

use crate::{
    MempoolSource, PeerState, SyncCommand, SyncEvent, SyncManager, SyncOptions, Timeouts, Wallet,
    WalletError, WalletKind, WalletPeer, run_conditions, vault_p2_puzzle_hash,
};

/// A spend of a coin whose puzzle outputs the given conditions, for transactions that a
/// dApp could put together. The coin doesn't have to exist.
pub fn quoted_spend(
    parent_coin_info: Bytes32,
    amount: u64,
    conditions: Conditions,
) -> anyhow::Result<CoinSpend> {
    let mut ctx = SpendContext::new();
    let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let coin = Coin::new(parent_coin_info, ctx.tree_hash(puzzle).into(), amount);
    Ok(CoinSpend::new(
        coin,
        ctx.serialize(&puzzle)?,
        ctx.serialize(&NodePtr::NIL)?,
    ))
}

/// The timestamps that the coin spends must be confirmed before.
pub fn assert_before_seconds(coin_spends: &[CoinSpend]) -> anyhow::Result<Vec<u64>> {
    let mut timestamps = Vec::new();

    for coin_spend in coin_spends {
        for condition in run_conditions(&coin_spend.puzzle_reveal, &coin_spend.solution)? {
            if let Condition::AssertBeforeSecondsAbsolute(condition) = condition {
                timestamps.push(condition.seconds);
            }
        }
    }

    Ok(timestamps)
}

#[derive(Debug)]
pub struct TestWallet {
    pub sim: Arc<PeerSimulator>,
    pub agg_sig: AggSigConstants,
    pub peer: Peer,
    pub pool: SqlitePool,
    /// Where the wallet's databases are.
    pub folder: TempDir,
    pub wallet: Arc<Wallet>,
    pub master_sk: SecretKey,
    pub puzzle_hash: Bytes32,
    pub hardened_puzzle_hash: Bytes32,
    pub sender: Sender<SyncCommand>,
    pub events: Receiver<SyncEvent>,
    pub index: u32,
    pub state: Arc<Mutex<PeerState>>,
    pub options: SyncOptions,
    /// What the wallet's sync manager looks up announced mempool transactions in.
    pub mempool: Arc<FakeMempool>,
}

impl TestWallet {
    pub async fn new(balance: u64) -> anyhow::Result<Self> {
        Self::new_with_options(balance, default_test_options()).await
    }

    pub async fn next(&self, balance: u64) -> anyhow::Result<Self> {
        self.next_with_options(balance, default_test_options())
            .await
    }

    pub async fn new_with_options(balance: u64, options: SyncOptions) -> anyhow::Result<Self> {
        let sim = PeerSimulator::new().await?;
        Self::with_sim(Arc::new(sim), balance, 0, 0, options).await
    }

    pub async fn next_with_options(
        &self,
        balance: u64,
        options: SyncOptions,
    ) -> anyhow::Result<Self> {
        Self::with_sim(self.sim.clone(), balance, 0, self.index + 1, options).await
    }

    /// Creates a coin worth `balance`, and expects the wallet to sync it along with the
    /// `existing_balance` it already has on the simulator.
    async fn with_sim(
        sim: Arc<PeerSimulator>,
        balance: u64,
        existing_balance: u128,
        key_index: u32,
        options: SyncOptions,
    ) -> anyhow::Result<Self> {
        let (folder, pool, db, shared_db) = test_databases().await?;

        let sk = BlsPair::default().sk.derive_unhardened(key_index);
        let pk = sk.public_key();
        let fingerprint = pk.get_fingerprint();
        let intermediate_pk = master_to_wallet_unhardened_intermediate(&pk);

        let intermediate_hardened_sk = master_to_wallet_hardened_intermediate(&sk);

        let mut tx = db.tx().await?;

        for index in 0..100 {
            let synthetic_key = intermediate_hardened_sk
                .derive_hardened(index)
                .derive_synthetic()
                .public_key();
            let p2_puzzle_hash = StandardArgs::curry_tree_hash(synthetic_key).into();
            tx.insert_custody_p2_puzzle(
                p2_puzzle_hash,
                synthetic_key,
                Derivation {
                    derivation_index: index,
                    is_hardened: true,
                },
            )
            .await?;
        }

        tx.commit().await?;

        let puzzle_hash =
            StandardArgs::curry_tree_hash(intermediate_pk.derive_unhardened(0).derive_synthetic());

        let hardened_puzzle_hash = StandardArgs::curry_tree_hash(
            master_to_wallet_hardened(&sk, 0)
                .derive_synthetic()
                .public_key(),
        );

        if balance > 0 {
            sim.lock().await.new_coin(puzzle_hash.into(), balance);
        }

        let mut test = Self::connect(
            sim,
            folder,
            pool,
            db,
            shared_db,
            fingerprint,
            WalletKind::Bls { intermediate_pk },
            sk,
            [puzzle_hash.into(), hardened_puzzle_hash.into()],
            key_index,
            options,
        )
        .await?;

        test.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;
        assert_eq!(
            test.wallet.db.xch_balance().await?,
            balance as u128 + existing_balance
        );

        Ok(test)
    }

    /// Opens a vault as a wallet on the same simulator, with the keys that Sage has for it.
    pub async fn vault(&self, launcher_id: Bytes32, keys: Vec<PublicKey>) -> anyhow::Result<Self> {
        let (folder, pool, db, shared_db) = test_databases().await?;
        let puzzle_hash = vault_p2_puzzle_hash(launcher_id, 0);

        let mut test = Self::connect(
            self.sim.clone(),
            folder,
            pool,
            db,
            shared_db,
            self.index + 1000,
            WalletKind::Vault { launcher_id, keys },
            self.master_sk.clone(),
            [puzzle_hash, puzzle_hash],
            self.index + 1000,
            self.options,
        )
        .await?;

        test.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;

        Ok(test)
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect(
        sim: Arc<PeerSimulator>,
        folder: TempDir,
        pool: SqlitePool,
        db: Database,
        shared_db: SharedDatabase,
        fingerprint: u32,
        kind: WalletKind,
        master_sk: SecretKey,
        [puzzle_hash, hardened_puzzle_hash]: [Bytes32; 2],
        index: u32,
        options: SyncOptions,
    ) -> anyhow::Result<Self> {
        let state = Arc::new(Mutex::new(PeerState::default()));
        let wallet = Arc::new(Wallet::new(
            db,
            shared_db,
            fingerprint,
            kind,
            TESTNET11_CONSTANTS.genesis_challenge,
            AggSigConstants::new(TESTNET11_CONSTANTS.agg_sig_me_additional_data),
            None,
        ));

        let (mut sync_manager, sender, events) = SyncManager::new(
            options,
            state.clone(),
            Some(wallet.clone()),
            TESTNET11.clone(),
            Connector::Plain,
        );

        let mempool = Arc::new(FakeMempool::default());
        sync_manager.set_mempool_source(Some(mempool.clone()));

        let (peer, receiver) = sim.connect_raw().await?;

        assert!(
            sync_manager
                .try_add_peer(peer.clone(), receiver, true, false)
                .await
        );

        tokio::spawn(sync_manager.sync());

        Ok(TestWallet {
            sim,
            agg_sig: AggSigConstants::new(TESTNET11_CONSTANTS.agg_sig_me_additional_data),
            peer,
            pool,
            folder,
            wallet,
            master_sk,
            puzzle_hash,
            hardened_puzzle_hash,
            sender,
            events,
            index,
            state,
            options,
            mempool,
        })
    }

    pub async fn resync(&mut self) -> anyhow::Result<()> {
        let balance = self.wallet.db.xch_balance().await?;
        *self = Self::with_sim(self.sim.clone(), 0, balance, self.index, self.options).await?;
        Ok(())
    }

    pub async fn transact(&self, coin_spends: Vec<CoinSpend>) -> anyhow::Result<()> {
        let spend_bundle = self
            .wallet
            .sign_transaction(
                SpendBundle::new(coin_spends, Signature::default()),
                &self.agg_sig,
                self.master_sk.clone(),
                false,
            )
            .await?;

        self.push_bundle(spend_bundle).await?;

        Ok(())
    }

    pub async fn push_bundle(&self, spend_bundle: SpendBundle) -> anyhow::Result<()> {
        let peer = self.state.lock().await.acquire_peer().expect("no peer");

        let subscriptions = self
            .wallet
            .insert_submitted_transaction(&peer, spend_bundle, true)
            .await?;

        self.sender
            .send(SyncCommand::SubscribeCoins {
                coin_ids: subscriptions,
            })
            .await?;

        Ok(())
    }

    pub async fn consume_until(&mut self, f: impl Fn(SyncEvent) -> bool) {
        loop {
            let next = timeout(Duration::from_secs(10), self.events.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out listening for event"))
                .unwrap_or_else(|| panic!("missing next event"));

            debug!("Consuming event for wallet {}: {next:?}", self.index);

            if f(next) {
                return;
            }
        }
    }

    pub async fn wait_for_coins(&mut self) {
        self.consume_until(|event| matches!(event, SyncEvent::CoinsUpdated))
            .await;
    }

    pub async fn wait_for_puzzles(&mut self) {
        self.consume_until(|event| matches!(event, SyncEvent::PuzzleBatchSynced))
            .await;
    }

    /// The custody puzzle hash the transaction history shows as the address for a coin.
    pub async fn history_custody(&self, coin_id: Bytes32) -> anyhow::Result<Option<Bytes32>> {
        let (transactions, _) = self.wallet.db.transactions(None, false, 1000, 0).await?;

        let coin = transactions
            .iter()
            .flat_map(|transaction| transaction.created.iter().chain(&transaction.spent))
            .find(|coin| coin.coin.coin_id() == coin_id)
            .unwrap_or_else(|| panic!("coin {coin_id} is missing from the transaction history"));

        Ok(coin.custody_p2_puzzle_hash)
    }

    pub async fn new_block_with_current_time(&self) -> anyhow::Result<u64> {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut sim = self.sim.lock().await;
        sim.set_next_timestamp(timestamp)?;
        sim.create_block();
        Ok(timestamp)
    }
}

/// Empty databases for a wallet, and the one that it shares with others, in a folder that's removed
/// once it's dropped. They're files like the app's, because connections to a database in memory lock
/// each other out of tables, which fails with a deadlock instead of waiting.
pub async fn test_databases() -> anyhow::Result<(TempDir, SqlitePool, Database, SharedDatabase)> {
    let folder = tempfile::tempdir()?;

    let pool = test_pool(&folder, "wallet").await?;
    let db = Database::new(pool.clone());
    db.run_rust_migrations("TXCH".to_string()).await?;

    let shared_db = SharedDatabase::new(test_pool(&folder, "shared").await?);

    Ok((folder, pool, db, shared_db))
}

async fn test_pool(folder: &TempDir, name: &str) -> anyhow::Result<SqlitePool> {
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(folder.path().join(format!("{name}.sqlite")))
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Off)
            .busy_timeout(Duration::from_mins(1)),
    )
    .await?;
    migrate!("../../migrations").run(&pool).await?;
    Ok(pool)
}

pub fn default_test_options() -> SyncOptions {
    SyncOptions {
        target_peers: 0,
        discover_peers: false,
        mempool_discovery: true,
        dns_batch_size: 0,
        connection_batch_size: 0,
        max_peer_age_seconds: 0,
        delta_sync: true,
        puzzle_batch_size_per_peer: 5,
        timeouts: Timeouts {
            sync_delay: Duration::from_millis(100),
            nft_uri_delay: Duration::from_millis(100),
            cat_delay: Duration::from_millis(100),
            puzzle_delay: Duration::from_millis(100),
            transaction_delay: Duration::from_millis(100),
            offer_delay: Duration::from_millis(100),
            vault_operation_delay: Duration::from_millis(100),
            ..Default::default()
        },
        testing: true,
    }
}

/// Connects to a local websocket server that accepts the connection but never answers, like a
/// peer whose connection silently died.
pub async fn unresponsive_peer() -> anyhow::Result<WalletPeer> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;

    tokio::spawn(async move {
        let mut connections = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            if let Ok(ws) = accept_async(stream).await {
                connections.push(ws);
            }
        }
    });

    let (ws, _) = connect_async(format!("ws://{addr}")).await?;
    let (peer, _receiver) = Peer::from_websocket(ws, PeerOptions::default())?;

    Ok(WalletPeer::new(peer))
}

/// Connects to the simulator through a proxy that holds back each message it sends for 30 to
/// 200 ms, like a node that's far away or busy, so replies can arrive long after their request
/// and out of order.
pub async fn slow_peer(sim: &PeerSimulator) -> anyhow::Result<(Peer, Receiver<Message>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let sim_addr = sim.socket_addr();

    tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let (to_wallet, from_wallet) = accept_async(stream).await?.split();
        let (ws, _) = connect_async(format!("ws://{sim_addr}")).await?;
        let (to_sim, from_sim) = ws.split();

        let delayed = from_sim
            .zip(stream::iter((0..).map(|index| 30 + index * 37 % 171)))
            .map(|(message, delay)| async move {
                sleep(Duration::from_millis(delay)).await;
                message
            })
            .buffer_unordered(usize::MAX);

        tokio::try_join!(delayed.forward(to_wallet), from_wallet.forward(to_sim))?;
        anyhow::Ok(())
    });

    let (ws, _) = connect_async(format!("ws://{addr}")).await?;
    Ok(Peer::from_websocket(ws, PeerOptions::default())?)
}

/// Connects to a local websocket server that closes each connection as soon as it's accepted,
/// so every request to the peer fails.
pub async fn closed_peer() -> anyhow::Result<WalletPeer> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            if let Ok(mut ws) = accept_async(stream).await {
                ws.close(None).await.ok();
            }
        }
    });

    let (ws, _) = connect_async(format!("ws://{addr}")).await?;
    let (peer, _receiver) = Peer::from_websocket(ws, PeerOptions::default())?;

    Ok(WalletPeer::new(peer))
}

/// A [`MempoolSource`] that serves the spend bundles added to it, like Coinset's mempool.
#[derive(Debug, Default)]
pub struct FakeMempool {
    spend_bundles: StdMutex<HashMap<Bytes32, SpendBundle>>,
    lookups: StdMutex<Vec<Bytes32>>,
    failing: StdMutex<bool>,
}

impl FakeMempool {
    pub fn add(&self, spend_bundle: SpendBundle) {
        self.add_as(spend_bundle.name(), spend_bundle);
    }

    /// Serves the spend bundle for `transaction_id`, which doesn't have to be its id.
    pub fn add_as(&self, transaction_id: Bytes32, spend_bundle: SpendBundle) {
        self.spend_bundles
            .lock()
            .expect("fake mempool lock")
            .insert(transaction_id, spend_bundle);
    }

    /// Makes every lookup fail, like an API that's down.
    pub fn fail(&self) {
        *self.failing.lock().expect("fake mempool lock") = true;
    }

    /// The transaction ids that have been looked up, in order.
    pub fn lookups(&self) -> Vec<Bytes32> {
        self.lookups.lock().expect("fake mempool lock").clone()
    }
}

impl MempoolSource for FakeMempool {
    fn spend_bundle(
        &self,
        transaction_id: Bytes32,
    ) -> BoxFuture<'_, Result<Option<SpendBundle>, WalletError>> {
        self.lookups
            .lock()
            .expect("fake mempool lock")
            .push(transaction_id);

        if *self.failing.lock().expect("fake mempool lock") {
            return Box::pin(async { Err(WalletError::Coinset("unavailable".to_string())) });
        }

        let spend_bundle = self
            .spend_bundles
            .lock()
            .expect("fake mempool lock")
            .get(&transaction_id)
            .cloned();
        Box::pin(async move { Ok(spend_bundle) })
    }
}

pub(crate) fn test_metadata_singleton(
    ctx: &mut SpendContext,
) -> Result<MetadataSingleton, DriverError> {
    let metadata = ctx.alloc_hashed(&())?;
    let (_, eve) = Launcher::new(Bytes32::new([1; 32]), 1).create_eve_metadata_singleton(
        ctx,
        metadata,
        chia_wallet_sdk::types::puzzles::ANY_METADATA_UPDATER_HASH.into(),
        Bytes32::new([2; 32]),
    )?;
    Ok(eve)
}
