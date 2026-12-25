use std::time::Duration;

#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
pub struct SyncOptions {
    pub target_peers: usize,
    pub discover_peers: bool,
    /// Whether to look up announced mempool transactions with the network's Coinset API.
    pub mempool_discovery: bool,
    pub dns_batch_size: usize,
    pub connection_batch_size: usize,
    pub max_peer_age_seconds: u64,
    pub delta_sync: bool,
    pub puzzle_batch_size_per_peer: usize,
    pub timeouts: Timeouts,
    pub testing: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub sync_delay: Duration,
    pub cat_delay: Duration,
    pub nft_uri_delay: Duration,
    pub puzzle_delay: Duration,
    pub transaction_delay: Duration,
    pub offer_delay: Duration,
    pub vault_operation_delay: Duration,
    pub blocktime_delay: Duration,
    pub connection: Duration,
    pub initial_peak: Duration,
    pub dns: Duration,
    pub introducer: Duration,
    /// How long a peer can go without sending a new peak before it's dropped. Blocks arrive
    /// about every 20 seconds, so a silent peer has usually lost its connection without closing.
    pub peer_silence: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            sync_delay: Duration::from_secs(1),
            cat_delay: Duration::from_hours(1),
            nft_uri_delay: Duration::from_millis(500),
            puzzle_delay: Duration::from_secs(1),
            transaction_delay: Duration::from_secs(1),
            offer_delay: Duration::from_secs(5),
            vault_operation_delay: Duration::from_secs(5),
            blocktime_delay: Duration::from_secs(1),
            connection: Duration::from_secs(3),
            initial_peak: Duration::from_secs(2),
            dns: Duration::from_secs(3),
            introducer: Duration::from_secs(10),
            peer_silence: Duration::from_mins(5),
        }
    }
}
