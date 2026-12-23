use std::{collections::HashMap, iter, sync::Arc, time::Duration};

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
use tokio::sync::RwLock;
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

/// Everyday keys of the open vault that Sage doesn't have, and the keychain entries that they could
/// be from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultKeySearch {
    public_keys: Vec<PublicKey>,
    fingerprints: Vec<u32>,
}

/// The wallet that's open, and the keychain entries that the other vaults' keys could be from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedVaultKeySearch {
    open: Option<u32>,
    fingerprints: Vec<u32>,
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
        let query = req.query.trim();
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
        self.reconsider_finishing().await?;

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

    /// What to search the keychain for, unless that has been done. Another device can give the vault
    /// a key that comes from one which is already here.
    pub(super) async fn next_vault_key_search(&self) -> Result<Option<VaultKeySearch>> {
        let wallet = self.wallet()?;
        let (_, keys) = self.open_vault(&wallet)?;
        let status = wallet.vault_status().await?;
        let public_keys = missing_everyday_keys(&status, &keys);

        if public_keys.is_empty() {
            return Ok(None);
        }

        let search = VaultKeySearch {
            public_keys,
            fingerprints: self.signing_fingerprints(),
        };
        let last = self
            .vault_key_search
            .lock()
            .expect("vault key search lock poisoned");

        Ok((last.as_ref() != Some(&search)).then_some(search))
    }

    /// Lets Sage sign with everyday keys of the open vault that the keychain turns out to have.
    pub(super) async fn link_vault_keys(sage: &RwLock<Self>) -> Result<()> {
        let (fingerprint, search, found) = {
            let sage = sage.read().await;

            if !sage
                .wallet()
                .is_ok_and(|wallet| wallet.kind.launcher_id().is_some())
            {
                return Ok(());
            }

            let Some(search) = sage.next_vault_key_search().await? else {
                return Ok(());
            };
            let found = sage.find_vault_keys(&search.public_keys)?;
            (sage.wallet()?.fingerprint, search, found)
        };

        let mut sage = sage.write().await;

        // Another wallet could have been opened, or a key deleted.
        if !sage
            .wallet()
            .is_ok_and(|wallet| wallet.fingerprint == fingerprint)
            || sage.signing_fingerprints() != search.fingerprints
        {
            return Ok(());
        }

        // What was found could be missing again later, so only this is remembered.
        if found.is_empty() {
            *sage
                .vault_key_search
                .lock()
                .expect("vault key search lock poisoned") = Some(search);
            return Ok(());
        }

        info!("Found {} of the vault's keys in the keychain", found.len());

        sage.add_vault_keys(fingerprint, found);
        sage.save_config()?;
        sage.switch_wallet().await?;
        sage.reconsider_finishing().await
    }

    /// Does the same for the vaults that aren't open, whenever the keychain or which one is open
    /// changes. Otherwise a key that one of them needs would seem to be unused.
    pub(super) async fn link_keys_of_closed_vaults(sage: &RwLock<Self>) -> Result<()> {
        let (search, found) = {
            let sage = sage.read().await;

            if sage.has_linked_closed_vaults() {
                return Ok(());
            }

            let mut found = Vec::new();

            for entry in &sage.wallet_config.wallets {
                if sage.is_open(entry.fingerprint) {
                    continue;
                }

                match sage.find_keys_of_closed_vault(entry).await {
                    Ok(keys) => found.push((entry.fingerprint, keys)),
                    Err(error) => warn!("Failed to look for the keys of a vault: {error}"),
                }
            }

            (sage.closed_vault_key_search(), found)
        };

        let mut sage = sage.write().await;

        // A key could have been deleted, or a vault closed.
        if sage.closed_vault_key_search() != search {
            return Ok(());
        }

        for (fingerprint, keys) in found {
            // Once a vault is open, it has to be opened again to use a new key.
            if !keys.is_empty() && !sage.is_open(fingerprint) {
                sage.add_vault_keys(fingerprint, keys);
                sage.save_config()?;
            }
        }

        sage.linked_closed_vaults = Some(search);
        Ok(())
    }

    /// Whether every vault that isn't open is linked to the keys that the keychain has for it.
    pub(super) fn has_linked_closed_vaults(&self) -> bool {
        self.linked_closed_vaults.as_ref() == Some(&self.closed_vault_key_search())
    }

    /// What the search for the keys of closed vaults depends on.
    fn closed_vault_key_search(&self) -> ClosedVaultKeySearch {
        ClosedVaultKeySearch {
            open: self.wallet.as_ref().map(|wallet| wallet.fingerprint),
            fingerprints: self.signing_fingerprints(),
        }
    }

    fn is_open(&self, fingerprint: u32) -> bool {
        self.wallet
            .as_ref()
            .is_some_and(|wallet| wallet.fingerprint == fingerprint)
    }

    async fn find_keys_of_closed_vault(&self, entry: &WalletEntry) -> Result<Vec<VaultKey>> {
        let ConfigWalletKind::Vault { launcher_id, keys } = &entry.kind else {
            return Ok(Vec::new());
        };

        // Connecting to a database would create it.
        if !self.wallet_db_path(entry.fingerprint)?.try_exists()? {
            return Ok(Vec::new());
        }

        let pool = self.connect_to_database(entry.fingerprint).await?;
        let db = Database::new(pool.clone());
        let status = VaultStatus::load(&mut db.read_tx().await?, *launcher_id).await;
        pool.close().await;

        self.find_vault_keys(&missing_everyday_keys(&status?, keys))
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
        let mut found = Vec::new();
        let mut missing = public_keys.to_vec();
        let fingerprints = self.signing_fingerprints();

        for &fingerprint in &fingerprints {
            if let Some(public_key) = self.keychain.extract_public_key(fingerprint)?
                && let Some(index) = missing.iter().position(|key| *key == public_key)
            {
                missing.remove(index);
                found.push(VaultKey {
                    fingerprint,
                    public_key: Bytes48::new(public_key.to_bytes()),
                    derivation_index: None,
                });
            }
        }

        // Reading a secret takes a while, so it's only done if there's something left to find.
        for fingerprint in fingerprints {
            if missing.is_empty() {
                break;
            }

            let (_mnemonic, Some(master_sk)) = self.keychain.extract_secrets(fingerprint, b"")?
            else {
                continue;
            };

            for (index, public_key) in find_derived_vault_keys(&master_sk, &missing) {
                missing.retain(|key| *key != public_key);
                found.push(VaultKey {
                    fingerprint,
                    public_key: Bytes48::new(public_key.to_bytes()),
                    derivation_index: Some(index),
                });
            }
        }

        Ok(found)
    }
}

/// The vault's everyday keys that aren't among these.
fn missing_everyday_keys(status: &VaultStatus, keys: &[VaultKey]) -> Vec<PublicKey> {
    let (config, layout) = (status.config.as_ref(), status.layout.as_ref());

    vault_bls_keys(config, layout)
        .into_iter()
        .filter(|&key| {
            vault_key_role(config, layout, key) == VaultKeyRole::Everyday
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
/// as one of them. There's always at least one, and everyday keys come first.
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
        .sorted_by_key(|(role, _)| *role != VaultKeyRole::Everyday)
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
