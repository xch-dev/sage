use chia_wallet_sdk::{driver::VaultVersion, prelude::*};
use sqlx::Row;

use crate::{
    Convert, Database, DatabaseError, DatabaseTx, Result, VaultConfig, VaultLayout, VaultMember,
    VaultRecoveryConfig, VaultSigners,
};

/// How a vault's layout became known. It has been checked against the vault's puzzle either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VaultConfigSource {
    Memo = 0,
    Kit = 1,
    /// This wallet made it.
    Sage = 2,
}

impl Database {
    /// The layout with an inner puzzle hash, if it's known.
    pub async fn vault_layout(&self, inner_puzzle_hash: Bytes32) -> Result<Option<VaultLayout>> {
        self.read_tx().await?.vault_layout(inner_puzzle_hash).await
    }
}

impl DatabaseTx<'_> {
    /// Every inner puzzle hash that has a known layout.
    pub async fn vault_config_inner_puzzle_hashes(&mut self) -> Result<Vec<Bytes32>> {
        sqlx::query("SELECT inner_puzzle_hash FROM vault_configs")
            .fetch_all(&mut *self.tx)
            .await?
            .into_iter()
            .map(|row| row.get::<Vec<u8>, _>("inner_puzzle_hash").convert())
            .collect()
    }

    pub async fn vault_layout(
        &mut self,
        inner_puzzle_hash: Bytes32,
    ) -> Result<Option<VaultLayout>> {
        let Some(row) = self.vault_config_row(inner_puzzle_hash).await? else {
            return Ok(None);
        };

        let Some(target) = row.target else {
            return Ok(Some(VaultLayout::Active(active_config(row)?)));
        };

        // The target is always saved along with the recovery.
        let target_row = self
            .vault_config_row(target.inner_puzzle_hash)
            .await?
            .ok_or(DatabaseError::VaultConfigNotFound)?;

        Ok(Some(VaultLayout::Recovering(Box::new(
            VaultRecoveryConfig {
                everyday: row.everyday,
                wait: row.wait,
                version: row.version,
                target: active_config(target_row)?,
                amount: target.amount,
                is_sealed: target.is_sealed,
            },
        ))))
    }

    /// Saves an active layout. The caller has to have built its inner puzzle hash from it.
    pub async fn insert_vault_config(
        &mut self,
        inner_puzzle_hash: Bytes32,
        config: &VaultConfig,
        source: VaultConfigSource,
    ) -> Result<()> {
        let id = sqlx::query(
            "
            INSERT OR IGNORE INTO vault_configs (
                inner_puzzle_hash, version, wait, everyday_threshold, recovery_threshold, source
            )
            VALUES (?, ?, ?, ?, ?, ?)
            RETURNING id
            ",
        )
        .bind(inner_puzzle_hash.as_ref())
        .bind(version_to_int(config.version))
        .bind(i64::try_from(config.wait)?)
        .bind(i64::try_from(config.everyday.threshold)?)
        .bind(i64::try_from(config.recovery.threshold)?)
        .bind(source as u8)
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|row| row.get::<i64, _>("id"));

        // Nothing about a layout can differ for the same inner puzzle hash.
        let Some(id) = id else {
            return Ok(());
        };

        self.insert_vault_members(id, false, &config.everyday)
            .await?;
        self.insert_vault_members(id, true, &config.recovery).await
    }

    /// Saves the layout of a vault that's being recovered, along with the one it leads to.
    pub async fn insert_vault_recovery_config(
        &mut self,
        inner_puzzle_hash: Bytes32,
        target_inner_puzzle_hash: Bytes32,
        config: &VaultRecoveryConfig,
        source: VaultConfigSource,
    ) -> Result<()> {
        self.insert_vault_config(target_inner_puzzle_hash, &config.target, source)
            .await?;

        let id = sqlx::query(
            "
            INSERT OR IGNORE INTO vault_configs (
                inner_puzzle_hash, version, wait, everyday_threshold,
                target_inner_puzzle_hash, target_amount, is_sealed, source
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            RETURNING id
            ",
        )
        .bind(inner_puzzle_hash.as_ref())
        .bind(version_to_int(config.version))
        .bind(i64::try_from(config.wait)?)
        .bind(i64::try_from(config.everyday.threshold)?)
        .bind(target_inner_puzzle_hash.as_ref())
        .bind(config.amount.to_be_bytes().as_slice())
        .bind(config.is_sealed)
        .bind(source as u8)
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|row| row.get::<i64, _>("id"));

        if let Some(id) = id {
            self.insert_vault_members(id, false, &config.everyday)
                .await?;
        }

        Ok(())
    }

    async fn insert_vault_members(
        &mut self,
        config_id: i64,
        is_recovery: bool,
        signers: &VaultSigners,
    ) -> Result<()> {
        for (position, member) in signers.members.iter().enumerate() {
            let (kind, key) = member_to_row(member);

            sqlx::query(
                "
                INSERT INTO vault_config_members (
                    vault_config_id, is_recovery, position, kind, key, is_puzzle_signed
                )
                VALUES (?, ?, ?, ?, ?, ?)
                ",
            )
            .bind(config_id)
            .bind(is_recovery)
            .bind(i64::try_from(position)?)
            .bind(kind)
            .bind(key)
            .bind(member.is_puzzle_signed())
            .execute(&mut *self.tx)
            .await?;
        }

        Ok(())
    }

    async fn vault_config_row(&mut self, inner_puzzle_hash: Bytes32) -> Result<Option<ConfigRow>> {
        let Some(row) = sqlx::query("SELECT * FROM vault_configs WHERE inner_puzzle_hash = ?")
            .bind(inner_puzzle_hash.as_ref())
            .fetch_optional(&mut *self.tx)
            .await?
        else {
            return Ok(None);
        };

        let mut everyday = Vec::new();
        let mut recovery = Vec::new();

        for member in sqlx::query(
            "
            SELECT is_recovery, kind, key, is_puzzle_signed FROM vault_config_members
            WHERE vault_config_id = ?
            ORDER BY position
            ",
        )
        .bind(row.get::<i64, _>("id"))
        .fetch_all(&mut *self.tx)
        .await?
        {
            let side = if member.get("is_recovery") {
                &mut recovery
            } else {
                &mut everyday
            };

            side.push(member_from_row(
                member.get("kind"),
                member.get("key"),
                member.get("is_puzzle_signed"),
            )?);
        }

        let target = match row.get::<Option<Vec<u8>>, _>("target_inner_puzzle_hash") {
            Some(inner_puzzle_hash) => Some(RecoveryTarget {
                inner_puzzle_hash: inner_puzzle_hash.convert()?,
                amount: row.get::<Vec<u8>, _>("target_amount").convert()?,
                is_sealed: row.get("is_sealed"),
            }),
            None => None,
        };

        Ok(Some(ConfigRow {
            everyday: VaultSigners::new(
                everyday,
                usize::try_from(row.get::<i64, _>("everyday_threshold"))?,
            ),
            recovery: row
                .get::<Option<i64>, _>("recovery_threshold")
                .map(|threshold| {
                    Ok::<_, DatabaseError>(VaultSigners::new(recovery, usize::try_from(threshold)?))
                })
                .transpose()?,
            wait: row.get::<i64, _>("wait").convert()?,
            version: version_from_int(row.get("version"))?,
            target,
        }))
    }
}

struct ConfigRow {
    everyday: VaultSigners,
    recovery: Option<VaultSigners>,
    wait: u64,
    version: VaultVersion,
    target: Option<RecoveryTarget>,
}

struct RecoveryTarget {
    inner_puzzle_hash: Bytes32,
    amount: u64,
    is_sealed: bool,
}

fn active_config(row: ConfigRow) -> Result<VaultConfig> {
    Ok(VaultConfig {
        everyday: row.everyday,
        recovery: row.recovery.ok_or(DatabaseError::VaultConfigNotFound)?,
        wait: row.wait,
        version: row.version,
    })
}

fn version_to_int(version: VaultVersion) -> i64 {
    match version {
        VaultVersion::Legacy => 0,
        VaultVersion::ForceSingletonRecreation => 1,
    }
}

fn version_from_int(version: i64) -> Result<VaultVersion> {
    match version {
        0 => Ok(VaultVersion::Legacy),
        1 => Ok(VaultVersion::ForceSingletonRecreation),
        _ => Err(DatabaseError::InvalidEnumVariant),
    }
}

fn member_to_row(member: &VaultMember) -> (i64, Vec<u8>) {
    match member {
        VaultMember::Bls { public_key, .. } => (0, public_key.to_bytes().to_vec()),
        VaultMember::Secp256r1 { public_key, .. } => (1, public_key.to_bytes().to_vec()),
        VaultMember::Secp256k1 { public_key, .. } => (2, public_key.to_bytes().to_vec()),
        VaultMember::Passkey { public_key, .. } => (3, public_key.to_bytes().to_vec()),
        VaultMember::Singleton { launcher_id, .. } => (4, launcher_id.to_vec()),
    }
}

fn member_from_row(kind: i64, key: Vec<u8>, puzzle_signed: bool) -> Result<VaultMember> {
    let r1_key = |key: Vec<u8>| -> Result<R1PublicKey> {
        R1PublicKey::from_bytes(&key.convert()?).map_err(|_| DatabaseError::InvalidVaultKey)
    };

    Ok(match kind {
        0 => VaultMember::Bls {
            public_key: key.convert()?,
            puzzle_signed,
        },
        1 => VaultMember::Secp256r1 {
            public_key: r1_key(key)?,
            puzzle_signed,
        },
        2 => VaultMember::Secp256k1 {
            public_key: K1PublicKey::from_bytes(&key.convert()?)
                .map_err(|_| DatabaseError::InvalidVaultKey)?,
            puzzle_signed,
        },
        3 => VaultMember::Passkey {
            public_key: r1_key(key)?,
            puzzle_signed,
        },
        4 => VaultMember::Singleton {
            launcher_id: key.convert()?,
            puzzle_signed,
        },
        _ => return Err(DatabaseError::InvalidEnumVariant),
    })
}
