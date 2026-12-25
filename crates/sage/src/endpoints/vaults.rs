use std::{
    collections::{HashMap, HashSet},
    iter,
    sync::Arc,
    time::{Duration, Instant},
};

use chia_wallet_sdk::{chia::protocol::Bytes48, prelude::*};
use futures_util::{StreamExt, TryStreamExt, stream};
use itertools::Itertools;
use sage_api::{
    AddVaultKey, AddVaultKeyResponse, Amount, FindVaults, FindVaultsResponse, FoundVault,
    GetReservedCoins, GetReservedCoinsResponse, GetVault, GetVaultRecoveryKit,
    GetVaultRecoveryKitResponse, GetVaultResponse, ImportVault, ImportVaultResponse, ReservedCoin,
    TakeBackReservedCoins, TransactionResponse, VaultInfo, VaultKeyRole, VaultOfferMode,
    VaultState,
};
use sage_config::{VaultKey, Wallet as WalletEntry, WalletKind as ConfigWalletKind};
use sage_database::{Database, VaultConfig, VaultLayout};
use sage_wallet::{
    MAX_PEER_ATTEMPTS, VaultAddressOwner, VaultDates, VaultKit, VaultPreview, VaultStatus, Wallet,
    WalletError, WalletPeer, fetch_vault_dates, find_vault, find_vault_address_owner,
    find_vault_markers, write_vault_kit,
};
use tokio::{sync::RwLock, time::timeout};
use tracing::{info, warn};

use crate::{
    Error, ParsedKey, Result, Sage, VaultFacts, assign_fingerprint, build_with_fee,
    find_derived_vault_keys, find_vault_key, parse_amount, parse_coin_ids, parse_key,
    parse_vault_id, vault_bls_keys, vault_info, vault_key_role,
};

/// How long to read the markers of a recovery key for. Anyone can add to them.
const MARKER_TIME_LIMIT: Duration = Duration::from_secs(30);

/// How many vaults to look up at once, when a recovery key has several.
const CONCURRENT_LOOKUPS: usize = 4;

/// Vault layouts by inner puzzle hash.
type HashedConfigs = Vec<(Bytes32, VaultConfig)>;

/// How long to wait before looking for the keys of closed vaults again if one couldn't be read.
const LINK_RETRY_INTERVAL: Duration = Duration::from_mins(5);

/// Custody keys that Sage doesn't have, and the keychain entries that they could be from.
#[derive(Debug, Default, Clone)]
pub struct VaultKeySearch {
    public_keys: HashSet<PublicKey>,
    fingerprints: Vec<u32>,
}

/// The vaults that aren't open, and the keychain entries that their keys could be from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClosedVaults {
    vaults: Vec<u32>,
    fingerprints: Vec<u32>,
}

/// What came out of linking the vaults that aren't open to their keys.
#[derive(Debug, Clone)]
pub struct LinkedVaults {
    closed: ClosedVaults,
    /// Every key that one of them has now, including its recovery keys.
    public_keys: HashSet<PublicKey>,
    /// When to do it again, if it isn't known which keys one of them has.
    retry_at: Option<Instant>,
}

/// What a search for vaults leads to.
struct VaultSearch {
    launcher_ids: Vec<Bytes32>,
    configs: HashedConfigs,
    /// The key that was searched with.
    key: Option<PublicKey>,
    is_complete: bool,
}

impl VaultSearch {
    fn single(launcher_id: Bytes32) -> Self {
        Self {
            launcher_ids: vec![launcher_id],
            configs: Vec::new(),
            key: None,
            is_complete: true,
        }
    }
}

impl Sage {
    pub async fn find_vaults(&self, req: FindVaults) -> Result<FindVaultsResponse> {
        let search = self.look_for_vaults(req.query.trim());

        // Nothing that needs exclusive access to Sage can run until this is done.
        match req.time_limit {
            Some(time_limit) => timeout(Duration::from_secs(time_limit), search).await?,
            None => search.await,
        }
    }

    async fn look_for_vaults(&self, query: &str) -> Result<FindVaultsResponse> {
        let genesis_challenge = self.network().genesis_challenge;
        let peers = self.vault_lookup_peers().await?;
        let search = self.search_vaults(query, &peers).await?;

        let previews: Vec<(Bytes32, Option<VaultPreview>)> =
            stream::iter(search.launcher_ids.iter().copied())
                .map(|launcher_id| {
                    let (peers, configs) = (&peers, &search.configs);
                    async move {
                        find_vault(peers, launcher_id, configs, genesis_challenge)
                            .await
                            .map(|preview| (launcher_id, preview))
                    }
                })
                .buffered(CONCURRENT_LOOKUPS)
                .try_collect()
                .await?;

        let mut vaults = Vec::new();
        let mut known = HashMap::new();

        for (launcher_id, preview) in previews {
            let Some(preview) = preview else {
                // A recovery key can sign a marker for anything, but any other search is only for
                // this vault.
                if search.key.is_some() {
                    continue;
                }
                return Err(Error::MissingVault(launcher_id));
            };

            // The simulator can't tell when its blocks were made.
            let dates = if self.test {
                VaultDates::default()
            } else {
                fetch_vault_dates(&peers, &preview.trace).await
            };

            if let Some(vault) = self.found_vault(&preview, dates, search.key)? {
                vaults.push(vault);
            }

            known.insert((genesis_challenge, launcher_id), Arc::new(preview));
        }

        *self
            .vault_previews
            .lock()
            .expect("vault previews lock poisoned") = known;

        Ok(FindVaultsResponse {
            vaults,
            is_complete: search.is_complete,
        })
    }

    async fn search_vaults(&self, query: &str, peers: &[WalletPeer]) -> Result<VaultSearch> {
        let genesis_challenge = self.network().genesis_challenge;

        if query.starts_with('{') {
            let kit = VaultKit::parse(query)?;

            return Ok(VaultSearch {
                configs: kit.hashed_configs(),
                ..VaultSearch::single(kit.launcher_id)
            });
        }

        if query.split_whitespace().nth(1).is_some() {
            let key = parse_key(query)?.master_pk;
            let markers =
                find_vault_markers(peers, key, genesis_challenge, MARKER_TIME_LIMIT).await?;

            return Ok(VaultSearch {
                launcher_ids: markers.launcher_ids(),
                configs: Vec::new(),
                key: Some(key),
                is_complete: markers.is_complete,
            });
        }

        if self.is_valid_address(query) {
            let p2_puzzle_hash = self.parse_address(query.to_string())?;

            return match find_vault_address_owner(peers, p2_puzzle_hash, genesis_challenge).await? {
                VaultAddressOwner::Vault { launcher_id, .. } => {
                    Ok(VaultSearch::single(launcher_id))
                }
                VaultAddressOwner::Unknown => Err(Error::UnusedVaultAddress),
                VaultAddressOwner::NotVault => Err(Error::NotVaultAddress),
            };
        }

        Ok(VaultSearch::single(parse_vault_id(query.to_string())?))
    }

    /// Describes a vault, unless the key that it was searched with has nothing to do with it.
    fn found_vault(
        &self,
        preview: &VaultPreview,
        dates: VaultDates,
        key: Option<PublicKey>,
    ) -> Result<Option<FoundVault>> {
        let trace = &preview.trace;
        let (config, layout) = (trace.config(), trace.layout());

        let key_role = key.map(|key| match vault_key_role(config, layout, key) {
            VaultKeyRole::None if trace.has_had_recovery_key(key) => VaultKeyRole::FormerRecovery,
            role => role,
        });

        if key_role == Some(VaultKeyRole::None) && layout.is_some() {
            return Ok(None);
        }

        let keys = self.find_vault_keys(&vault_bls_keys(config, layout))?;
        let info = vault_info(
            VaultFacts {
                launcher_id: trace.launcher_id,
                state: if trace.is_melted {
                    VaultState::Closed
                } else if trace.recovery().is_some() {
                    VaultState::Recovering
                } else {
                    VaultState::Active
                },
                layout,
                config,
                coin_timestamp: dates.last_used,
                origin: None,
                is_wait_over: None,
            },
            &keys,
        )?;

        Ok(Some(FoundVault {
            vault_id: info.vault_id,
            launcher_id: info.launcher_id,
            state: info.state,
            setup: info.setup,
            recovery: info.recovery,
            balance: Amount::u128(preview.balance),
            created_at: dates.created,
            last_used_at: dates.last_used,
            key_role,
            fingerprint: self
                .vault_wallet(trace.launcher_id)
                .map(|wallet| wallet.fingerprint),
        }))
    }

    pub async fn import_vault(&mut self, req: ImportVault) -> Result<ImportVaultResponse> {
        let launcher_id = parse_vault_id(req.vault_id)?;

        if let Some(existing) = self.vault_wallet(launcher_id) {
            return Err(Error::WalletExists(existing.fingerprint));
        }

        let kit = req
            .recovery_kit
            .map(|kit| VaultKit::parse(&kit))
            .transpose()?;

        if kit
            .as_ref()
            .is_some_and(|kit| kit.launcher_id != launcher_id)
        {
            return Err(Error::OtherVaultKit);
        }

        let key = req.key.map(|key| parse_signing_key(&key)).transpose()?;
        let preview = self.vault_preview(launcher_id, kit.as_ref()).await?;
        let (config, layout) = (preview.trace.config(), preview.trace.layout());

        if let Some(key) = &key {
            match_vault_keys(config, layout, key)?;
        }

        let fingerprint = assign_fingerprint(&launcher_id, |fingerprint| {
            self.fingerprint_taken(fingerprint)
                || key
                    .as_ref()
                    .is_some_and(|key| key.master_pk.get_fingerprint() == fingerprint)
        })
        .ok_or(Error::NoFreeFingerprint)?;

        if let Some(key) = &key {
            self.store_key(
                &key.master_pk,
                key.master_sk.as_ref(),
                key.mnemonic.as_ref(),
                true,
            )?;
            self.save_keychain()?;
        }

        let keys = self.find_vault_keys(&vault_bls_keys(config, layout))?;

        // Nothing about the vault makes sense on another network.
        let network = self.network().name.clone();

        self.wallet_config.wallets.push(WalletEntry {
            name: req.name,
            fingerprint,
            emoji: req.emoji,
            network: Some(network),
            kind: ConfigWalletKind::Vault { launcher_id, keys },
            ..Default::default()
        });

        if req.login {
            self.config.global.fingerprint = Some(fingerprint);
        }

        self.save_config()?;

        let db = Database::new(self.connect_to_database(fingerprint).await?);
        let mut tx = db.tx().await?;
        preview.trace.insert(&mut tx).await?;
        tx.commit().await?;

        if req.login {
            self.switch_wallet().await?;
        }

        Ok(ImportVaultResponse { fingerprint })
    }

    pub async fn get_vault(&self, _req: GetVault) -> Result<GetVaultResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, keys) = self.open_vault(&wallet)?;
        // If this says that it's in a block, the status that's read after it has what it did.
        let row = wallet.db.vault_operations().await?.pop();
        let status = wallet.vault_status().await?;

        let operation = match row {
            Some(row) => Some(
                self.vault_operation_info(&wallet, &status, &keys, row)
                    .await?,
            ),
            None => None,
        };

        let info = vault_info(
            VaultFacts {
                launcher_id,
                state: if status.history.is_melted() {
                    VaultState::Closed
                } else if status.history.current().is_none() {
                    VaultState::NotSynced
                } else if status.recovery.is_some() {
                    VaultState::Recovering
                } else {
                    VaultState::Active
                },
                layout: status.layout.as_ref(),
                config: status.config.as_ref(),
                coin_timestamp: status
                    .history
                    .current()
                    .and_then(|current| current.created_timestamp),
                origin: status.recovery.map(|recovery| recovery.origin),
                is_wait_over: status.is_wait_over(wallet.db.chain_timestamp().await?),
            },
            &keys,
        )?;

        Ok(GetVaultResponse {
            vault: VaultInfo {
                operation,
                can_be_found: can_be_found(&wallet.db, status.config.as_ref()).await?,
                former_keys: self.former_vault_keys(&wallet, &status, &keys).await?,
                stopped_recovery: stopped_recovery(&wallet.db, &status).await?,
                offer_mode: status.offer_mode().map(|mode| match mode {
                    sage_wallet::VaultOfferMode::Normal => VaultOfferMode::Normal,
                    sage_wallet::VaultOfferMode::CoinSigned => VaultOfferMode::CoinSigned,
                    sage_wallet::VaultOfferMode::NotUsedYet => VaultOfferMode::NotUsedYet,
                }),
                ..info
            },
        })
    }

    pub async fn get_reserved_coins(
        &self,
        _req: GetReservedCoins,
    ) -> Result<GetReservedCoinsResponse> {
        let wallet = self.wallet()?;
        wallet.launcher_id()?;

        let mut coins = Vec::new();

        for row in wallet.db.vault_reserved_coins().await? {
            let asset = wallet
                .db
                .asset(row.asset_hash)
                .await?
                .ok_or(WalletError::MissingAsset(row.asset_hash))?;

            coins.push(ReservedCoin {
                coin_id: hex::encode(row.coin_id),
                asset: self.encode_asset(asset)?,
                amount: Amount::u64(row.amount),
                offer_id: row.offer_id.map(hex::encode),
            });
        }

        Ok(GetReservedCoinsResponse { coins })
    }

    pub async fn take_back_reserved_coins(
        &self,
        req: TakeBackReservedCoins,
    ) -> Result<TransactionResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let coin_ids = parse_coin_ids(req.coin_ids)?;
        let fee = parse_amount(req.fee)?;

        wallet.launcher_id()?;

        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .take_back_reserved_coins(coin_ids.clone(), fee)
            .await?);
        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn add_vault_key(&mut self, req: AddVaultKey) -> Result<AddVaultKeyResponse> {
        let wallet = self.wallet()?;
        self.open_vault(&wallet)?;
        let key = parse_signing_key(&req.key)?;

        let status = wallet.vault_status().await?;
        let matches = match_vault_keys(status.config.as_ref(), status.layout.as_ref(), &key)?;

        self.store_key(
            &key.master_pk,
            key.master_sk.as_ref(),
            key.mnemonic.as_ref(),
            true,
        )?;
        self.save_keychain()?;

        let (role, vault_key) = matches[0];
        self.add_vault_keys(wallet.fingerprint, matches.into_iter().map(|(_, key)| key));
        self.save_config()?;

        // The open wallet has to know which keys it can sign with.
        self.switch_wallet().await?;

        Ok(AddVaultKeyResponse {
            fingerprint: vault_key.fingerprint,
            role,
        })
    }

    pub async fn get_vault_recovery_kit(
        &self,
        _req: GetVaultRecoveryKit,
    ) -> Result<GetVaultRecoveryKitResponse> {
        let wallet = self.wallet()?;
        let (launcher_id, _keys) = self.open_vault(&wallet)?;
        let config = wallet
            .vault_status()
            .await?
            .config
            .ok_or(Error::UnknownVaultSetup)?;

        Ok(GetVaultRecoveryKitResponse {
            recovery_kit: write_vault_kit(launcher_id, &config)?,
        })
    }

    pub(crate) async fn vault_lookup_peers(&self) -> Result<Vec<WalletPeer>> {
        let peers = self
            .peer_state
            .lock()
            .await
            .peers_by_peak()
            .take(MAX_PEER_ATTEMPTS)
            .cloned()
            .collect_vec();

        if peers.is_empty() {
            return Err(WalletError::NoPeers.into());
        }

        Ok(peers)
    }

    /// Looks a vault up on chain, unless that has just been done. It doesn't have to be up to date,
    /// since syncing the wallet checks all of it again.
    async fn vault_preview(
        &self,
        launcher_id: Bytes32,
        kit: Option<&VaultKit>,
    ) -> Result<Arc<VaultPreview>> {
        let genesis_challenge = self.network().genesis_challenge;
        let known = self
            .vault_previews
            .lock()
            .expect("vault previews lock poisoned")
            .get(&(genesis_challenge, launcher_id))
            .cloned();

        if let Some(preview) = known
            && (kit.is_none() || preview.trace.config().is_some())
        {
            return Ok(preview);
        }

        let configs = kit.map_or_default(VaultKit::hashed_configs);
        let peers = self.vault_lookup_peers().await?;

        find_vault(&peers, launcher_id, &configs, genesis_challenge)
            .await?
            .map(Arc::new)
            .ok_or(Error::MissingVault(launcher_id))
    }

    /// The wallet of a vault, if it has one.
    pub(crate) fn vault_wallet(&self, launcher_id: Bytes32) -> Option<&WalletEntry> {
        self.wallet_config.wallets.iter().find(|wallet| {
            matches!(wallet.kind, ConfigWalletKind::Vault { launcher_id: other, .. } if other == launcher_id)
        })
    }

    /// The launcher ID of the open vault, and the keys that Sage can sign for it with.
    pub(crate) fn open_vault(&self, wallet: &Wallet) -> Result<(Bytes32, Vec<VaultKey>)> {
        let Some(ConfigWalletKind::Vault { launcher_id, keys }) = self
            .wallet_entry(wallet.fingerprint)
            .map(|wallet| &wallet.kind)
        else {
            return Err(WalletError::NotVault.into());
        };

        let keys = keys
            .iter()
            .filter(|key| self.keychain.has_secret_key(key.fingerprint))
            .copied()
            .collect();

        Ok((*launcher_id, keys))
    }

    /// Adds keys that a vault's wallet can sign with. They have to be in the keychain already.
    pub(super) fn add_vault_keys(
        &mut self,
        fingerprint: u32,
        new_keys: impl IntoIterator<Item = VaultKey>,
    ) {
        if let Some(ConfigWalletKind::Vault { keys, .. }) = self
            .wallet_config
            .wallets
            .iter_mut()
            .find(|entry| entry.fingerprint == fingerprint)
            .map(|entry| &mut entry.kind)
        {
            for new_key in new_keys {
                keys.retain(|key| key.public_key != new_key.public_key);
                keys.push(new_key);
            }
        }
    }

    /// Which of these keys the keychain hasn't been searched for yet.
    fn next_vault_key_search(
        &self,
        public_keys: impl IntoIterator<Item = PublicKey>,
    ) -> VaultKeySearch {
        let fingerprints = self.signing_fingerprints();
        let missing = self
            .missing_vault_keys
            .lock()
            .expect("missing vault keys lock poisoned");

        VaultKeySearch {
            public_keys: public_keys
                .into_iter()
                .filter(|key| {
                    missing.fingerprints != fingerprints || !missing.public_keys.contains(key)
                })
                .collect(),
            fingerprints,
        }
    }

    /// Remembers what isn't in the keychain, so that it isn't searched for the same keys again. What
    /// was found could be missing again later.
    fn finish_vault_key_search(&self, search: VaultKeySearch, found: &[VaultKey]) {
        let mut missing = self
            .missing_vault_keys
            .lock()
            .expect("missing vault keys lock poisoned");

        if missing.fingerprints != search.fingerprints {
            *missing = VaultKeySearch {
                public_keys: HashSet::new(),
                fingerprints: search.fingerprints,
            };
        }

        missing.public_keys.extend(
            search
                .public_keys
                .into_iter()
                .filter(|&key| find_vault_key(found, key).is_none()),
        );
    }

    /// The open vault's custody keys that could turn out to be in the keychain. Another device can
    /// give the vault a key that comes from one which is already here.
    async fn open_vault_key_search(&self) -> Result<VaultKeySearch> {
        let wallet = self.wallet()?;
        let (_, keys) = self.open_vault(&wallet)?;
        let status = wallet.vault_status().await?;
        Ok(self.next_vault_key_search(missing_custody_keys(&status, &keys)))
    }

    /// Whether every key of the open vault that the keychain has is linked to it.
    pub(super) async fn is_open_vault_searched(&self) -> Result<bool> {
        Ok(self.open_vault_key_search().await?.public_keys.is_empty())
    }

    /// Lets Sage sign with custody keys of the open vault that the keychain turns out to have.
    pub(super) async fn link_vault_keys(sage: &RwLock<Self>) -> Result<()> {
        let (fingerprint, search) = {
            let sage = sage.read().await;

            let Some(wallet) = sage
                .wallet
                .as_ref()
                .filter(|wallet| wallet.kind.launcher_id().is_some())
            else {
                return Ok(());
            };

            (wallet.fingerprint, sage.open_vault_key_search().await?)
        };

        if search.public_keys.is_empty() {
            return Ok(());
        }

        let found = Self::search_keychain(sage, &search).await?;
        let mut sage = sage.write().await;

        // Another wallet could have been opened, or a key deleted.
        if !sage.is_open(fingerprint) || sage.signing_fingerprints() != search.fingerprints {
            return Ok(());
        }

        sage.finish_vault_key_search(search, &found);

        if found.is_empty() {
            return Ok(());
        }

        info!("Found {} of the vault's keys in the keychain", found.len());

        sage.add_vault_keys(fingerprint, found);
        sage.save_config()?;
        sage.switch_wallet().await
    }

    /// Does the same for the vaults that aren't open, whenever the keychain or which ones are open
    /// changes. Otherwise a key that one of them needs would seem to be unused.
    pub(super) async fn link_keys_of_closed_vaults(sage: &RwLock<Self>) -> Result<()> {
        let mut public_keys = HashSet::new();
        let mut missing = Vec::new();
        let mut has_failed = false;

        let (closed, search) = {
            let sage = sage.read().await;
            let closed = sage.closed_vaults();

            if sage.linked_vaults.as_ref().is_some_and(|linked| {
                linked.closed == closed
                    && linked
                        .retry_at
                        .is_none_or(|retry_at| Instant::now() < retry_at)
            }) {
                return Ok(());
            }

            for entry in &sage.wallet_config.wallets {
                if !closed.vaults.contains(&entry.fingerprint) {
                    continue;
                }

                match sage.closed_vault_keys(entry).await {
                    Ok(keys) => {
                        has_failed |= !keys.is_known;
                        public_keys.extend(keys.all);
                        missing.push((entry.fingerprint, keys.missing));
                    }
                    Err(error) => {
                        warn!("Failed to look for the keys of a vault: {error}");
                        has_failed = true;
                    }
                }
            }

            let search =
                sage.next_vault_key_search(missing.iter().flat_map(|(_, keys)| keys.clone()));
            (closed, search)
        };

        let found = Self::search_keychain(sage, &search).await?;
        let mut sage = sage.write().await;

        // A key could have been deleted, or a vault closed.
        if sage.closed_vaults() != closed {
            return Ok(());
        }

        sage.finish_vault_key_search(search, &found);

        let mut is_changed = false;

        for (fingerprint, public_keys) in missing {
            let keys: Vec<_> = public_keys
                .into_iter()
                .filter_map(|key| find_vault_key(&found, key).copied())
                .collect();
            is_changed |= !keys.is_empty();
            sage.add_vault_keys(fingerprint, keys);
        }

        if is_changed {
            sage.save_config()?;
        }

        sage.linked_vaults = Some(LinkedVaults {
            closed,
            public_keys,
            retry_at: has_failed.then(|| Instant::now() + LINK_RETRY_INTERVAL),
        });

        Ok(())
    }

    /// Every key that a vault which isn't open has now. Until all of them are linked to what the
    /// keychain has, it's `None`, and so it is while a key of the open vault could still be found.
    pub(super) async fn keys_of_closed_vaults(&self) -> Result<Option<&HashSet<PublicKey>>> {
        let closed = self.closed_vaults();
        let Some(linked) = self
            .linked_vaults
            .as_ref()
            .filter(|linked| linked.closed == closed && linked.retry_at.is_none())
        else {
            return Ok(None);
        };

        Ok(self
            .is_open_vault_searched()
            .await?
            .then_some(&linked.public_keys))
    }

    fn closed_vaults(&self) -> ClosedVaults {
        ClosedVaults {
            vaults: self
                .wallet_config
                .wallets
                .iter()
                .filter(|entry| matches!(entry.kind, ConfigWalletKind::Vault { .. }))
                .map(|entry| entry.fingerprint)
                .filter(|&fingerprint| !self.is_open(fingerprint))
                .collect(),
            fingerprints: self.signing_fingerprints(),
        }
    }

    fn is_open(&self, fingerprint: u32) -> bool {
        self.wallet
            .as_ref()
            .is_some_and(|wallet| wallet.fingerprint == fingerprint)
    }

    async fn closed_vault_keys(&self, entry: &WalletEntry) -> Result<ClosedVaultKeys> {
        let ConfigWalletKind::Vault { launcher_id, keys } = &entry.kind else {
            return Ok(ClosedVaultKeys::default());
        };

        // Connecting to a database would create it.
        if !self.wallet_db_path(entry.fingerprint)?.try_exists()? {
            return Ok(ClosedVaultKeys::default());
        }

        let pool = self.connect_to_database(entry.fingerprint).await?;
        let db = Database::new(pool.clone());
        let status = VaultStatus::load(&mut db.read_tx().await?, *launcher_id).await;
        pool.close().await;
        let status = status?;

        Ok(ClosedVaultKeys {
            is_known: status.history.is_melted()
                || (status.config.is_some() && status.layout.is_some()),
            all: vault_bls_keys(status.config.as_ref(), status.layout.as_ref()),
            missing: missing_custody_keys(&status, keys),
        })
    }

    /// The keychain entries that can sign.
    fn signing_fingerprints(&self) -> Vec<u32> {
        self.keychain
            .fingerprints()
            .filter(|&fingerprint| self.keychain.has_secret_key(fingerprint))
            .sorted_unstable()
            .collect()
    }

    /// Finds which of a vault's keys the keychain can sign with, including ones that are derived
    /// from a wallet's key.
    fn find_vault_keys(&self, public_keys: &[PublicKey]) -> Result<Vec<VaultKey>> {
        let mut missing: HashSet<PublicKey> = public_keys.iter().copied().collect();
        let fingerprints = self.signing_fingerprints();
        let mut found = self.take_stored_vault_keys(&fingerprints, &mut missing)?;

        for fingerprint in fingerprints {
            found.extend(self.take_derived_vault_keys(fingerprint, &mut missing)?);
        }

        Ok(found)
    }

    /// Does the same without keeping everything else waiting, since reading secrets takes a while.
    async fn search_keychain(
        sage: &RwLock<Self>,
        search: &VaultKeySearch,
    ) -> Result<Vec<VaultKey>> {
        let mut missing = search.public_keys.clone();

        if missing.is_empty() {
            return Ok(Vec::new());
        }

        let mut found = sage
            .read()
            .await
            .take_stored_vault_keys(&search.fingerprints, &mut missing)?;

        for &fingerprint in &search.fingerprints {
            let sage = sage.read().await;

            // Another entry could still have what's missing.
            match sage.take_derived_vault_keys(fingerprint, &mut missing) {
                Ok(keys) => found.extend(keys),
                Err(error) => warn!("Failed to search a key for the vault's keys: {error}"),
            }
        }

        Ok(found)
    }

    /// Takes the keys that are keychain entries themselves out of the missing ones.
    fn take_stored_vault_keys(
        &self,
        fingerprints: &[u32],
        missing: &mut HashSet<PublicKey>,
    ) -> Result<Vec<VaultKey>> {
        let mut found = Vec::new();

        for &fingerprint in fingerprints {
            if let Some(public_key) = self.keychain.extract_public_key(fingerprint)?
                && missing.remove(&public_key)
            {
                found.push(VaultKey {
                    fingerprint,
                    public_key: Bytes48::new(public_key.to_bytes()),
                    derivation_index: None,
                });
            }
        }

        Ok(found)
    }

    /// Takes the keys that are derived from a keychain entry out of the missing ones. The secret is
    /// only read if there's something left to find.
    fn take_derived_vault_keys(
        &self,
        fingerprint: u32,
        missing: &mut HashSet<PublicKey>,
    ) -> Result<Vec<VaultKey>> {
        if missing.is_empty() || !self.keychain.has_secret_key(fingerprint) {
            return Ok(Vec::new());
        }

        let (_mnemonic, Some(master_sk)) = self.keychain.extract_secrets(fingerprint, b"")? else {
            return Ok(Vec::new());
        };
        let public_keys = missing.iter().copied().collect_vec();

        Ok(find_derived_vault_keys(&master_sk, &public_keys)
            .into_iter()
            .filter(|(_, public_key)| missing.remove(public_key))
            .map(|(index, public_key)| VaultKey {
                fingerprint,
                public_key: Bytes48::new(public_key.to_bytes()),
                derivation_index: Some(index),
            })
            .collect())
    }
}

/// The keys that a vault has while it isn't open.
#[derive(Debug, Default)]
struct ClosedVaultKeys {
    /// Whether these are all of them, which they aren't if the vault has yet to be synced.
    is_known: bool,
    all: Vec<PublicKey>,
    /// Its custody keys that Sage can't sign with yet.
    missing: Vec<PublicKey>,
}

/// The vault's custody keys that aren't among these.
fn missing_custody_keys(status: &VaultStatus, keys: &[VaultKey]) -> Vec<PublicKey> {
    let (config, layout) = (status.config.as_ref(), status.layout.as_ref());

    vault_bls_keys(config, layout)
        .into_iter()
        .filter(|&key| {
            vault_key_role(config, layout, key) == VaultKeyRole::Custody
                && find_vault_key(keys, key).is_none()
        })
        .collect()
}

/// Whether every recovery key that can have words has a marker.
async fn can_be_found(db: &Database, config: Option<&VaultConfig>) -> Result<Option<bool>> {
    let mut can_be_found = None;

    for key in config.iter().flat_map(|config| config.recovery.bls_keys()) {
        let Some(row) = db.vault_marker(key).await?.filter(|row| row.is_checked) else {
            return Ok(None);
        };

        if row.coin_id.is_none() {
            return Ok(Some(false));
        }

        can_be_found = Some(true);
    }

    Ok(can_be_found)
}

/// Parses a key that has to be able to sign.
fn parse_signing_key(key: &str) -> Result<ParsedKey> {
    let key = parse_key(key.trim())?;

    if key.master_sk.is_none() {
        return Err(Error::VaultKeyWithoutSecret);
    }

    Ok(key)
}

/// Finds which of a vault's keys are this one, or come from it if it's a wallet's, before it's saved
/// as one of them. There's always at least one, and custody keys come first.
fn match_vault_keys(
    config: Option<&VaultConfig>,
    layout: Option<&VaultLayout>,
    key: &ParsedKey,
) -> Result<Vec<(VaultKeyRole, VaultKey)>> {
    let fingerprint = key.master_pk.get_fingerprint();
    let own = (None, key.master_pk);
    let derived = key
        .master_sk
        .iter()
        .flat_map(|master_sk| find_derived_vault_keys(master_sk, &vault_bls_keys(config, layout)))
        .map(|(index, public_key)| (Some(index), public_key));

    let matches = iter::once(own)
        .chain(derived)
        .map(|(derivation_index, public_key)| {
            let vault_key = VaultKey {
                fingerprint,
                public_key: Bytes48::new(public_key.to_bytes()),
                derivation_index,
            };
            (vault_key_role(config, layout, public_key), vault_key)
        })
        .filter(|(role, _)| *role != VaultKeyRole::None)
        .sorted_by_key(|(role, _)| *role != VaultKeyRole::Custody)
        .collect_vec();

    if !matches.is_empty() {
        return Ok(matches);
    }

    Err(if config.is_none() {
        Error::UnknownVaultSetup
    } else {
        Error::NotVaultKey
    })
}

/// The last recovery that the user started, if it was stopped from somewhere else.
async fn stopped_recovery(db: &Database, status: &VaultStatus) -> Result<Option<String>> {
    let recoveries = db.expected_vault_recoveries().await?;
    let stops = db.signed_vault_stops().await?;
    Ok(status
        .stopped_recovery(&recoveries, &stops)
        .map(hex::encode))
}
