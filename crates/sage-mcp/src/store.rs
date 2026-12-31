use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use sage_auth::{AccessLevel, CallerId, Capability, GrantError, WalletScope, validate_grant};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::{
    AssertSqlSafe, Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow},
};

use crate::{Agent, AgentEdit, grantable_capabilities};

const DB_FILE: &str = "agents.sqlite";
const AGENT_SERVER_ENABLED_KEY: &str = "agent_server_enabled";
const AGENT_SERVER_PORT_KEY: &str = "agent_server_port";

/// The port the agent server listens on unless the user changes it.
pub const DEFAULT_AGENT_SERVER_PORT: u16 = 9258;

const AGENT_COLUMNS: &str = "agent_id, name, level_json, capabilities_json, wallet_scope_json, \
     can_request_permissions, paused, created_at_ms, updated_at_ms, last_used_at_ms";

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("src/migrations");

/// Whether the agent server runs, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "tauri", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AgentServerSettings {
    pub enabled: bool,
    pub port: u16,
}

impl Default for AgentServerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_AGENT_SERVER_PORT,
        }
    }
}

/// What became of an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatedAgent {
    Saved(Agent),
    /// Something else changed the agent first.
    Changed,
    NotFound,
}

/// What became of permissions that the user approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AddedCapabilities {
    Added(Agent),
    Revoked,
    Paused,
    /// The user stopped it from asking for permissions.
    MayNotAsk(Option<AccessLevel>),
    Invalid(GrantError),
}

/// The current time in milliseconds since the Unix epoch.
pub fn unix_timestamp_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time is before UNIX_EPOCH")
        .as_millis() as i64
}

/// Storage in a `SQLite` file for agents and the agent server settings.
#[derive(Debug, Clone)]
pub struct AgentStore {
    pool: SqlitePool,
}

impl AgentStore {
    pub async fn open(base_path: &Path) -> Result<Self> {
        fs::create_dir_all(base_path).with_context(|| {
            format!(
                "failed to create agent store directory {}",
                base_path.display()
            )
        })?;

        let db_path = base_path.join(DB_FILE);

        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .with_context(|| format!("failed to open agent database {}", db_path.display()))?;

        MIGRATOR.run(&pool).await.with_context(|| {
            format!(
                "failed to run agent database migrations {}",
                db_path.display()
            )
        })?;

        Ok(Self { pool })
    }

    #[cfg(test)]
    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Closes the database; later queries fail.
    #[cfg(test)]
    pub(crate) async fn close(&self) {
        self.pool.close().await;
    }

    pub async fn insert_agent(&self, agent: &Agent, token_hash: &str) -> Result<()> {
        sqlx::query(
            r"
            INSERT INTO sage_agents (
                agent_id,
                name,
                token_hash,
                level_json,
                capabilities_json,
                wallet_scope_json,
                can_request_permissions,
                paused,
                created_at_ms,
                updated_at_ms,
                last_used_at_ms
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ",
        )
        .bind(&agent.id)
        .bind(&agent.name)
        .bind(token_hash)
        .bind(level_json(agent.level)?)
        .bind(serde_json::to_string(&agent.capabilities)?)
        .bind(serde_json::to_string(&agent.wallet_scope)?)
        .bind(agent.can_request_permissions)
        .bind(agent.paused)
        .bind(agent.created_at_ms)
        .bind(agent.updated_at_ms)
        .bind(agent.last_used_at_ms)
        .execute(&self.pool)
        .await
        .context("failed to insert agent")?;

        Ok(())
    }

    pub async fn list_agents(&self) -> Result<Vec<Agent>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {AGENT_COLUMNS} FROM sage_agents ORDER BY name COLLATE NOCASE, agent_id"
        )))
        .fetch_all(&self.pool)
        .await
        .context("failed to list agents")?;

        rows.iter().map(agent_from_row).collect()
    }

    pub async fn get_agent(&self, id: &str) -> Result<Option<Agent>> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {AGENT_COLUMNS} FROM sage_agents WHERE agent_id = ?"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("failed to read agent")?;

        row.as_ref().map(agent_from_row).transpose()
    }

    pub async fn find_agent_by_token_hash(&self, token_hash: &str) -> Result<Option<Agent>> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {AGENT_COLUMNS} FROM sage_agents WHERE token_hash = ?"
        )))
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .context("failed to look up agent by token")?;

        row.as_ref().map(agent_from_row).transpose()
    }

    /// Saves the user's edit, unless the agent changed since it was `expected_updated_at_ms`. An
    /// edit replaces the whole grant, so it would undo a permission granted meanwhile.
    pub async fn update_agent(
        &self,
        id: &str,
        edit: &AgentEdit,
        expected_updated_at_ms: i64,
    ) -> Result<UpdatedAgent> {
        let row = sqlx::query(AssertSqlSafe(format!(
            r"
            UPDATE sage_agents
            SET name = ?,
                level_json = ?,
                capabilities_json = ?,
                wallet_scope_json = ?,
                can_request_permissions = ?,
                updated_at_ms = MAX(?, updated_at_ms + 1)
            WHERE agent_id = ? AND updated_at_ms = ?
            RETURNING {AGENT_COLUMNS}
            "
        )))
        .bind(&edit.name)
        .bind(level_json(edit.access.level())?)
        .bind(serde_json::to_string(&edit.access.capabilities())?)
        .bind(serde_json::to_string(&edit.wallet_scope)?)
        .bind(edit.access.can_request_permissions())
        .bind(unix_timestamp_ms())
        .bind(id)
        .bind(expected_updated_at_ms)
        .fetch_optional(&self.pool)
        .await
        .context("failed to update agent")?;

        Ok(match row {
            Some(row) => UpdatedAgent::Saved(agent_from_row(&row)?),
            None if self.get_agent(id).await?.is_some() => UpdatedAgent::Changed,
            None => UpdatedAgent::NotFound,
        })
    }

    /// Stops an agent, or lets it go on, and returns it.
    pub async fn set_agent_paused(&self, id: &str, paused: bool) -> Result<Option<Agent>> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "UPDATE sage_agents SET paused = ? WHERE agent_id = ? RETURNING {AGENT_COLUMNS}"
        )))
        .bind(paused)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("failed to pause or resume agent")?;

        row.as_ref().map(agent_from_row).transpose()
    }

    /// Adds what the user approved to the grant of the agent that holds the token, as it is now.
    pub(crate) async fn add_capabilities(
        &self,
        token_hash: &str,
        add: &BTreeSet<Capability>,
    ) -> Result<AddedCapabilities> {
        // Takes the write lock before reading, so that no edit comes in between.
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .context("failed to start granting permissions")?;
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {AGENT_COLUMNS} FROM sage_agents WHERE token_hash = ?"
        )))
        .bind(token_hash)
        .fetch_optional(&mut *tx)
        .await
        .context("failed to read agent")?;

        let Some(row) = row else {
            return Ok(AddedCapabilities::Revoked);
        };
        let mut agent = agent_from_row(&row)?;
        if agent.paused {
            return Ok(AddedCapabilities::Paused);
        }
        if !agent.can_request_permissions {
            return Ok(AddedCapabilities::MayNotAsk(agent.level));
        }
        agent.capabilities.extend(add);
        let id = CallerId::Agent(agent.id.clone());
        if let Err(err) = validate_grant(&id, &agent.capabilities) {
            return Ok(AddedCapabilities::Invalid(err));
        }
        agent.updated_at_ms = unix_timestamp_ms().max(agent.updated_at_ms + 1);

        sqlx::query(
            "UPDATE sage_agents SET capabilities_json = ?, updated_at_ms = ? WHERE agent_id = ?",
        )
        .bind(serde_json::to_string(&agent.capabilities)?)
        .bind(agent.updated_at_ms)
        .bind(&agent.id)
        .execute(&mut *tx)
        .await
        .context("failed to grant permissions")?;
        tx.commit().await.context("failed to grant permissions")?;

        Ok(AddedCapabilities::Added(agent))
    }

    /// Drops wallets that no longer exist from every agent's scope, and returns the agents.
    pub async fn retain_agent_wallets(&self, existing: &[u32]) -> Result<Vec<Agent>> {
        self.keep_wallets(|fingerprint| existing.contains(&fingerprint))
            .await
    }

    /// Drops a deleted wallet from every agent's scope, even if it has been imported again since.
    pub async fn forget_wallet(&self, deleted: u32) -> Result<()> {
        self.keep_wallets(|fingerprint| fingerprint != deleted)
            .await?;
        Ok(())
    }

    async fn keep_wallets(&self, keep: impl Fn(u32) -> bool) -> Result<Vec<Agent>> {
        loop {
            let mut agents = self.list_agents().await?;
            let mut edited_meanwhile = false;

            for agent in &mut agents {
                let WalletScope::SelectedWallets { fingerprints } = &agent.wallet_scope else {
                    continue;
                };

                let kept: Vec<u32> = fingerprints.iter().copied().filter(|f| keep(*f)).collect();
                if kept.len() == fingerprints.len() {
                    continue;
                }

                let scope = WalletScope::SelectedWallets { fingerprints: kept };
                let now = unix_timestamp_ms().max(agent.updated_at_ms + 1);
                if self
                    .replace_agent_wallet_scope(&agent.id, agent.updated_at_ms, &scope, now)
                    .await?
                {
                    agent.wallet_scope = scope;
                    agent.updated_at_ms = now;
                } else {
                    edited_meanwhile = true;
                }
            }

            // An edit saved since the agents were read may still have a wallet to drop.
            if !edited_meanwhile {
                return Ok(agents);
            }
        }
    }

    /// Changes only the wallet scope, and only if the agent was last updated at
    /// `expected_updated_at_ms`, so that an edit saved since it was read isn't overwritten.
    async fn replace_agent_wallet_scope(
        &self,
        id: &str,
        expected_updated_at_ms: i64,
        wallet_scope: &WalletScope,
        updated_at_ms: i64,
    ) -> Result<bool> {
        let result = sqlx::query(
            r"
            UPDATE sage_agents
            SET wallet_scope_json = ?,
                updated_at_ms = MAX(?, updated_at_ms + 1)
            WHERE agent_id = ? AND updated_at_ms = ?
            ",
        )
        .bind(serde_json::to_string(wallet_scope)?)
        .bind(updated_at_ms)
        .bind(id)
        .bind(expected_updated_at_ms)
        .execute(&self.pool)
        .await
        .context("failed to update agent wallet scope")?;

        Ok(result.rows_affected() > 0)
    }

    pub async fn set_agent_token_hash(&self, id: &str, token_hash: &str) -> Result<bool> {
        let result = sqlx::query(
            r"
            UPDATE sage_agents
            SET token_hash = ?,
                updated_at_ms = MAX(?, updated_at_ms + 1)
            WHERE agent_id = ?
            ",
        )
        .bind(token_hash)
        .bind(unix_timestamp_ms())
        .bind(id)
        .execute(&self.pool)
        .await
        .context("failed to rotate agent token")?;

        Ok(result.rows_affected() > 0)
    }

    pub async fn delete_agent(&self, id: &str) -> Result<bool> {
        let result = sqlx::query("DELETE FROM sage_agents WHERE agent_id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("failed to delete agent")?;

        Ok(result.rows_affected() > 0)
    }

    pub async fn touch_agent_last_used(&self, id: &str, at_ms: i64) -> Result<()> {
        sqlx::query("UPDATE sage_agents SET last_used_at_ms = ? WHERE agent_id = ?")
            .bind(at_ms)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("failed to update agent last used time")?;

        Ok(())
    }

    pub async fn get_server_settings(&self) -> Result<AgentServerSettings> {
        let defaults = AgentServerSettings::default();

        Ok(AgentServerSettings {
            enabled: self
                .read_setting(AGENT_SERVER_ENABLED_KEY)
                .await?
                .unwrap_or(defaults.enabled),
            port: self
                .read_setting(AGENT_SERVER_PORT_KEY)
                .await?
                .unwrap_or(defaults.port),
        })
    }

    pub async fn set_server_settings(
        &self,
        settings: AgentServerSettings,
    ) -> Result<AgentServerSettings> {
        self.write_setting(AGENT_SERVER_ENABLED_KEY, &settings.enabled)
            .await?;
        self.write_setting(AGENT_SERVER_PORT_KEY, &settings.port)
            .await?;

        Ok(settings)
    }

    async fn read_setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let row = sqlx::query("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .with_context(|| format!("failed to read setting {key}"))?;

        row.map(|row| {
            serde_json::from_str(&row.try_get::<String, _>("value")?)
                .with_context(|| format!("failed to deserialize setting {key}"))
        })
        .transpose()
    }

    async fn write_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        sqlx::query(
            r"
            INSERT INTO settings (key, value)
            VALUES (?, ?)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            ",
        )
        .bind(key)
        .bind(serde_json::to_string(value)?)
        .execute(&self.pool)
        .await
        .with_context(|| format!("failed to persist setting {key}"))?;

        Ok(())
    }
}

fn level_json(level: Option<AccessLevel>) -> Result<Option<String>> {
    Ok(level
        .map(|level| serde_json::to_string(&level))
        .transpose()?)
}

fn agent_from_row(row: &SqliteRow) -> Result<Agent> {
    // Keys agents can't be granted (e.g. from a newer version) are dropped, not fatal. Keeping one
    // would also stop the agent from being edited, since saving it is refused.
    let grantable = grantable_capabilities();
    let keys: Vec<String> = serde_json::from_str(&row.try_get::<String, _>("capabilities_json")?)
        .context("failed to deserialize agent capabilities")?;
    let mut capabilities: BTreeSet<Capability> = keys
        .iter()
        .filter_map(|key| Capability::from_key(key))
        .filter(|capability| grantable.contains(capability))
        .collect();

    let mut level = None;
    let mut can_request_permissions = row.try_get("can_request_permissions")?;
    if let Some(stored) = row.try_get::<Option<String>, _>("level_json")? {
        // An unknown level, from a newer version, gives nothing until the user picks again.
        level = serde_json::from_str::<AccessLevel>(&stored).ok();
        can_request_permissions = false;
        capabilities = level.map_or_else(BTreeSet::new, |level| level.held(&capabilities));
        capabilities.retain(|capability| grantable.contains(capability));
    }

    Ok(Agent {
        id: row.try_get("agent_id")?,
        name: row.try_get("name")?,
        level,
        capabilities,
        wallet_scope: serde_json::from_str(&row.try_get::<String, _>("wallet_scope_json")?)
            .context("failed to deserialize agent wallet scope")?,
        can_request_permissions,
        paused: row.try_get("paused")?,
        created_at_ms: row.try_get("created_at_ms")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
        last_used_at_ms: row.try_get("last_used_at_ms")?,
    })
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::{AgentAccess, agent_level_capabilities, custom};

    async fn store() -> (AgentStore, TempDir) {
        let dir = TempDir::new().unwrap();
        (AgentStore::open(dir.path()).await.unwrap(), dir)
    }

    fn agent(id: &str, caps: &[Capability]) -> Agent {
        Agent {
            id: id.to_string(),
            name: id.to_string(),
            level: None,
            capabilities: caps.iter().copied().collect(),
            wallet_scope: WalletScope::AllWallets,
            can_request_permissions: false,
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_used_at_ms: None,
        }
    }

    #[tokio::test]
    async fn queries_fail_after_close() {
        let (store, _dir) = store().await;
        store.close().await;
        assert!(store.list_agents().await.is_err());
    }

    fn sample(name: &str) -> Agent {
        agent(name, &[Capability::WalletGetCoins])
    }

    fn scoped(id: &str, fingerprints: &[u32]) -> Agent {
        Agent {
            wallet_scope: WalletScope::SelectedWallets {
                fingerprints: fingerprints.to_vec(),
            },
            ..sample(id)
        }
    }

    #[tokio::test]
    async fn insert_then_find_by_hash() {
        let (store, _dir) = store().await;
        let agent = sample("a");
        store.insert_agent(&agent, "h1").await.unwrap();

        assert_eq!(
            store.find_agent_by_token_hash("h1").await.unwrap(),
            Some(agent.clone())
        );
        assert_eq!(store.get_agent(&agent.id).await.unwrap(), Some(agent));
    }

    #[tokio::test]
    async fn deleted_wallets_are_dropped_from_scopes() {
        let (store, _dir) = store().await;
        let all = sample("all");
        let selected = scoped("selected", &[7, 8]);
        store.insert_agent(&all, "h1").await.unwrap();
        store.insert_agent(&selected, "h2").await.unwrap();

        let returned = store.retain_agent_wallets(&[8, 9]).await.unwrap();
        assert_eq!(returned, store.list_agents().await.unwrap());

        let scope = |id: &str| {
            let store = store.clone();
            let id = id.to_string();
            async move { store.get_agent(&id).await.unwrap().unwrap().wallet_scope }
        };
        assert_eq!(scope(&all.id).await, WalletScope::AllWallets);
        assert_eq!(
            scope(&selected.id).await,
            WalletScope::SelectedWallets {
                fingerprints: vec![8]
            }
        );
    }

    #[tokio::test]
    async fn a_scope_written_differently_does_not_block_startup() {
        let (store, _dir) = store().await;
        let agent = scoped("a", &[7, 8]);
        store.insert_agent(&agent, "h").await.unwrap();
        sqlx::query("UPDATE sage_agents SET wallet_scope_json = ?")
            .bind(r#"{ "kind": "selectedWallets", "fingerprints": [7, 8] }"#)
            .execute(&store.pool)
            .await
            .unwrap();

        let forget = store.forget_wallet(7);
        tokio::time::timeout(std::time::Duration::from_secs(5), forget)
            .await
            .expect("it ends")
            .unwrap();
        let expected = WalletScope::SelectedWallets {
            fingerprints: vec![8],
        };
        let stored = store.get_agent(&agent.id).await.unwrap().unwrap();
        assert_eq!(stored.wallet_scope, expected);
    }

    #[tokio::test]
    async fn a_forgotten_wallet_is_dropped_from_every_scope() {
        let (store, _dir) = store().await;
        for (id, fingerprints) in [("both", &[7, 8][..]), ("only", &[7]), ("other", &[8])] {
            store
                .insert_agent(&scoped(id, fingerprints), id)
                .await
                .unwrap();
        }

        store.forget_wallet(7).await.unwrap();

        for (id, expected) in [("both", vec![8]), ("only", vec![]), ("other", vec![8])] {
            let agent = store.find_agent_by_token_hash(id).await.unwrap().unwrap();
            let expected = WalletScope::SelectedWallets {
                fingerprints: expected,
            };
            assert_eq!(agent.wallet_scope, expected, "{id}");
        }
    }

    #[tokio::test]
    async fn scope_replacement_keeps_a_newer_edit() {
        let (store, _dir) = store().await;
        let agent = scoped("a", &[7, 8]);
        store.insert_agent(&agent, "h1").await.unwrap();

        // The user removes every capability after the prune read the agent, but before it wrote.
        let caps = BTreeSet::new();
        let edit = AgentEdit {
            access: custom(&[], false),
            ..agent.edit()
        };
        store
            .update_agent(&agent.id, &edit, agent.updated_at_ms)
            .await
            .unwrap();
        let pruned = WalletScope::SelectedWallets {
            fingerprints: vec![8],
        };
        let replace = async |read_at_ms: i64| {
            store
                .replace_agent_wallet_scope(&agent.id, read_at_ms, &pruned, 2)
                .await
                .unwrap()
        };
        assert!(!replace(agent.updated_at_ms).await);
        let edited = store.get_agent(&agent.id).await.unwrap().unwrap();
        assert_eq!(edited.wallet_scope, agent.wallet_scope);

        // Reading it again keeps the edit.
        assert!(replace(edited.updated_at_ms).await);
        let got = store.get_agent(&agent.id).await.unwrap().unwrap();
        assert_eq!(got.capabilities, caps);
        assert_eq!(got.wallet_scope, pruned);
    }

    #[tokio::test]
    async fn find_by_unknown_hash_is_none() {
        let (store, _dir) = store().await;
        assert!(
            store
                .find_agent_by_token_hash("nope")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn update_changes_grants_and_scope() {
        let (store, _dir) = store().await;
        let agent = sample("a");
        store.insert_agent(&agent, "h1").await.unwrap();

        let edit = AgentEdit {
            name: "b".to_string(),
            access: custom(&[], true),
            wallet_scope: WalletScope::SelectedWallets {
                fingerprints: vec![7],
            },
        };
        let update = async |id: &str, expected| store.update_agent(id, &edit, expected).await;
        let UpdatedAgent::Saved(saved) = update(&agent.id, 1).await.unwrap() else {
            panic!("not saved");
        };
        assert_eq!(saved.edit(), edit);
        assert!(saved.updated_at_ms > agent.updated_at_ms);
        assert_eq!(store.get_agent(&agent.id).await.unwrap(), Some(saved));

        assert_eq!(update(&agent.id, 1).await.unwrap(), UpdatedAgent::Changed);
        assert_eq!(update("missing", 1).await.unwrap(), UpdatedAgent::NotFound);
    }

    #[tokio::test]
    async fn approved_capabilities_are_added_to_the_current_grant() {
        let (store, _dir) = store().await;
        let agent = Agent {
            can_request_permissions: true,
            ..sample("a")
        };
        store.insert_agent(&agent, "h1").await.unwrap();
        let add = async |capability: Capability| {
            let add = store.add_capabilities("h1", &[capability].into()).await;
            add.unwrap()
        };

        // Removed by the user while the agent's request waited.
        let mut edit = agent.edit();
        edit.access = custom(&[Capability::WalletGetVersion], true);
        store.update_agent("a", &edit, 1).await.unwrap();
        let AddedCapabilities::Added(added) = add(Capability::WalletGetContacts).await else {
            panic!("not added");
        };
        assert_eq!(
            added.capabilities,
            [Capability::WalletGetVersion, Capability::WalletGetContacts].into()
        );
        assert_eq!(store.get_agent("a").await.unwrap(), Some(added.clone()));

        // An edit from before the grant doesn't undo it.
        let stale = store
            .update_agent("a", &edit, added.updated_at_ms - 1)
            .await;
        assert_eq!(stale.unwrap(), UpdatedAgent::Changed);

        assert!(matches!(
            add(Capability::WalletGetSecretKey).await,
            AddedCapabilities::Invalid(_)
        ));
        store.set_agent_paused("a", true).await.unwrap();
        assert_eq!(
            add(Capability::WalletGetCoins).await,
            AddedCapabilities::Paused
        );
        store.set_agent_paused("a", false).await.unwrap();
        edit.access = custom(&[Capability::WalletGetVersion], false);
        store
            .update_agent("a", &edit, added.updated_at_ms)
            .await
            .unwrap();
        assert_eq!(
            add(Capability::WalletGetCoins).await,
            AddedCapabilities::MayNotAsk(None)
        );
        store.set_agent_token_hash("a", "h2").await.unwrap();
        assert_eq!(
            add(Capability::WalletGetCoins).await,
            AddedCapabilities::Revoked
        );
    }

    #[tokio::test]
    async fn rotate_invalidates_old_hash() {
        let (store, _dir) = store().await;
        let agent = sample("a");
        store.insert_agent(&agent, "old").await.unwrap();

        assert!(store.set_agent_token_hash(&agent.id, "new").await.unwrap());
        assert!(
            store
                .find_agent_by_token_hash("old")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .find_agent_by_token_hash("new")
                .await
                .unwrap()
                .is_some()
        );
        assert!(!store.set_agent_token_hash("missing", "x").await.unwrap());
    }

    #[tokio::test]
    async fn delete_removes_agent() {
        let (store, _dir) = store().await;
        let agent = sample("a");
        store.insert_agent(&agent, "h1").await.unwrap();

        assert!(store.delete_agent(&agent.id).await.unwrap());
        assert!(!store.delete_agent(&agent.id).await.unwrap());
        assert!(store.get_agent(&agent.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn touch_sets_last_used() {
        let (store, _dir) = store().await;
        let agent = sample("a");
        store.insert_agent(&agent, "h1").await.unwrap();

        store.touch_agent_last_used(&agent.id, 42).await.unwrap();
        let got = store.get_agent(&agent.id).await.unwrap().unwrap();
        assert_eq!(got.last_used_at_ms, Some(42));
    }

    #[tokio::test]
    async fn list_is_sorted_by_name() {
        let (store, _dir) = store().await;
        store.insert_agent(&sample("zeta"), "h1").await.unwrap();
        store.insert_agent(&sample("alpha"), "h2").await.unwrap();

        let names: Vec<_> = store
            .list_agents()
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }

    #[tokio::test]
    async fn stored_capabilities_agents_cannot_have_are_dropped() {
        let (store, _dir) = store().await;
        store
            .insert_agent(&agent("a", &[Capability::WalletGetCoins]), "h")
            .await
            .unwrap();
        sqlx::query(
            "UPDATE sage_agents SET capabilities_json = '[\"wallet.get_coins\",\"wallet.not_a_capability\",\"wallet.send_xch_auto_submit\",\"wallet.get_secret_key\"]'",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let agents = store.list_agents().await.unwrap();
        assert_eq!(
            agents[0].capabilities,
            BTreeSet::from([Capability::WalletGetCoins])
        );
    }

    #[tokio::test]
    async fn a_level_decides_what_an_agent_holds() {
        let (store, _dir) = store().await;
        let agent = Agent {
            can_request_permissions: true,
            ..sample("a")
        };
        store.insert_agent(&agent, "h").await.unwrap();
        let edit = AgentEdit {
            access: AgentAccess::Level {
                level: AccessLevel::Transact,
            },
            ..agent.edit()
        };
        store.update_agent("a", &edit, 1).await.unwrap();

        let saved = store.get_agent("a").await.unwrap().unwrap();
        assert_eq!(saved.edit(), edit);
        assert!(!saved.can_request_permissions);
        // Agents have a tool for everything Transact adds, but not for every read.
        let grantable = grantable_capabilities().into_iter().collect();
        assert_eq!(saved.capabilities, grantable);

        // A request that was waiting when the user picked the level.
        let add = [Capability::WalletGetContacts].into();
        let added = store.add_capabilities("h", &add).await.unwrap();
        assert_eq!(added, AddedCapabilities::MayNotAsk(edit.access.level()));

        // As if the level had less when it was saved: reads are added, ways to act aren't.
        let set = async |level: &str| {
            sqlx::query(
                "UPDATE sage_agents SET level_json = ?, can_request_permissions = 1, \
                 capabilities_json = '[\"wallet.sign_message\",\"wallet.get_secret_key\"]'",
            )
            .bind(level)
            .execute(store.pool())
            .await
            .unwrap();
            store.get_agent("a").await.unwrap().unwrap()
        };
        let older = set("\"transact\"").await;
        let mut expected = agent_level_capabilities(AccessLevel::ReadOnly);
        expected.insert(Capability::WalletSignMessage);
        assert_eq!(older.capabilities, expected);
        assert!(!older.can_request_permissions);

        let unknown = set("\"everything\"").await;
        assert_eq!(unknown.capabilities, BTreeSet::new());
        assert!(unknown.level.is_none() && !unknown.can_request_permissions);
    }

    #[tokio::test]
    async fn keys_that_were_ignored_before_are_not_revived() {
        let dir = TempDir::new().unwrap();
        let store = AgentStore::open(dir.path()).await.unwrap();
        let kept = agent("a", &[Capability::WalletGetCoins]);
        store.insert_agent(&kept, "h").await.unwrap();
        // As a database from before the migration.
        for sql in [
            "DELETE FROM _sqlx_migrations WHERE version >= 2",
            "ALTER TABLE sage_agents DROP COLUMN can_request_permissions",
            "ALTER TABLE sage_agents DROP COLUMN paused",
            "ALTER TABLE sage_agents DROP COLUMN level_json",
            "UPDATE sage_agents SET capabilities_json = '[\"wallet.get_contacts\",\"wallet.get_coins\"]'",
        ] {
            sqlx::query(sql).execute(store.pool()).await.unwrap();
        }
        store.close().await;

        let store = AgentStore::open(dir.path()).await.unwrap();
        assert_eq!(store.list_agents().await.unwrap(), [kept]);
    }

    #[tokio::test]
    async fn open_fails_on_a_corrupt_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("agents.sqlite"), b"not a database").unwrap();
        assert!(AgentStore::open(dir.path()).await.is_err());
    }

    #[tokio::test]
    async fn pruning_returns_the_stored_edit_revision_even_after_clock_rollback() {
        let (store, _dir) = store().await;
        let mut agent = scoped("a", &[7, 8]);
        agent.updated_at_ms = unix_timestamp_ms() + 60_000;
        store.insert_agent(&agent, "h").await.unwrap();
        let pruned = store.retain_agent_wallets(&[8]).await.unwrap();
        let stored = store.get_agent("a").await.unwrap().unwrap();
        assert_eq!(pruned[0].updated_at_ms, stored.updated_at_ms);
        assert!(stored.updated_at_ms > agent.updated_at_ms);
    }

    #[tokio::test]
    async fn pruned_wallet_does_not_return_when_reimported() {
        let (store, _dir) = store().await;
        store
            .insert_agent(&scoped("a", &[7, 8]), "h")
            .await
            .unwrap();
        store.retain_agent_wallets(&[8]).await.unwrap();
        store.retain_agent_wallets(&[7, 8]).await.unwrap();
        let scope = store.get_agent("a").await.unwrap().unwrap().wallet_scope;
        assert_eq!(
            scope,
            WalletScope::SelectedWallets {
                fingerprints: vec![8]
            }
        );
    }

    #[tokio::test]
    async fn settings_default_then_round_trip() {
        let (store, _dir) = store().await;
        assert_eq!(
            store.get_server_settings().await.unwrap(),
            AgentServerSettings::default()
        );
        let next = AgentServerSettings {
            enabled: true,
            port: 9300,
        };
        store.set_server_settings(next).await.unwrap();
        assert_eq!(store.get_server_settings().await.unwrap(), next);
    }
}
