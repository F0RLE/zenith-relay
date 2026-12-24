//! An offline restore requires exclusive ownership and a fenced database.
//! Online capture reads immutable revisions on both sides of a named WAL point.
use super::{DisallowOverwrite, InventoryFiles, LIMIT, OVERHEAD, present};
use crate::{
    account_link,
    auth::local_accounts::pool::economics::{SUMMARY_FILE, SUMMARY_LIMIT, valid_summary},
    backup_monitor::Repository,
    config, db, file_mode, vault,
};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use std::{env, path::Path};
use uuid::Uuid;
use zenith_relay_vault_envelope::Envelope;
use zeroize::Zeroizing;

mod readback;
pub use readback::AccountReplica;

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, &'static str>;
const DATABASE: &str = "cannot verify the account recovery installation and WAL point";
const STORAGE: &str = "account recovery requires separate private directories and matching keys";
const INVALID: &str = "account recovery point does not match the installation or files";
const INDEX: &str = "point.zhv";
const INDEX_LIMIT: usize = 2 * SUMMARY_LIMIT + 4096;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AccountPoint {
    pub point: Uuid,
    pub lsn: String,
    pub wal_segment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_label: Option<String>,
    // Only in the operator's receipt, never in the index it identifies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<readback::Delivery>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Binding {
    installation: Uuid,
    system_id: i64,
    version: String,
    schema: i64,
    config: Vec<u8>,
    link: Vec<u8>,
    inventory: Uuid,
    frame: Vec<u8>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    binding: Binding,
    wal: AccountPoint,
    usage: Option<String>,
}

struct Workspace<'a> {
    installation: Uuid,
    config: &'a str,
    accounts: &'a Path,
    link: &'a Path,
}

#[derive(Clone, Copy)]
pub enum AccountCheckpoint<'a> {
    Backup,
    OnlineBackup,
    Publish(&'a Repository),
    Restore(Uuid),
}

pub async fn account_checkpoint(
    installation: Uuid,
    backup: &Path,
    action: AccountCheckpoint<'_>,
) -> Result<AccountPoint> {
    let source = config::Config::source()?;
    let settings = config::Config::parse(&source)?;
    let accounts = env::var_os("ZENITH_RELAY_HOSTED_ACCOUNTS_DIR").ok_or(STORAGE)?;
    let link = env::var_os("ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR").ok_or(STORAGE)?;
    let pool = db::connect(&settings, &config::database_url()?).await?;
    let workspace = Workspace {
        installation,
        config: &source,
        accounts: Path::new(&accounts),
        link: Path::new(&link),
    };
    workspace.run(&pool, &settings.server, backup, action).await
}

impl Workspace<'_> {
    async fn run(
        &self,
        pool: &PgPool,
        server: &config::Server,
        backup: &Path,
        action: AccountCheckpoint<'_>,
    ) -> Result<AccountPoint> {
        let online = matches!(
            action,
            AccountCheckpoint::OnlineBackup | AccountCheckpoint::Publish(_)
        );
        let restore = match action {
            AccountCheckpoint::Restore(id) => Some(id),
            _ => None,
        };
        if self.installation.is_nil() || restore.is_some_and(|id| id.is_nil()) {
            return Err(INVALID);
        }
        let origin = &server.public_origin;
        let port = server.account_supply_port.ok_or(INVALID)?;
        let (files, exists, _exclusive) = if online {
            let directory = InventoryFiles::private_directory(self.accounts)?;
            (InventoryFiles::existing(origin, &directory)?, true, None)
        } else {
            let (files, exists, lock) = InventoryFiles::locked(origin, self.accounts, None)?;
            (files, exists, Some(lock))
        };
        let link = vault::safe_path(self.link).map_err(|_| STORAGE)?;
        let tag = account_link::recovery_tag(origin, port, &link, files.directory())?;
        let parent = vault::safe_path(backup.parent().ok_or(STORAGE)?).map_err(|_| STORAGE)?;
        let root = parent.join(backup.file_name().ok_or(STORAGE)?);
        if matches!(action, AccountCheckpoint::Publish(_)) {
            readback::Delivery::directory(&root)?;
        }
        if [&link, files.directory()]
            .into_iter()
            .any(|dir| root.starts_with(dir) || dir.starts_with(&root))
        {
            return Err(STORAGE);
        }
        let frame = if restore.is_some() {
            let dir = vault::safe_path(&root).map_err(|_| STORAGE)?;
            if !dir
                .metadata()
                .is_ok_and(|m| m.is_dir() && file_mode::owner_only(&m))
            {
                return Err(STORAGE);
            }
            read_frame(&dir.join("accounts.zhv"))?
        } else {
            // Reject occupied destinations before taking the database locks.
            // new_private_snapshot still creates the directory exclusively.
            if !root
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(STORAGE);
            }
            read_frame(&files.path)?
        };
        let (inventory, ticket) = {
            let data = files.read(&frame)?;
            (
                files.inventory_id(&data.host_id),
                data.pending.map(|p| p.ticket),
            )
        };
        let usage = if restore.is_none() {
            read_summary(&files)?
        } else {
            None
        };
        let mut tx = pool.begin().await.map_err(|_| DATABASE)?;
        if db::installation_schema(&mut *tx, origin).await? != restore.is_some() {
            return Err("backup needs the original installation; recovery needs a fenced database");
        }
        if online {
            // Exclude a receipt decision between checking the pending ticket
            // and marking WAL. Never wait behind a concurrent account edit.
            sqlx::query("LOCK TABLE relay_hosted.account_edits IN SHARE MODE NOWAIT")
                .execute(&mut *tx)
                .await
                .map_err(|_| DATABASE)?;
        }
        let (system_id, replay): (i64, Option<String>) = sqlx::query_as(
            "SELECT (pg_control_system()).system_identifier,pg_last_wal_replay_lsn()::text
             FROM relay_hosted.installations i
             JOIN relay_hosted.service_control s ON s.installation_id=i.id
             WHERE i.singleton AND i.id=$1 AND i.public_origin=$2 AND i.account_supply_port=$3
               AND i.account_supply_store=$4 AND (s.mode='maintenance' OR $7)
               AND (s.restore_operation IS NOT NULL)=$5 AND NOT pg_is_in_recovery()
               AND ($5 OR current_setting('archive_mode') IN ('on','always'))
               AND ($6::uuid IS NULL OR EXISTS (
                   SELECT FROM relay_hosted.account_edits e WHERE e.installation_id=i.id
                     AND e.inventory_id=$4 AND e.owner_id=i.owner_user_id AND e.ticket=$6))
               AND NOT EXISTS (
                   SELECT FROM relay_hosted.account_edits e WHERE e.installation_id=i.id
                     AND e.inventory_id=$4 AND e.outcome='pending' AND e.ticket IS DISTINCT FROM $6)
             FOR SHARE OF i,s NOWAIT",
        )
        .bind(self.installation)
        .bind(origin)
        .bind(i32::from(port))
        .bind(inventory)
        .bind(restore.is_some())
        .bind(ticket)
        .bind(online)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| DATABASE)?
        .ok_or(DATABASE)?;
        let binding = Binding {
            installation: self.installation,
            system_id,
            version: env!("CARGO_PKG_VERSION").into(),
            schema: db::schema_version(),
            config: digest(&SHA256, self.config.as_bytes()).as_ref().to_vec(),
            link: tag,
            inventory,
            frame: digest(&SHA256, &frame).as_ref().to_vec(),
        };
        if let Some(id) = restore {
            let checkpoint = Checkpoint::open(&files, &root)?;
            if checkpoint.binding != binding
                || checkpoint.wal.point != id
                || replay.as_deref() != Some(checkpoint.wal.lsn.as_str())
            {
                return Err(INVALID);
            }
            checkpoint.install(&files, exists, &frame)?;
            tx.commit().await.map_err(|_| DATABASE)?;
            return Ok(checkpoint.wal);
        }
        let wal = mark(&mut tx).await?;
        // Release database locks before disk reads, a segment switch or staging.
        tx.commit().await.map_err(|_| DATABASE)?;
        let mut checkpoint = Checkpoint {
            binding,
            wal,
            usage,
        };
        if online {
            checkpoint.verify_source(&files, &frame, origin, port, &link)?;
        }
        sqlx::query("SELECT pg_switch_wal()")
            .execute(pool)
            .await
            .map_err(|_| DATABASE)?;
        if let AccountCheckpoint::Publish(repo) = action {
            let label = repo
                .checkpoint_base(
                    pool,
                    origin,
                    self.installation,
                    system_id,
                    checkpoint.wal.captured_at.ok_or(INVALID)?,
                    &checkpoint.wal.wal_segment,
                )
                .await
                .ok_or("account checkpoint has no verified base and matching archived WAL")?;
            checkpoint.wal.backup_label = Some(label);
        }
        let dir = vault::new_private_snapshot(&root).map_err(|_| STORAGE)?;
        write_new(&dir.join("accounts.zhv"), &frame)?;
        if read_frame(&dir.join("accounts.zhv"))? != frame {
            return Err(INVALID);
        }
        // The sealed index is the final file. Never publish it before the
        // inventory has been read back or while waiting for the archiver.
        let index = checkpoint.seal(&files, &dir)?;
        if Checkpoint::open(&files, &dir)? != checkpoint {
            return Err(INVALID);
        }
        if matches!(action, AccountCheckpoint::Publish(_)) {
            checkpoint.wal.delivery =
                Some(readback::Delivery::new(&checkpoint.binding, &dir, index)?);
        }
        Ok(checkpoint.wal)
    }
}

async fn mark(tx: &mut Transaction<'_, Postgres>) -> Result<AccountPoint> {
    let point = Uuid::new_v4();
    let (lsn, wal_segment, captured_at): (String, String, i64) = sqlx::query_as(
        "SELECT lsn::text,pg_walfile_name(lsn),floor(extract(epoch FROM statement_timestamp()))::bigint
         FROM pg_create_restore_point($1) AS lsn",
    )
    .bind(format!("relay-{point}"))
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| DATABASE)?;
    Ok(AccountPoint {
        point,
        lsn,
        wal_segment,
        captured_at: Some(captured_at.try_into().map_err(|_| DATABASE)?),
        backup_label: None,
        delivery: None,
    })
}

fn read_frame(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    vault::read_private(path, LIMIT + OVERHEAD).map_err(|_| STORAGE)
}

fn read_summary(files: &InventoryFiles) -> Result<Option<String>> {
    let path = files.directory().join(SUMMARY_FILE);
    if !present(&path)? {
        return Ok(None);
    }
    let bytes = vault::read_private(&path, SUMMARY_LIMIT).map_err(|_| STORAGE)?;
    if !valid_summary(&bytes) {
        return Err(INVALID);
    }
    Ok(Some(
        std::str::from_utf8(&bytes).map_err(|_| INVALID)?.into(),
    ))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    vault::write_private(path, bytes, DisallowOverwrite).map_err(|_| STORAGE)
}

impl Checkpoint {
    fn verify_source(
        &self,
        files: &InventoryFiles,
        frame: &[u8],
        origin: &str,
        port: u16,
        link: &Path,
    ) -> Result<()> {
        // Every inventory write atomically publishes a freshly sealed frame.
        // Even saving identical plaintext during capture invalidates the point.
        let current = InventoryFiles::existing(origin, files.directory())?;
        if current.key != files.key
            || read_frame(&current.path)?.as_slice() != frame
            || read_summary(&current)? != self.usage
            || account_link::recovery_tag(origin, port, link, current.directory())?
                != self.binding.link
        {
            return Err("account files changed during capture; retry the full checkpoint");
        }
        Ok(())
    }

    fn envelope() -> Envelope<'static> {
        Envelope::Hosted(b"relay:server-accounts:recovery:v1")
    }

    fn seal(&self, files: &InventoryFiles, dir: &Path) -> Result<Vec<u8>> {
        let bytes = zenith_relay_core::bounded_json::to_zeroizing_vec_with_limit(self, INDEX_LIMIT)
            .map_err(|_| INVALID)?;
        let sealed = Self::envelope().seal(&files.key, &bytes)?;
        write_new(&dir.join(INDEX), &sealed)?;
        Ok(digest(&SHA256, &sealed).as_ref().to_vec())
    }

    fn open(files: &InventoryFiles, dir: &Path) -> Result<Self> {
        let sealed =
            vault::read_private(&dir.join(INDEX), INDEX_LIMIT + OVERHEAD).map_err(|_| STORAGE)?;
        let plain = Self::envelope().open(&files.key, &sealed)?;
        let checkpoint: Self = serde_json::from_slice(&plain).map_err(|_| INVALID)?;
        if checkpoint.wal.delivery.is_some() {
            return Err(INVALID);
        }
        Ok(checkpoint)
    }

    fn install(&self, files: &InventoryFiles, exists: bool, frame: &[u8]) -> Result<()> {
        // Only a byte-identical retry may find files from an earlier attempt.
        // Publish the inventory last: a partial write cannot create a usable pair.
        let usage = read_summary(files)?;
        if usage != self.usage {
            let expected = self.usage.as_deref().ok_or(INVALID)?.as_bytes();
            if exists || usage.is_some() || !valid_summary(expected) {
                return Err(INVALID);
            }
            write_new(&files.directory().join(SUMMARY_FILE), expected)?;
        }
        if !exists {
            write_new(&files.path, frame)?;
        }
        if read_frame(&files.path)?.as_slice() != frame || read_summary(files)? != self.usage {
            return Err(INVALID);
        }
        Ok(())
    }
}
