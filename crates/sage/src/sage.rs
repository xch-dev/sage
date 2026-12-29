use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Once},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    chia::bls::master_to_wallet_unhardened_intermediate,
    client::{Connector, create_rustls_connector, load_ssl_cert},
    coinset::CoinsetClient,
    prelude::*,
};
use indexmap::IndexMap;
use sage_api::{Unit, XCH};
use sage_config::{
    Config, Network, NetworkList, OldConfig, OldNetwork, WALLET_CONFIG_VERSION,
    Wallet as WalletEntry, WalletConfig, WalletKind as ConfigWalletKind, is_old_config,
    migrate_config, migrate_networks,
};
use sage_database::{Database, SharedDatabase};
use sage_keychain::Keychain;
use sage_wallet::{
    INITIAL_VAULT_ADDRESSES, PeerState, SyncCommand, SyncEvent, SyncManager, SyncOptions, Timeouts,
    VaultPreview, Wallet, WalletError, WalletKind,
};
use serde::de::DeserializeOwned;
use sqlx::{
    ConnectOptions, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use tokio::{
    sync::{Mutex, mpsc},
    task::JoinHandle,
};
use tracing::{Level, error, info, warn};
use tracing_appender::rolling::{Builder, Rotation};
use tracing_subscriber::{
    EnvFilter, Layer, Registry, filter::filter_fn, fmt, layer::SubscriberExt,
};

use crate::{
    DataDirLock, EnteredRecoveryKeys, Error, LinkedVaults, OperationRetry, PendingHandleSends,
    PreparedVaultSpends, Result, VaultKeySearch, peers::Peers,
};

static LOGGING_SETUP: Once = Once::new();

/// Vaults that were found on chain, by genesis challenge and launcher ID.
type VaultPreviews = HashMap<(Bytes32, Bytes32), Arc<VaultPreview>>;

#[derive(Debug)]
pub struct Sage {
    pub path: PathBuf,
    pub config: Config,
    pub wallet_config: WalletConfig,
    pub network_list: NetworkList,
    pub keychain: Keychain,
    pub wallet: Option<Arc<Wallet>>,
    pub peer_state: Arc<Mutex<PeerState>>,
    pub command_sender: mpsc::Sender<SyncCommand>,
    pub unit: Unit,
    pub test: bool,
    /// Shared between requests so that connections are reused.
    pub http_client: reqwest::Client,
    /// The handle recipients of transactions which haven't been submitted yet.
    pub pending_handle_sends: Arc<std::sync::Mutex<PendingHandleSends>>,
    /// Mint requests keep downloaded files in memory until the summary is
    /// built. Keep one batch at a time and always take this before the spend lock.
    pub(crate) mint_lock: Mutex<()>,
    pub prepared_vault_spends: Arc<std::sync::Mutex<PreparedVaultSpends>>,
    /// The vaults that were found most recently, by network and launcher, so that importing one
    /// doesn't look all of it up again.
    pub vault_previews: Arc<std::sync::Mutex<VaultPreviews>>,
    /// Recovery keys that were only entered to start a recovery, by launcher. They're never saved,
    /// and are only needed until the recovery has started.
    pub entered_recovery_keys: Arc<std::sync::Mutex<EnteredRecoveryKeys>>,
    /// When to go on with what's being done to the open vault, after that went wrong.
    pub vault_operation_retry: Arc<std::sync::Mutex<OperationRetry>>,
    /// The keys that the keychain was searched for, but doesn't have.
    pub missing_vault_keys: Arc<std::sync::Mutex<VaultKeySearch>>,
    /// The vaults that aren't open, once they're linked to their keys.
    pub linked_vaults: Option<LinkedVaults>,
    /// Where fee estimates are fetched from in place of the network's Coinset API, such as the
    /// sandbox's stand-in for it. It's used in tests too, which otherwise never fetch them.
    pub fee_estimator: Option<CoinsetClient>,
    /// Sent the fingerprint of each wallet that is deleted.
    pub deleted_wallets: Option<mpsc::UnboundedSender<u32>>,
    /// Whether the config and keychain can be saved. This is only the case once initialization
    /// has started, and stops if it fails, since the state in memory may then be incomplete.
    writable: bool,
    data_dir_lock: Option<DataDirLock>,
}

impl Sage {
    pub fn new(path: &Path, test: bool) -> Self {
        Self {
            path: path.to_path_buf(),
            config: Config::default(),
            wallet_config: WalletConfig::default(),
            network_list: NetworkList::default(),
            keychain: Keychain::default(),
            wallet: None,
            peer_state: Arc::new(Mutex::new(PeerState::default())),
            command_sender: mpsc::channel(1).0,
            unit: XCH.clone(),
            test,
            http_client: reqwest::Client::new(),
            pending_handle_sends: Arc::default(),
            mint_lock: Mutex::default(),
            prepared_vault_spends: Arc::default(),
            vault_previews: Arc::default(),
            entered_recovery_keys: Arc::default(),
            vault_operation_retry: Arc::default(),
            missing_vault_keys: Arc::default(),
            linked_vaults: None,
            fee_estimator: None,
            deleted_wallets: None,
            writable: false,
            data_dir_lock: None,
        }
    }

    pub async fn initialize(&mut self) -> Result<mpsc::Receiver<SyncEvent>> {
        self.writable = true;

        let result = self.try_initialize().await;

        if let Err(error) = &result {
            error!("Failed to initialize Sage: {error}");
            self.writable = false;
        }

        result
    }

    async fn try_initialize(&mut self) -> Result<mpsc::Receiver<SyncEvent>> {
        fs::create_dir_all(&self.path)?;

        // This must happen before anything is read, so that the state can't be stale.
        self.data_dir_lock = Some(DataDirLock::acquire(&self.path)?);

        self.setup_keys()?;
        self.setup_config()?;
        self.setup_logging()?;

        if let Some(DataDirLock::Unsupported(error)) = &self.data_dir_lock {
            warn!("File locking is not supported for the data directory: {error}");
        }
        self.migrate_wallet_config()?;

        let (receiver, sync_task) = self.setup_sync_manager()?;

        // Don't leave the sync manager running if initialization fails.
        if let Err(error) = self.setup_peers().await {
            sync_task.abort();
            self.command_sender = mpsc::channel(1).0;
            return Err(error);
        }

        info!("Sage wallet initialized");

        Ok(receiver)
    }

    fn setup_logging(&mut self) -> Result<()> {
        let log_level: Level = self.config.global.log_level.parse()?;

        // Common filter string
        let filter_string = format!("{log_level},rustls=off,tungstenite=off,h2=off,hyper=off");

        let file_layer = if self.test {
            None
        } else {
            let log_dir = self.path.join("log");

            if !log_dir.exists() {
                std::fs::create_dir_all(&log_dir)?;
            }

            // Create rotated log file
            let log_file = Builder::new()
                .filename_prefix("app.log")
                .rotation(Rotation::DAILY)
                .max_log_files(3)
                .build(log_dir)?;

            // File layer - always without ANSI
            Some(
                fmt::layer()
                    .with_target(false)
                    .with_ansi(false)
                    .with_writer(log_file)
                    .compact()
                    .with_filter(EnvFilter::new(&filter_string)),
            )
        };

        // Terminal layer - with ANSI and additional formatting
        let terminal_layer = fmt::layer()
            .with_target(false)
            .with_ansi(true) // Explicitly enable ANSI for terminal
            .compact()
            .with_filter(EnvFilter::new(&filter_string));

        // Build subscriber differently based on platform
        let subscriber = Registry::default()
            .with(file_layer)
            .with(terminal_layer.with_filter(filter_fn(|_| !cfg!(mobile))));

        // Initialize the subscriber
        LOGGING_SETUP.call_once(|| {
            if let Err(error) = tracing::subscriber::set_global_default(subscriber) {
                error!("Failed to set global default logger: {error}");
            }
        });

        Ok(())
    }

    fn setup_keys(&mut self) -> Result<()> {
        let key_path = self.path.join("keys.bin");

        if key_path.try_exists()? {
            let data = fs::read(&key_path)?;
            self.keychain = Keychain::from_bytes(&data)?;
        } else {
            write_atomic(&key_path, self.keychain.to_bytes()?)?;
        }

        Ok(())
    }

    /// Upgrades `wallets.toml` to the current version.
    fn migrate_wallet_config(&mut self) -> Result<()> {
        if self.wallet_config.version >= WALLET_CONFIG_VERSION {
            return Ok(());
        }

        // Before version 1, every key in the keychain was a wallet, so keys without an entry
        // would otherwise be inaccessible. This only happens once, since the keychain can now
        // hold keys that aren't wallets.
        let mut missing: Vec<u32> = self
            .keychain
            .fingerprints()
            .filter(|&fingerprint| self.wallet_entry(fingerprint).is_none())
            .collect();

        missing.sort_unstable();

        for fingerprint in missing {
            warn!("Recovering wallet {fingerprint}, which is in the keychain but not the config");

            self.wallet_config.wallets.push(WalletEntry {
                fingerprint,
                ..Default::default()
            });
        }

        self.wallet_config.version = WALLET_CONFIG_VERSION;
        self.save_config()
    }

    fn setup_config(&mut self) -> Result<()> {
        let config_path = self.path.join("config.toml");
        let wallet_config_path = self.path.join("wallets.toml");
        let network_list_path = self.path.join("networks.toml");

        if config_path.try_exists()? {
            let config_text = fs::read_to_string(&config_path)?;

            if is_old_config(&config_text) {
                let old_config: OldConfig = parse_config_file(&config_path, &config_text)?;
                let (config, wallet_config) = migrate_config(old_config)?;
                self.config = config;
                write_atomic(&config_path, toml::to_string_pretty(&self.config)?)?;
                write_atomic(&wallet_config_path, toml::to_string_pretty(&wallet_config)?)?;
            } else {
                self.config = parse_config_file(&config_path, &config_text)?;
            }
        } else {
            write_atomic(&config_path, toml::to_string_pretty(&self.config)?)?;
        }

        // This is loaded separately, so that a missing main config doesn't overwrite the wallets.
        if wallet_config_path.try_exists()? {
            let wallet_config_text = fs::read_to_string(&wallet_config_path)?;
            self.wallet_config = parse_config_file(&wallet_config_path, &wallet_config_text)?;
        } else {
            write_atomic(
                &wallet_config_path,
                toml::to_string_pretty(&self.wallet_config)?,
            )?;
        }

        if network_list_path.try_exists()? {
            let text = fs::read_to_string(&network_list_path)?;

            // An empty file isn't an old network list, since migrating it would remove every network.
            if let Some(old_network_list) = toml::from_str::<IndexMap<String, OldNetwork>>(&text)
                .ok()
                .filter(|networks| !networks.is_empty())
            {
                self.network_list = migrate_networks(old_network_list);
                write_atomic(
                    &network_list_path,
                    toml::to_string_pretty(&self.network_list)?,
                )?;
            } else {
                self.network_list = parse_config_file(&network_list_path, &text)?;
            }
        } else {
            write_atomic(
                &network_list_path,
                toml::to_string_pretty(&self.network_list)?,
            )?;
        }

        Ok(())
    }

    fn setup_ssl(&mut self) -> Result<Connector> {
        let ssl_dir = self.path.join("ssl");
        if !ssl_dir.try_exists()? {
            fs::create_dir_all(&ssl_dir)?;
        }

        let cert = load_ssl_cert(
            ssl_dir
                .join("wallet.crt")
                .to_str()
                .expect("invalid crt file name"),
            ssl_dir
                .join("wallet.key")
                .to_str()
                .expect("invalid key file name"),
        )?;

        Ok(create_rustls_connector(&cert)?)
    }

    fn setup_sync_manager(&mut self) -> Result<(mpsc::Receiver<SyncEvent>, JoinHandle<()>)> {
        let connector = self.setup_ssl()?;

        let (sync_manager, command_sender, receiver) = SyncManager::new(
            SyncOptions {
                target_peers: self.config.network.target_peers.try_into()?,
                discover_peers: self.config.network.discover_peers,
                mempool_discovery: self.config.network.mempool_discovery,
                max_peer_age_seconds: 3600 * 8,
                dns_batch_size: 10,
                connection_batch_size: 30,
                delta_sync: self
                    .wallet_config()
                    .cloned()
                    .unwrap_or_default()
                    .delta_sync(&self.wallet_config.defaults),
                puzzle_batch_size_per_peer: 5,
                timeouts: if self.test {
                    Timeouts {
                        sync_delay: Duration::from_millis(100),
                        nft_uri_delay: Duration::from_millis(100),
                        cat_delay: Duration::from_millis(100),
                        puzzle_delay: Duration::from_millis(100),
                        transaction_delay: Duration::from_millis(100),
                        offer_delay: Duration::from_millis(100),
                        vault_operation_delay: Duration::from_millis(100),
                        ..Default::default()
                    }
                } else {
                    Timeouts::default()
                },
                testing: self.test,
            },
            self.peer_state.clone(),
            self.wallet.clone(),
            self.network().clone(),
            connector,
        );

        let sync_task = tokio::spawn(sync_manager.sync());
        self.command_sender = command_sender;

        Ok((receiver, sync_task))
    }

    pub async fn switch_network(&mut self) -> Result<()> {
        self.command_sender
            .send(SyncCommand::SwitchNetwork(Box::new(self.network().clone())))
            .await?;

        Ok(())
    }

    pub async fn switch_wallet(&mut self) -> Result<()> {
        self.pending_handle_sends
            .lock()
            .expect("pending handle sends lock poisoned")
            .clear();

        self.reload_wallet().await
    }

    /// Reloads the open wallet after a change to its keys. A payment under review still
    /// needs its handles rechecked. Use `switch_wallet` if the wallet or network changed.
    pub(crate) async fn reload_wallet(&mut self) -> Result<()> {
        // Recovery keys that were only entered are for the vault that's open.
        if self.wallet.as_ref().map(|wallet| wallet.fingerprint) != self.config.global.fingerprint {
            self.forget_all_entered_keys();
        }

        let Some(fingerprint) = self.config.global.fingerprint else {
            self.wallet = None;
            self.switch_network().await?;

            self.command_sender
                .send(SyncCommand::SwitchWallet {
                    wallet: None,
                    delta_sync: self.wallet_config.defaults.delta_sync,
                })
                .await?;

            return Ok(());
        };

        self.switch_network().await?;

        let wallet_config = self.wallet_config().cloned().unwrap_or_default();
        let wallet = Arc::new(self.load_wallet(fingerprint).await?);
        self.release_held_coins(&wallet.db, fingerprint).await?;

        wallet.set_transaction_expiration(self.wallet_config.defaults.transaction_expiration());

        self.wallet = Some(wallet.clone());
        self.unit = Unit {
            ticker: self.network().ticker.clone(),
            precision: self.network().precision,
        };

        // The vault that was open until now could have changed.
        self.linked_vaults = None;

        // Sage could have more of the vault's keys than when it was last open.
        if let Err(error) = self.reconsider_finishing().await {
            warn!("Failed to check whether the vault's recovery should still be finished: {error}");
        }

        self.command_sender
            .send(SyncCommand::SwitchWallet {
                wallet: Some(wallet),
                delta_sync: wallet_config.delta_sync(&self.wallet_config.defaults),
            })
            .await?;

        Ok(())
    }

    /// Opens a wallet's database, and gets it ready to be used. The wallet has to be on the current
    /// network. It isn't synced unless it's the one that's switched to.
    pub(crate) async fn load_wallet(&self, fingerprint: u32) -> Result<Wallet> {
        let kind = self.wallet_kind(fingerprint)?;

        let pool = self.connect_to_database(fingerprint).await?;
        let db = Database::new(pool);

        db.run_rust_migrations(self.network().ticker.clone())
            .await?;

        // `wallets.toml` defines what a watch wallet watches, so the database follows it before
        // syncing. Sync subscribes to every watched puzzle hash in the database.
        if let Some(p2_puzzle_hashes) = self.watched_p2_puzzle_hashes(fingerprint) {
            watch_p2_puzzles(&db, p2_puzzle_hashes).await?;
        }

        let shared_db = self.connect_to_shared_database(fingerprint).await?;

        let change_address = self
            .wallet_entry(fingerprint)
            .and_then(|wallet| wallet.change_address.as_ref())
            .map(|address| Address::decode(address))
            .transpose()?
            .map(|address| address.puzzle_hash);

        let wallet = Wallet::new(
            db.clone(),
            shared_db,
            fingerprint,
            kind,
            self.network().genesis_challenge,
            AggSigConstants::new(self.network().agg_sig_me()),
            change_address,
        );

        if wallet.kind.launcher_id().is_some() {
            let mut tx = db.tx().await?;
            wallet
                .insert_vault_addresses(&mut tx, INITIAL_VAULT_ADDRESSES)
                .await?;
            tx.commit().await?;
        }

        Ok(wallet)
    }

    pub async fn setup_peers(&mut self) -> Result<()> {
        let peer_dir = self.path.join("peers");

        if !peer_dir.exists() {
            fs::create_dir_all(&peer_dir)?;
        }

        let peer_path = peer_dir.join(format!("{}.bin", self.network_id()));

        let peers = if peer_path.try_exists()? {
            Peers::from_bytes(&fs::read(&peer_path)?).unwrap_or_else(|error| {
                error!("Failed to load peers, reverting to default: {error}");
                Peers::default()
            })
        } else {
            Peers::default()
        };

        let mut state = self.peer_state.lock().await;

        for (&ip, &timestamp) in &peers.banned {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time before epoch")
                .as_secs();

            if now >= timestamp {
                continue;
            }

            state.ban(ip, Duration::from_secs(timestamp - now), "already banned");
        }

        for &ip in &peers.connections {
            if state.peer(ip).is_some() {
                continue;
            }

            self.command_sender
                .send(SyncCommand::ConnectPeer {
                    ip,
                    user_managed: false,
                })
                .await?;
        }

        for &ip in &peers.user_managed {
            if state.peer(ip).is_some() {
                continue;
            }

            self.command_sender
                .send(SyncCommand::ConnectPeer {
                    ip,
                    user_managed: true,
                })
                .await?;
        }

        Ok(())
    }

    pub async fn save_peers(&self) -> Result<()> {
        let peer_dir = self.path.join("peers");

        if !peer_dir.exists() {
            fs::create_dir_all(&peer_dir)?;
        }

        let mut peers = Peers::default();
        let mut state = self.peer_state.lock().await;

        for peer in state.user_managed_peers() {
            peers.user_managed.insert(peer.socket_addr().ip());
        }

        for peer in state.auto_discovered_peers() {
            peers.connections.insert(peer.socket_addr().ip());
        }

        for (&ip, &ban) in state.banned_peers() {
            peers.banned.insert(ip, ban);
        }

        let peer_path = peer_dir.join(format!("{}.bin", self.network_id()));
        fs::write(&peer_path, peers.to_bytes()?)?;

        Ok(())
    }

    pub fn parse_address(&self, input: String) -> Result<Bytes32> {
        let address = Address::decode(&input)?;

        if address.prefix != self.network().prefix() {
            return Err(Error::AddressPrefix(address.prefix));
        }

        Ok(address.puzzle_hash)
    }

    pub async fn connect_to_database(&self, fingerprint: u32) -> Result<SqlitePool> {
        let path = self.wallet_db_path(fingerprint)?;
        self.connect_to_pool(path).await
    }

    pub async fn connect_to_pool(&self, path: PathBuf) -> Result<SqlitePool> {
        let pool = SqlitePoolOptions::new()
            .connect_with(
                SqliteConnectOptions::from_str(&format!("sqlite://{}?mode=rwc", path.display()))?
                    .journal_mode(SqliteJournalMode::Wal)
                    .log_statements(log::LevelFilter::Trace)
                    .synchronous(SqliteSynchronous::Normal)
                    .busy_timeout(Duration::from_mins(1)),
            )
            .await?;

        if let Err(_error) = sqlx::migrate!("../../migrations").run(&pool).await {
            return Err(Error::DatabaseVersionTooOld);
        }

        update_query_planner_stats(&pool).await;

        Ok(pool)
    }

    /// Connects to the database shared by every wallet on the network of the given wallet.
    pub async fn connect_to_shared_database(&self, fingerprint: u32) -> Result<SharedDatabase> {
        let path = self.shared_db_path(fingerprint)?;

        // This is told apart from the wallet's own database failing to migrate, since deleting that
        // one wouldn't help.
        match self.connect_to_pool(path).await {
            Ok(pool) => Ok(SharedDatabase::new(pool)),
            Err(Error::DatabaseVersionTooOld) => Err(Error::SharedDatabaseVersionTooOld),
            Err(error) => Err(error),
        }
    }

    /// The database shared by every wallet on the network of the given wallet, for the
    /// address book and verified handle mappings. Each network has its own, since addresses
    /// and handle registries differ between networks.
    pub fn shared_db_path(&self, fingerprint: u32) -> Result<PathBuf> {
        let path = self.path.join("shared");
        fs::create_dir_all(&path)?;

        // Wallet databases are named after the network a wallet is switched to, which for a
        // custom network can differ from its ID. Every wallet on a network must share one
        // database, so this always uses the network's ID.
        let network_id = match self
            .wallet_entry(fingerprint)
            .and_then(|wallet| wallet.network.as_deref())
        {
            Some(name) => self
                .network_list
                .by_name(name)
                .map_or_else(|| name.to_string(), Network::network_id),
            None => self.default_network().network_id(),
        };

        Ok(path.join(format!("{network_id}.sqlite")))
    }

    pub fn wallet_db_path(&self, fingerprint: u32) -> Result<PathBuf> {
        let path = self.path.join("wallets").join(fingerprint.to_string());
        fs::create_dir_all(&path)?;
        let path = path.join(format!("{}.sqlite", self.wallet_network_id(fingerprint)));
        Ok(path)
    }

    /// The network a wallet uses, which may differ from the default network.
    pub(crate) fn wallet_network_id(&self, fingerprint: u32) -> String {
        self.wallet_entry(fingerprint)
            .and_then(|wallet| wallet.network.clone())
            .unwrap_or_else(|| self.default_network().network_id())
    }

    pub fn wallet_config(&self) -> Option<&sage_config::Wallet> {
        self.config
            .global
            .fingerprint
            .and_then(|fingerprint| self.wallet_entry(fingerprint))
    }

    pub fn network(&self) -> &Network {
        if let Some(wallet) = self.wallet_config()
            && let Some(network) = &wallet.network
        {
            return self
                .network_list
                .by_name(network)
                .expect("network not found");
        }

        self.default_network()
    }

    pub(crate) fn default_network(&self) -> &Network {
        self.network_list
            .by_name(&self.config.network.default_network)
            .expect("network not found")
    }

    pub fn network_id(&self) -> String {
        self.network().network_id()
    }

    /// The entry in `wallets.toml`, which defines what kind of wallet this is.
    pub fn wallet_entry(&self, fingerprint: u32) -> Option<&WalletEntry> {
        self.wallet_config
            .wallets
            .iter()
            .find(|wallet| wallet.fingerprint == fingerprint)
    }

    /// Whether `address` is an address on the current network.
    pub fn is_valid_address(&self, address: &str) -> bool {
        Address::decode(address).is_ok_and(|address| address.prefix == self.network().prefix())
    }

    /// Moves a wallet to `index` in the wallet list, or to the end if `index` is past it.
    pub fn move_key(&mut self, fingerprint: u32, index: u32) -> Result<()> {
        let old_index = self
            .wallet_config
            .wallets
            .iter()
            .position(|wallet| wallet.fingerprint == fingerprint)
            .ok_or(Error::UnknownFingerprint)?;

        let wallet = self.wallet_config.wallets.remove(old_index);
        let index = (index as usize).min(self.wallet_config.wallets.len());
        self.wallet_config.wallets.insert(index, wallet);
        self.save_config()
    }

    /// The wallets that use the key with this fingerprint. That's the BLS wallet with the same
    /// fingerprint, and any vaults that it was added to.
    pub fn wallets_using_key(&self, fingerprint: u32) -> impl Iterator<Item = &WalletEntry> {
        self.wallet_config
            .wallets
            .iter()
            .filter(move |wallet| match &wallet.kind {
                ConfigWalletKind::Bls => wallet.fingerprint == fingerprint,
                ConfigWalletKind::Watch { .. } => false,
                ConfigWalletKind::Vault { keys, .. } => {
                    keys.iter().any(|key| key.fingerprint == fingerprint)
                }
            })
    }

    pub fn is_key_used(&self, fingerprint: u32) -> bool {
        self.wallets_using_key(fingerprint).next().is_some()
    }

    /// Determines how the wallet with this fingerprint is opened.
    pub fn wallet_kind(&self, fingerprint: u32) -> Result<WalletKind> {
        let wallet = self
            .wallet_entry(fingerprint)
            .ok_or(Error::UnknownFingerprint)?;

        Ok(match &wallet.kind {
            ConfigWalletKind::Bls => {
                let master_pk = self
                    .keychain
                    .extract_public_key(fingerprint)?
                    .ok_or(Error::UnknownFingerprint)?;

                WalletKind::Bls {
                    intermediate_pk: master_to_wallet_unhardened_intermediate(&master_pk),
                }
            }
            ConfigWalletKind::Watch { p2_puzzle_hashes } => {
                if p2_puzzle_hashes.is_empty() {
                    return Err(Error::NoWatchAddresses);
                }

                WalletKind::Watch
            }
            ConfigWalletKind::Vault { launcher_id, keys } => {
                let mut available = Vec::new();

                // A key whose secret is missing, such as after restoring an older `keys.bin`, can't
                // be used, but the vault can still be opened.
                for key in keys {
                    if self.keychain.has_secret_key(key.fingerprint) {
                        available.push(PublicKey::from_bytes(&key.public_key.to_bytes())?);
                    }
                }

                WalletKind::Vault {
                    launcher_id: *launcher_id,
                    keys: available,
                }
            }
        })
    }

    /// The p2 puzzle hashes that a watch wallet watches, in order. `None` for other kinds.
    pub fn watched_p2_puzzle_hashes(&self, fingerprint: u32) -> Option<&[Bytes32]> {
        match &self.wallet_entry(fingerprint)?.kind {
            ConfigWalletKind::Watch { p2_puzzle_hashes } => Some(p2_puzzle_hashes),
            ConfigWalletKind::Bls | ConfigWalletKind::Vault { .. } => None,
        }
    }

    /// Whether the open wallet is a watch wallet, which can't create or sign transactions.
    pub fn is_watch_only(&self) -> bool {
        self.wallet
            .as_ref()
            .is_some_and(|wallet| matches!(wallet.kind, WalletKind::Watch))
    }

    /// The secret key that signs for the wallet. Watch wallets never have one, and cold BLS
    /// wallets only have their public key.
    pub(crate) fn master_secret_key(&self, wallet: &Wallet) -> Result<SecretKey> {
        match wallet.kind {
            WalletKind::Bls { .. } => {}
            WalletKind::Watch => return Err(WalletError::WatchOnly.into()),
            WalletKind::Vault { .. } => return Err(WalletError::ViewOnlyVault.into()),
        }

        let (_mnemonic, Some(master_sk)) =
            self.keychain.extract_secrets(wallet.fingerprint, b"")?
        else {
            return Err(Error::NoSigningKey);
        };

        Ok(master_sk)
    }

    pub fn wallet(&self) -> Result<Arc<Wallet>> {
        let Some(fingerprint) = self.config.global.fingerprint else {
            return Err(Error::NotLoggedIn);
        };

        if self.wallet_entry(fingerprint).is_none() {
            return Err(Error::UnknownFingerprint);
        }

        let wallet = self.wallet.as_ref().ok_or(Error::NotLoggedIn)?;

        if wallet.fingerprint != fingerprint {
            return Err(Error::NotLoggedIn);
        }

        Ok(wallet.clone())
    }

    fn ensure_writable(&self) -> Result<()> {
        if self.writable {
            Ok(())
        } else {
            Err(Error::NotInitialized)
        }
    }

    pub(crate) fn save_app_config(&self) -> Result<()> {
        self.ensure_writable()?;
        write_atomic(
            &self.path.join("config.toml"),
            toml::to_string_pretty(&self.config)?,
        )
    }

    pub fn save_config(&self) -> Result<()> {
        self.save_app_config()?;
        let wallet_config = toml::to_string_pretty(&self.wallet_config)?;
        write_atomic(&self.path.join("wallets.toml"), wallet_config)?;
        let network_list = toml::to_string_pretty(&self.network_list)?;
        write_atomic(&self.path.join("networks.toml"), network_list)?;
        Ok(())
    }

    pub(crate) fn persist_wallet_deletion(
        &self,
        removed_keys: &[u32],
        original: &WalletConfig,
        directory: &Path,
    ) -> Result<()> {
        self.ensure_writable()?;
        // Stage writes first so a full disk doesn't cost the user their database or key.
        let wallets = self.path.join("wallets.toml");
        let keys = self.path.join("keys.bin");
        let save_wallets = prepare_write(&wallets, toml::to_string_pretty(&self.wallet_config)?)?;
        let save_keys = if removed_keys.is_empty() {
            None
        } else {
            Some(prepare_write(
                &keys,
                self.keychain.to_bytes_without(removed_keys)?,
            )?)
        };

        let restore_wallets = prepare_write(&wallets, toml::to_string_pretty(original)?)?;
        commit_wallet_files(
            save_wallets,
            restore_wallets,
            save_keys,
            || self.save_keychain(),
            || {
                if directory.try_exists()? {
                    fs::remove_dir_all(directory)?;
                }
                Ok(())
            },
        )
    }

    pub fn save_keychain(&self) -> Result<()> {
        self.ensure_writable()?;

        write_atomic(&self.path.join("keys.bin"), self.keychain.to_bytes()?)?;
        Ok(())
    }
}

// A successful staging write doesn't guarantee the destination can be replaced.
// Keep the databases intact until both replacements succeed. The live keychain
// still contains the original key until cleanup succeeds, so it can be restored
// without leaving another copy of the key on disk during a successful deletion.
fn commit_wallet_files(
    save_wallets: impl FnOnce() -> Result<()>,
    restore_wallets: impl FnOnce() -> Result<()>,
    save_keys: Option<impl FnOnce() -> Result<()>>,
    restore_keys: impl FnOnce() -> Result<()>,
    remove_databases: impl FnOnce() -> Result<()>,
) -> Result<()> {
    save_wallets()?;
    let changed_keys = save_keys.is_some();
    if let Some(save_keys) = save_keys
        && let Err(error) = save_keys()
    {
        restore_wallets()?;
        return Err(error);
    }
    if let Err(error) = remove_databases() {
        let restored = if changed_keys { restore_keys() } else { Ok(()) };
        restore_wallets()?;
        restored?;
        return Err(error);
    }
    Ok(())
}

/// Refreshes the query planner's table statistics.
async fn update_query_planner_stats(pool: &SqlitePool) {
    if let Err(error) = Database::new(pool.clone()).analyze().await {
        warn!("Failed to update query planner stats: {error}");
    } else {
        info!("Updated database query planner statistics");
    }
}

fn parse_config_file<T: DeserializeOwned>(path: &Path, text: &str) -> Result<T> {
    toml::from_str(text).map_err(|error| Error::InvalidConfig {
        path: path.display().to_string(),
        error,
    })
}

/// Writes to a temporary file in the same directory, then renames it over the destination, so
/// that a crash or power loss can't leave the file truncated or empty.
pub(crate) fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    prepare_write(path, contents)?()
}

fn prepare_write(
    path: &Path,
    contents: impl AsRef<[u8]>,
) -> Result<impl FnOnce() -> Result<()> + '_> {
    if path.is_dir() {
        return Err(std::io::Error::from(std::io::ErrorKind::IsADirectory).into());
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(contents.as_ref())?;
    file.as_file().sync_all()?;
    Ok(move || {
        file.persist(path).map_err(|error| error.error)?;

        // Sync the directory too, so that the rename itself survives a power loss. The file has
        // already been replaced at this point, so a filesystem that doesn't support this is fine.
        #[cfg(unix)]
        if let Err(error) = fs::File::open(dir).and_then(|dir| dir.sync_all()) {
            warn!("Failed to sync directory {}: {error}", dir.display());
        }

        Ok(())
    })
}

/// Makes the database watch exactly these p2 puzzle hashes, and returns the ones it didn't watch
/// yet. Coins synced for puzzle hashes that are no longer watched are deleted.
pub(crate) async fn watch_p2_puzzles(
    db: &Database,
    p2_puzzle_hashes: &[Bytes32],
) -> Result<Vec<Bytes32>> {
    let existing: HashSet<Bytes32> = db.external_p2_puzzle_hashes().await?.into_iter().collect();
    let watched: HashSet<Bytes32> = p2_puzzle_hashes.iter().copied().collect();

    let mut tx = db.tx().await?;

    for &p2_puzzle_hash in existing.difference(&watched) {
        tx.delete_external_p2_puzzle(p2_puzzle_hash).await?;
    }

    let mut added = Vec::new();

    for &p2_puzzle_hash in p2_puzzle_hashes {
        if !existing.contains(&p2_puzzle_hash) && !added.contains(&p2_puzzle_hash) {
            tx.insert_external_p2_puzzle(p2_puzzle_hash).await?;
            added.push(p2_puzzle_hash);
        }
    }

    tx.commit().await?;

    Ok(added)
}

#[cfg(test)]
mod tests {
    use sage_api::{DeleteDatabase, DeleteKey, DeleteWallet};
    use sage_config::{RpcAccess, VaultKey};
    use tempfile::TempDir;

    use super::*;

    fn load(path: &Path) -> Result<Sage> {
        let mut sage = Sage::new(path, true);
        sage.writable = true;
        sage.setup_keys()?;
        sage.setup_config()?;
        sage.migrate_wallet_config()?;
        Ok(sage)
    }

    fn wallet_order(sage: &Sage) -> Vec<u32> {
        sage.wallet_config
            .wallets
            .iter()
            .map(|wallet| wallet.fingerprint)
            .collect()
    }

    #[test]
    fn a_failed_save_keeps_the_rpc_access_on_disk() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;
        sage.set_rpc_access(RpcAccess::ReadOnly)?;

        // Another file that can't be written doesn't matter.
        fs::remove_file(dir.path().join("networks.toml"))?;
        fs::create_dir(dir.path().join("networks.toml"))?;
        sage.set_rpc_access(RpcAccess::PrepareOnly)?;
        fs::remove_dir(dir.path().join("networks.toml"))?;
        assert_eq!(load(dir.path())?.config.rpc.access, RpcAccess::PrepareOnly);

        // The setting on disk is the one still in force.
        let config = dir.path().join("config.toml");
        let saved = fs::read_to_string(&config)?;
        fs::remove_file(&config)?;
        fs::create_dir(&config)?;
        assert!(sage.set_rpc_access(RpcAccess::Full).is_err());
        assert_eq!(sage.config.rpc.access, RpcAccess::PrepareOnly);
        fs::remove_dir(&config)?;
        fs::write(&config, saved)?;
        assert_eq!(load(dir.path())?.config.rpc.access, RpcAccess::PrepareOnly);
        Ok(())
    }

    #[test]
    fn move_key_reorders_and_saves_the_wallet_list() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;

        for fingerprint in [1, 2, 3] {
            sage.wallet_config.wallets.push(WalletEntry {
                name: format!("Wallet {fingerprint}"),
                fingerprint,
                ..Default::default()
            });
        }

        sage.move_key(1, 1)?;
        assert_eq!(wallet_order(&sage), [2, 1, 3]);

        // An index past the end moves the wallet to the end.
        sage.move_key(2, 10)?;
        assert_eq!(wallet_order(&sage), [1, 3, 2]);

        assert!(matches!(
            sage.move_key(4, 0),
            Err(Error::UnknownFingerprint)
        ));
        assert_eq!(wallet_order(&sage), [1, 3, 2]);

        assert_eq!(wallet_order(&load(dir.path())?), [1, 3, 2]);

        Ok(())
    }

    #[tokio::test]
    async fn owned_nft_lookup_tracks_the_current_coin() -> Result<()> {
        use sage_api::{GetNft, GetNfts, NftSortMode};

        let dir = TempDir::new()?;
        let mut sage = Sage::new(dir.path(), true);
        let pool = SqlitePool::connect("sqlite::memory:").await?;
        sqlx::migrate!("../../migrations").run(&pool).await?;
        let db = Database::new(pool.clone());
        sage.config.global.fingerprint = Some(1);
        sage.wallet_config.wallets.push(WalletEntry {
            fingerprint: 1,
            ..Default::default()
        });
        sage.wallet = Some(Arc::new(Wallet::new(
            db.clone(),
            SharedDatabase::new(pool.clone()),
            1,
            WalletKind::Watch,
            sage.network().genesis_challenge,
            AggSigConstants::new(sage.network().agg_sig_me()),
            None,
        )));

        let launcher = Bytes32::new([7; 32]);
        sqlx::query(
            "INSERT INTO assets (hash, kind, precision, is_visible) VALUES (?, 1, 1, TRUE)",
        )
        .bind(launcher.to_vec())
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO nfts (asset_id, metadata, metadata_updater_puzzle_hash,
                               royalty_puzzle_hash, royalty_basis_points)
             SELECT id, x'80', zeroblob(32), zeroblob(32), 0 FROM assets WHERE hash = ?",
        )
        .bind(launcher.to_vec())
        .execute(&pool)
        .await?;
        sqlx::raw_sql(
            "INSERT INTO blocks (height, is_peak) VALUES (1, FALSE), (2, FALSE), (3, TRUE);
             INSERT INTO p2_puzzles (hash, kind) VALUES (zeroblob(32), 0);",
        )
        .execute(&pool)
        .await?;
        let insert_coin = async |coin: Coin, created, spent| -> Result<()> {
            let mut tx = db.tx().await?;
            tx.insert_coin(CoinState::new(coin, spent, Some(created)))
                .await?;
            tx.update_coin(coin.coin_id(), launcher, Bytes32::default())
                .await?;
            tx.commit().await?;
            Ok(())
        };

        let nft_id = Address::new(launcher, "nft".to_string()).encode()?;
        let mut search = GetNfts {
            nft_id: Some(nft_id.clone()),
            name: None,
            collection_id: None,
            minter_did_id: None,
            owner_did_id: None,
            sort_mode: NftSortMode::Name,
            include_hidden: false,
            offset: 0,
            limit: 10,
        };

        let old = Coin::new(launcher, Bytes32::new([8; 32]), 1);
        insert_coin(old, 1, Some(2)).await?;
        let history = sage.get_nft(GetNft { nft_id }).await?.nft.unwrap();
        assert_eq!(history.coin_id, hex::encode(old.coin_id()));
        let away = sage.get_nfts(search.clone()).await?;
        assert!(away.nfts.is_empty());
        assert_eq!(away.total, 0);

        let current = Coin::new(Bytes32::new([9; 32]), old.puzzle_hash, 1);
        insert_coin(current, 3, None).await?;
        let reacquired = sage.get_nfts(search.clone()).await?;
        assert_eq!(reacquired.total, 1);
        assert_eq!(reacquired.nfts.len(), 1);
        assert_eq!(reacquired.nfts[0].coin_id, hex::encode(current.coin_id()));

        sqlx::query("UPDATE assets SET is_visible = FALSE WHERE hash = ?")
            .bind(launcher.to_vec())
            .execute(&pool)
            .await?;
        assert!(sage.get_nfts(search.clone()).await?.nfts.is_empty());
        search.include_hidden = true;
        assert_eq!(sage.get_nfts(search.clone()).await?.total, 1);

        search.nft_id = Some(Address::new(Bytes32::default(), "nft".to_string()).encode()?);
        let other = sage.get_nfts(search).await?;
        assert!(other.nfts.is_empty());
        assert_eq!(other.total, 0);
        Ok(())
    }

    #[test]
    fn is_valid_address_checks_the_network() -> Result<()> {
        let dir = TempDir::new()?;
        let sage = load(dir.path())?;
        let prefix = sage.network().prefix();
        let other = if prefix == "xch" { "txch" } else { "xch" };

        let address = |prefix: &str| Address::new(Bytes32::default(), prefix.to_string()).encode();

        assert!(sage.is_valid_address(&address(&prefix)?));
        assert!(!sage.is_valid_address(&address(other)?));
        assert!(!sage.is_valid_address("xch1bad"));
        assert!(!sage.is_valid_address(""));

        Ok(())
    }

    #[test]
    fn wallets_on_a_network_share_one_database() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;

        // A custom network whose ID differs from its name, which wallet databases are named
        // after when a wallet is switched to it.
        let mut custom = sage_config::TESTNET11.clone();
        custom.name = "custom".to_string();
        custom.network_id = Some("custom-id".to_string());
        sage.network_list.networks.push(custom);

        for (fingerprint, network) in [(1, None), (2, Some("custom")), (3, Some("mainnet"))] {
            sage.wallet_config.wallets.push(WalletEntry {
                name: format!("Wallet {fingerprint}"),
                fingerprint,
                network: network.map(str::to_string),
                ..Default::default()
            });
        }

        // A closed watch wallet should use the custom default even when the
        // selected wallet overrides it with a different address prefix.
        sage.wallet_config.wallets[0].kind = ConfigWalletKind::Watch {
            p2_puzzle_hashes: vec![Bytes32::default()],
        };
        sage.config.network.default_network = "custom".to_string();
        sage.config.global.fingerprint = Some(3);
        let wallets = sage.get_wallets(sage_api::GetWallets {})?.wallets;
        assert_eq!(wallets[0].network_id, "custom-id");
        let sage_api::WalletKind::Watch { addresses } = &wallets[0].kind else {
            panic!("expected a watch wallet");
        };
        assert!(addresses[0].starts_with("txch1"));
        let default_id = "custom-id";
        assert!(
            sage.wallet_db_path(1)?
                .ends_with(format!("{default_id}.sqlite"))
        );
        let shared = dir.path().join("shared");
        assert_eq!(
            sage.shared_db_path(1)?,
            shared.join(format!("{default_id}.sqlite"))
        );
        assert_eq!(sage.shared_db_path(2)?, shared.join("custom-id.sqlite"));
        assert_eq!(sage.shared_db_path(3)?, shared.join("mainnet.sqlite"));

        Ok(())
    }

    /// A shared database which can't be migrated is reported as such, since deleting the wallet's
    /// own database wouldn't help, and deleting it with the wallet's database fixes it.
    #[tokio::test]
    async fn resets_a_shared_database_that_cant_be_migrated() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;

        sage.wallet_config.wallets.push(WalletEntry {
            name: "Wallet".to_string(),
            fingerprint: 1,
            ..Default::default()
        });

        // A migration that was applied with different contents, as when a migration is edited.
        let pool = sage.connect_to_pool(sage.shared_db_path(1)?).await?;
        sqlx::query("UPDATE _sqlx_migrations SET checksum = x'00' WHERE version = 1")
            .execute(&pool)
            .await?;
        pool.close().await;

        assert!(matches!(
            sage.connect_to_shared_database(1).await,
            Err(Error::SharedDatabaseVersionTooOld)
        ));

        // Deleting only the wallet's database leaves the shared one as it is.
        let network = sage.network_id();
        sage.delete_database(DeleteDatabase {
            fingerprint: 1,
            network: network.clone(),
            shared: false,
        })
        .await?;
        assert!(sage.shared_db_path(1)?.try_exists()?);

        sage.delete_database(DeleteDatabase {
            fingerprint: 1,
            network,
            shared: true,
        })
        .await?;

        let shared = sage.shared_db_path(1)?;
        for suffix in ["", "-wal", "-shm"] {
            assert!(!PathBuf::from(format!("{}{suffix}", shared.display())).try_exists()?);
        }

        sage.connect_to_shared_database(1).await?;

        Ok(())
    }

    fn add_key(sage: &mut Sage, seed: u8) -> Result<u32> {
        let master_pk = SecretKey::from_seed(&[seed; 32]).public_key();
        Ok(sage.keychain.add_public_key(&master_pk)?)
    }

    #[tokio::test]
    async fn wallet_deletion_preserves_unrelated_secrets_on_disk() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;
        let mut fingerprints = Vec::new();
        for seed in [1, 2] {
            let fingerprint = sage
                .keychain
                .add_secret_key(&SecretKey::from_seed(&[seed; 32]), b"")?;
            fingerprints.push(fingerprint);
            sage.wallet_config.wallets.push(WalletEntry {
                fingerprint,
                ..Default::default()
            });
        }
        sage.save_config()?;
        sage.save_keychain()?;
        sage.delete_wallet(DeleteWallet {
            fingerprint: fingerprints[0],
            delete_keys: true,
        })
        .await?;
        let reopened = load(dir.path())?;
        assert!(!reopened.keychain.contains(fingerprints[0]));
        let (_, secret) = reopened.keychain.extract_secrets(fingerprints[1], b"")?;
        assert!(secret.is_some_and(|key| key == SecretKey::from_seed(&[2; 32])));
        assert_eq!(wallet_order(&reopened), [fingerprints[1]]);
        Ok(())
    }

    #[test]
    fn failed_key_replacement_restores_the_saved_wallet_list() -> Result<()> {
        let dir = TempDir::new()?;
        save_named_wallet(dir.path())?;
        let mut sage = load(dir.path())?;
        let original = sage.wallet_config.clone();
        sage.wallet_config.wallets.clear();
        let wallets = dir.path().join("wallets.toml");
        let save_wallets = prepare_write(&wallets, toml::to_string_pretty(&sage.wallet_config)?)?;
        let fail = || {
            assert!(wallet_order(&load(dir.path())?).is_empty());
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into())
        };
        let restore = prepare_write(&wallets, toml::to_string_pretty(&original)?)?;
        assert!(
            commit_wallet_files(
                save_wallets,
                restore,
                Some(fail),
                || panic!("the original keychain is still in place"),
                || panic!("must not delete databases after a key replacement failure"),
            )
            .is_err()
        );
        assert_eq!(wallet_order(&load(dir.path())?), [1_000_000]);
        Ok(())
    }

    #[test]
    fn failed_database_removal_restores_the_key_and_wallet_on_disk() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;
        let fingerprint = add_key(&mut sage, 1)?;
        sage.wallet_config.wallets.push(WalletEntry {
            fingerprint,
            ..Default::default()
        });
        sage.save_config()?;
        sage.save_keychain()?;
        let original = sage.wallet_config.clone();
        sage.wallet_config.wallets.clear();
        let blocked = dir.path().join("not-a-directory");
        fs::write(&blocked, [])?;
        assert!(
            sage.persist_wallet_deletion(&[fingerprint], &original, &blocked)
                .is_err()
        );
        let reopened = load(dir.path())?;
        assert!(reopened.keychain.contains(fingerprint));
        assert!(reopened.wallet_entry(fingerprint).is_some());
        Ok(())
    }

    #[tokio::test]
    async fn logout_finishes_locally_when_sync_has_stopped() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;
        let fingerprint = add_key(&mut sage, 1)?;
        sage.wallet_config.wallets.push(WalletEntry {
            fingerprint,
            ..Default::default()
        });
        sage.save_keychain()?;
        let (sender, receiver) = mpsc::channel(2);
        sage.command_sender = sender;
        sage.login(sage_api::Login { fingerprint }).await?;
        assert!(sage.wallet.is_some());
        drop(receiver);

        sage.logout(sage_api::Logout {}).await?;
        assert!(sage.wallet.is_none());
        assert!(sage.config.global.fingerprint.is_none());
        let reopened = load(dir.path())?;
        assert!(reopened.config.global.fingerprint.is_none());
        assert!(reopened.keychain.contains(fingerprint));
        Ok(())
    }

    #[tokio::test]
    async fn failed_logout_keeps_the_selection_for_retry() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;
        sage.config.global.fingerprint = Some(1);
        let config = dir.path().join("config.toml");
        fs::remove_file(&config)?;
        fs::create_dir(&config)?;
        assert!(sage.logout(sage_api::Logout {}).await.is_err());
        assert_eq!(sage.config.global.fingerprint, Some(1));

        fs::remove_dir(config)?;
        // A failure writing unrelated network settings shouldn't block logout.
        let networks = dir.path().join("networks.toml");
        fs::remove_file(&networks)?;
        fs::create_dir(networks)?;
        let (sender, _receiver) = mpsc::channel(2);
        sage.command_sender = sender;
        sage.logout(sage_api::Logout {}).await?;
        assert!(sage.config.global.fingerprint.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn failed_wallet_deletion_keeps_the_wallet_and_key_for_retry() -> Result<()> {
        for blocked in ["wallets.toml", "keys.bin", "database"] {
            let dir = TempDir::new()?;
            let mut sage = load(dir.path())?;
            let fingerprint = add_key(&mut sage, 1)?;
            sage.wallet_config.wallets.push(WalletEntry {
                fingerprint,
                ..Default::default()
            });
            sage.save_config()?;
            sage.save_keychain()?;
            let path = dir.path().join("wallets").join(fingerprint.to_string());
            fs::create_dir_all(&path)?;
            let database = path.join("testnet11.sqlite");
            let pool = SqlitePool::connect_with(
                SqliteConnectOptions::new()
                    .filename(&database)
                    .create_if_missing(true),
            )
            .await?;
            sqlx::query("CREATE TABLE marker AS SELECT 42 AS id")
                .execute(&pool)
                .await?;
            pool.close().await;
            let target = match blocked {
                "database" => path,
                file => dir.path().join(file),
            };
            let original = dir.path().join("original");
            fs::rename(&target, &original)?;
            if blocked == "database" {
                fs::write(&target, [])?;
            } else {
                fs::create_dir(&target)?;
            }
            let request = DeleteWallet {
                fingerprint,
                delete_keys: true,
            };
            assert!(sage.delete_wallet(request).await.is_err());
            if blocked == "database" {
                fs::remove_file(&target)?;
            } else {
                fs::remove_dir(&target)?;
            }
            fs::rename(original, target)?;
            // Opening SQLite can checkpoint its WAL without losing any records.
            let pool = SqlitePool::connect_with(
                SqliteConnectOptions::new()
                    .filename(&database)
                    .read_only(true),
            )
            .await?;
            let marker: i64 = sqlx::query_scalar("SELECT id FROM marker")
                .fetch_one(&pool)
                .await?;
            assert_eq!(marker, 42);
            pool.close().await;

            assert!(sage.keychain.contains(fingerprint));
            assert!(sage.wallet_entry(fingerprint).is_some());
            let mut reopened = load(dir.path())?;
            assert!(reopened.keychain.contains(fingerprint));
            assert!(reopened.wallet_entry(fingerprint).is_some());
            reopened.delete_wallet(request).await?;
            let deleted = load(dir.path())?;
            assert!(!deleted.keychain.contains(fingerprint));
            assert!(deleted.wallet_entry(fingerprint).is_none());
        }
        Ok(())
    }

    fn save_named_wallet(path: &Path) -> Result<()> {
        let mut sage = load(path)?;
        sage.wallet_config.wallets.push(WalletEntry {
            name: "Named".to_string(),
            fingerprint: 1_000_000,
            ..Default::default()
        });
        sage.save_config()
    }

    #[test]
    fn test_empty_config_is_not_migrated() -> Result<()> {
        let dir = TempDir::new()?;
        save_named_wallet(dir.path())?;

        // An interrupted write can leave the config empty
        fs::write(dir.path().join("config.toml"), "")?;

        let sage = load(dir.path())?;
        assert_eq!(sage.wallet_config.wallets.len(), 1);
        assert_eq!(sage.wallet_config.wallets[0].name, "Named");

        Ok(())
    }

    #[test]
    fn test_missing_config_keeps_wallet_config() -> Result<()> {
        let dir = TempDir::new()?;
        save_named_wallet(dir.path())?;

        fs::remove_file(dir.path().join("config.toml"))?;

        let sage = load(dir.path())?;
        assert_eq!(sage.wallet_config.wallets.len(), 1);
        assert_eq!(sage.wallet_config.wallets[0].name, "Named");

        Ok(())
    }

    #[test]
    fn test_missing_wallet_config_is_created() -> Result<()> {
        let dir = TempDir::new()?;
        save_named_wallet(dir.path())?;

        fs::remove_file(dir.path().join("wallets.toml"))?;

        let sage = load(dir.path())?;
        assert!(sage.wallet_config.wallets.is_empty());
        assert!(dir.path().join("wallets.toml").try_exists()?);

        Ok(())
    }

    #[test]
    fn test_old_config_is_migrated() -> Result<()> {
        let dir = TempDir::new()?;

        fs::write(
            dir.path().join("config.toml"),
            "[app]\nlog_level = \"INFO\"\n\n[wallets.1000000]\nname = \"Old\"\n",
        )?;

        let sage = load(dir.path())?;
        assert_eq!(sage.config.version, 2);
        assert_eq!(sage.wallet_config.wallets.len(), 1);
        assert_eq!(sage.wallet_config.wallets[0].name, "Old");
        assert_eq!(sage.wallet_config.wallets[0].fingerprint, 1_000_000);

        Ok(())
    }

    #[test]
    fn test_empty_network_list_is_not_migrated() -> Result<()> {
        let dir = TempDir::new()?;
        drop(load(dir.path())?);

        fs::write(dir.path().join("networks.toml"), "")?;

        let sage = load(dir.path())?;
        assert_eq!(sage.network().name, "mainnet");

        Ok(())
    }

    #[test]
    fn test_recover_wallets_missing_from_config() -> Result<()> {
        let dir = TempDir::new()?;

        let mut sage = load(dir.path())?;
        let named = add_key(&mut sage, 1)?;
        let lost = add_key(&mut sage, 2)?;
        sage.save_keychain()?;
        drop(sage);

        fs::write(
            dir.path().join("wallets.toml"),
            format!("[[wallets]]\nname = \"Named\"\nfingerprint = {named}\n"),
        )?;

        let sage = load(dir.path())?;
        let wallets = &sage.wallet_config.wallets;
        assert_eq!(wallets.len(), 2);
        assert_eq!(wallets[0].name, "Named");
        assert_eq!(wallets[1].fingerprint, lost);

        // The recovered entry is saved, along with the new version
        let text = fs::read_to_string(dir.path().join("wallets.toml"))?;
        assert!(text.contains(&lost.to_string()));
        assert_eq!(sage.wallet_config.version, WALLET_CONFIG_VERSION);

        Ok(())
    }

    #[test]
    fn test_keys_are_only_recovered_once() -> Result<()> {
        let dir = TempDir::new()?;

        let mut sage = load(dir.path())?;
        assert_eq!(sage.wallet_config.version, WALLET_CONFIG_VERSION);

        // Once the wallet config is current, a key without a wallet isn't one.
        let key = add_key(&mut sage, 1)?;
        sage.save_keychain()?;
        drop(sage);

        let sage = load(dir.path())?;
        assert!(sage.wallet_config.wallets.is_empty());
        assert!(sage.keychain.contains(key));
        assert!(matches!(
            sage.wallet_kind(key),
            Err(Error::UnknownFingerprint)
        ));

        Ok(())
    }

    #[test]
    fn test_recover_wallets_when_wallet_config_deleted() -> Result<()> {
        let dir = TempDir::new()?;

        let mut sage = load(dir.path())?;
        let fingerprint = add_key(&mut sage, 1)?;
        sage.save_keychain()?;
        drop(sage);

        fs::remove_file(dir.path().join("wallets.toml"))?;

        let sage = load(dir.path())?;
        assert_eq!(sage.wallet_config.wallets.len(), 1);
        assert_eq!(sage.wallet_config.wallets[0].fingerprint, fingerprint);

        Ok(())
    }

    #[test]
    fn test_write_atomic_replaces_file() -> Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("file.toml");

        write_atomic(&path, "old")?;
        write_atomic(&path, "new")?;

        assert_eq!(fs::read_to_string(&path)?, "new");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);

        Ok(())
    }

    #[test]
    fn test_save_requires_initialization() -> Result<()> {
        let dir = TempDir::new()?;

        let sage = Sage::new(dir.path(), true);
        assert!(matches!(sage.save_config(), Err(Error::NotInitialized)));
        assert!(matches!(sage.save_keychain(), Err(Error::NotInitialized)));
        assert!(!dir.path().join("wallets.toml").try_exists()?);

        Ok(())
    }

    #[test]
    fn test_wallet_config_defines_watch_wallets() -> Result<()> {
        let dir = TempDir::new()?;
        drop(load(dir.path())?);

        let watched = Bytes32::new([2; 32]);

        fs::write(
            dir.path().join("wallets.toml"),
            format!(
                "version = 1\n\n\
                 [[wallets]]\nname = \"Watch\"\nfingerprint = 2\n\
                 type = \"watch\"\np2_puzzle_hashes = [\"{watched}\"]\n\n\
                 [[wallets]]\nname = \"Empty\"\nfingerprint = 3\n\
                 type = \"watch\"\np2_puzzle_hashes = []\n"
            ),
        )?;

        let sage = load(dir.path())?;
        assert_eq!(sage.wallet_kind(2)?, WalletKind::Watch);
        assert_eq!(sage.watched_p2_puzzle_hashes(2), Some([watched].as_slice()));
        assert!(matches!(sage.wallet_kind(3), Err(Error::NoWatchAddresses)));

        Ok(())
    }

    #[tokio::test]
    async fn test_vaults_and_their_keys() -> Result<()> {
        const VAULT: u32 = 100;

        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;
        let network = sage.network_id();

        let mut add_key = |byte: u8| -> Result<VaultKey> {
            let secret_key = SecretKey::from_seed(&[byte; 32]);
            Ok(VaultKey {
                fingerprint: sage.keychain.add_secret_key(&secret_key, b"")?,
                public_key: secret_key.public_key().to_bytes().into(),
                derivation_index: None,
            })
        };

        let custody = add_key(1)?;
        let shared = add_key(2)?;
        let missing = VaultKey {
            fingerprint: 1,
            ..custody
        };

        let launcher_id = Bytes32::new([4; 32]);

        for (fingerprint, keys) in [
            (VAULT, vec![custody, shared, missing]),
            (VAULT + 1, vec![shared]),
        ] {
            sage.wallet_config.wallets.push(WalletEntry {
                name: "Savings".to_string(),
                fingerprint,
                network: Some(network.clone()),
                kind: ConfigWalletKind::Vault { launcher_id, keys },
                ..Default::default()
            });
        }

        // Only the keys that Sage has the secrets of can be used.
        assert_eq!(
            sage.wallet_kind(VAULT)?,
            WalletKind::Vault {
                launcher_id,
                keys: vec![
                    PublicKey::from_bytes(&custody.public_key.to_bytes())?,
                    PublicKey::from_bytes(&shared.public_key.to_bytes())?,
                ],
            }
        );

        let wallets = sage.get_wallets(sage_api::GetWallets {})?.wallets;
        let sage_api::WalletKind::Vault { vault_id, .. } = &wallets[0].kind else {
            panic!("expected a vault");
        };
        assert!(vault_id.starts_with("vault1"));
        assert_eq!(Address::decode(vault_id)?.puzzle_hash, launcher_id);

        let delete = |fingerprint, delete_vault_key| DeleteKey {
            fingerprint,
            delete_vault_key,
        };
        assert!(matches!(
            sage.delete_key(delete(custody.fingerprint, false)).await,
            Err(Error::KeyUsedByVault(..))
        ));
        sage.delete_key(delete(custody.fingerprint, true)).await?;
        assert!(!sage.is_key_used(custody.fingerprint));

        let keys = sage.get_keys(sage_api::GetKeys {})?.keys;
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].used_by, [VAULT, VAULT + 1]);

        Ok(())
    }

    #[tokio::test]
    async fn test_deleting_a_vault_keeps_shared_keys() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;

        let mut add_key = |byte: u8| -> Result<VaultKey> {
            let secret_key = SecretKey::from_seed(&[byte; 32]);
            Ok(VaultKey {
                fingerprint: sage.keychain.add_secret_key(&secret_key, b"")?,
                public_key: secret_key.public_key().to_bytes().into(),
                derivation_index: Some(0),
            })
        };

        let own = add_key(1)?;
        let shared = add_key(2)?;

        sage.wallet_config.wallets = vec![
            WalletEntry {
                fingerprint: 100,
                kind: ConfigWalletKind::Vault {
                    launcher_id: Bytes32::new([4; 32]),
                    keys: vec![own, shared],
                },
                ..Default::default()
            },
            WalletEntry {
                fingerprint: shared.fingerprint,
                ..Default::default()
            },
        ];

        // Deleting the wallet that a vault's key belongs to must not take it from the vault.
        for (wallet, own_is_kept) in [(shared.fingerprint, true), (100, false)] {
            let original = sage.wallet_config.clone();
            sage.delete_wallet(DeleteWallet {
                fingerprint: wallet,
                delete_keys: true,
            })
            .await?;
            assert!(sage.wallet_entry(wallet).is_none());
            assert_eq!(sage.keychain.contains(own.fingerprint), own_is_kept);
            assert!(sage.keychain.contains(shared.fingerprint));
            sage.wallet_config = original;
        }

        Ok(())
    }

    #[test]
    fn test_invalid_config_names_file() -> Result<()> {
        let dir = TempDir::new()?;
        drop(load(dir.path())?);

        fs::write(
            dir.path().join("wallets.toml"),
            "[[wallets]]\nname = Main\n",
        )?;

        let Err(Error::InvalidConfig { path, .. }) = load(dir.path()) else {
            panic!("expected an invalid config error");
        };
        assert!(path.ends_with("wallets.toml"));

        Ok(())
    }

    #[test]
    fn rpc_port_and_log_level_are_saved_and_rejected_values_are_ignored() -> Result<()> {
        let dir = TempDir::new()?;
        let mut sage = load(dir.path())?;

        sage.set_rpc_port(9300)?;
        sage.set_log_level("debug")?;

        assert!(matches!(sage.set_rpc_port(0), Err(Error::InvalidRpcPort)));
        assert!(sage.set_log_level("loud").is_err());

        let sage = load(dir.path())?;
        assert_eq!(sage.config.rpc.port, 9300);
        assert_eq!(sage.config.global.log_level, "DEBUG");

        Ok(())
    }
}
