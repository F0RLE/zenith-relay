//! Offline ledger evidence, not a database backup or an authority to prune.
mod ledger;

use crate::{db, file_mode, vault};
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use futures_util::TryStreamExt;
pub use ledger::Totals;
use ledger::{Operation, Replay, Wallet};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::{PgPool, types::Json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zenith_relay_core::bounded_read;
use zenith_relay_vault_envelope::{Envelope, OVERHEAD};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "ledger archive verification failed";
const STORAGE: &str = "ledger archive storage unavailable";
const SOURCE: &str = "ledger snapshot unavailable";
const INDEX: &str = "index.zhv";
const PAGE_SIZE: usize = 512;
const PAGE_BYTES: usize = 2 * 1024 * 1024;
const INDEX_BYTES: usize = 32 * 1024 * 1024;
const MAX_PAGES: usize = 131_072;

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub installation: Uuid,
    pub workspace: Uuid,
    pub snapshot: Uuid,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    scope: Scope,
    observed_us: i64,
    wallet: Wallet,
    totals: Totals,
    pages: Vec<Page>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    first: Uuid,
    last: Uuid,
    count: usize,
    sha256: String,
}

struct Archive {
    scope: Scope,
    root: PathBuf,
    key: Zeroizing<[u8; 32]>,
}

impl Archive {
    fn new(scope: Scope, key: &Path, path: &Path, create: bool) -> Result<Self> {
        if scope.installation.is_nil() || scope.workspace.is_nil() || scope.snapshot.is_nil() {
            return Err(INVALID);
        }
        let key_path = vault::safe_path(key).map_err(|_| STORAGE)?;
        let key = vault::read_operator_key(&key_path).map_err(|_| STORAGE)?;
        let root = if create {
            vault::new_private_snapshot(path).map_err(|_| STORAGE)?
        } else {
            vault::safe_path(path).map_err(|_| STORAGE)?
        };
        let meta = root.metadata().map_err(|_| STORAGE)?;
        if !meta.is_dir() || !file_mode::owner_only(&meta) || key_path.starts_with(&root) {
            return Err(STORAGE);
        }
        Ok(Self { scope, root, key })
    }

    fn context(&self, name: &str) -> String {
        let s = self.scope;
        format!(
            "relay-hosted/ledger/v1/{}/{}/{}/{name}",
            s.installation, s.workspace, s.snapshot
        )
    }

    fn write(&self, name: &str, value: &impl Serialize, max: usize) -> Result<String> {
        let plain = Zeroizing::new(serde_json::to_vec(value).map_err(|_| INVALID)?);
        if plain.len() > max {
            return Err("ledger archive object exceeds the format limit");
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&plain).map_err(|_| INVALID)?;
        let packed = Zeroizing::new(encoder.finish().map_err(|_| INVALID)?);
        if packed.len() > max {
            return Err(INVALID);
        }
        let frame = Envelope::Hosted(self.context(name).as_bytes()).seal(&self.key, &packed)?;
        vault::write_private(
            &self.root.join(name),
            &frame,
            atomicwrites::DisallowOverwrite,
        )
        .map_err(|_| STORAGE)?;
        Ok(hex::encode(digest(&SHA256, &frame)))
    }

    fn read<T: DeserializeOwned>(
        &self,
        name: &str,
        max: usize,
        expected: Option<&str>,
    ) -> Result<T> {
        let frame =
            vault::read_private(&self.root.join(name), max + OVERHEAD).map_err(|_| STORAGE)?;
        if expected.is_some_and(|sha| hex::encode(digest(&SHA256, &frame)) != sha) {
            return Err(INVALID);
        }
        let packed = Envelope::Hosted(self.context(name).as_bytes())
            .open(&self.key, &frame)
            .map_err(|_| INVALID)?;
        let mut decoder = GzDecoder::new(packed.as_slice());
        let mut bytes = Zeroizing::new(Vec::new());
        bounded_read::read_to_end(&mut decoder, max as u64, &mut bytes).map_err(|_| INVALID)?;
        if !decoder.into_inner().is_empty() {
            return Err(INVALID);
        }
        serde_json::from_slice(&bytes).map_err(|_| INVALID)
    }

    fn flush(&self, pages: &mut Vec<Page>, items: &mut Vec<Operation>) -> Result<()> {
        if pages.len() >= MAX_PAGES {
            return Err("ledger snapshot exceeds the format limit");
        }
        let name = format!("{:08}.zhv", pages.len());
        pages.push(Page {
            first: items.first().ok_or(INVALID)?.id,
            last: items.last().ok_or(INVALID)?.id,
            count: items.len(),
            sha256: self.write(&name, items, PAGE_BYTES)?,
        });
        items.clear();
        Ok(())
    }

    fn page(&self, number: usize, page: &Page) -> Result<Vec<Operation>> {
        let name = format!("{number:08}.zhv");
        let items: Vec<Operation> = self.read(&name, PAGE_BYTES, Some(&page.sha256))?;
        if items.len() != page.count
            || items.len() > PAGE_SIZE
            || items.first().ok_or(INVALID)?.id != page.first
            || items.last().ok_or(INVALID)?.id != page.last
        {
            return Err(INVALID);
        }
        Ok(items)
    }

    fn index(&self) -> Result<Manifest> {
        let index: Manifest = self.read(INDEX, INDEX_BYTES, None)?;
        if index.version != 1
            || index.scope != self.scope
            || index.pages.len() > MAX_PAGES
            || index.pages.windows(2).any(|p| p[0].last >= p[1].first)
        {
            return Err(INVALID);
        }
        Ok(index)
    }

    fn operation(&self, index: &Manifest, id: Uuid) -> Result<Option<Operation>> {
        let n = index.pages.partition_point(|page| page.last < id);
        let Some(page) = index.pages.get(n).filter(|p| p.first <= id) else {
            return Ok(None);
        };
        Ok(self.page(n, page)?.into_iter().find(|op| op.id == id))
    }

    fn replay(&self, index: &Manifest) -> Result<Totals> {
        let mut rebuilt = Replay::default();
        for (number, page) in index.pages.iter().enumerate() {
            for item in self.page(number, page)? {
                rebuilt.apply(&item, false)?;
                if let Some(id) = item.refunded_payment
                    && !self.operation(index, id)?.is_some_and(|op| op.is_payment())
                {
                    return Err(INVALID);
                }
            }
        }
        if rebuilt.totals != index.totals {
            return Err(INVALID);
        }
        index.wallet.reconcile(&rebuilt.totals)?;
        Ok(rebuilt.totals)
    }
}

impl Scope {
    /// Read one workspace under one read-only snapshot. Only the database
    /// owner has these table privileges. No runtime grants are added.
    pub async fn export(
        self,
        pool: &PgPool,
        origin: &str,
        key: &Path,
        path: &Path,
    ) -> Result<Totals> {
        let mut tx = pool.begin().await.map_err(|_| SOURCE)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|_| SOURCE)?;
        if db::installation_schema(&mut *tx, origin).await? {
            return Err(SOURCE);
        }
        let (observed_us, revision, available, reserved, refund_reserved, entries, postings):
            (i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (extract(epoch FROM transaction_timestamp())*1000000)::bigint,
                w.revision,w.available_micro_usd,w.reserved_micro_usd,w.refund_reserved_micro_usd,
                (SELECT count(*) FROM relay_hosted.journal_transactions t WHERE t.workspace_id=w.workspace_id),
                (SELECT count(*) FROM relay_hosted.journal_transactions t
                    JOIN relay_hosted.journal_postings p ON p.transaction_id=t.id WHERE t.workspace_id=w.workspace_id)
             FROM relay_hosted.wallets w CROSS JOIN relay_hosted.installations i
             WHERE (i.id,i.public_origin,w.workspace_id)=($1,$2,$3)
                AND pg_has_role(current_user,(SELECT relowner FROM pg_class
                    WHERE oid='relay_hosted.journal_transactions'::regclass),'USAGE')",
        )
        .bind(self.installation)
        .bind(origin)
        .bind(self.workspace)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| SOURCE)?;
        let archive = Archive::new(self, key, path, true)?;
        let (mut open, mut closed) = (Replay::default(), Replay::default());
        let mut pages = Vec::new();
        let mut batch = Vec::with_capacity(PAGE_SIZE);
        {
            let mut rows = sqlx::query_as::<_, (bool, Json<Operation>)>(include_str!(
                "ledger_archive/operations.sql"
            ))
            .bind(self.workspace)
            .fetch(&mut *tx);
            while let Some((pending, Json(operation))) =
                rows.try_next().await.map_err(|_| SOURCE)?
            {
                if pending {
                    open.apply(&operation, true)?;
                    continue;
                }
                closed.apply(&operation, false)?;
                batch.push(operation);
                if batch.len() == PAGE_SIZE {
                    archive.flush(&mut pages, &mut batch)?;
                }
            }
        }
        tx.commit().await.map_err(|_| SOURCE)?;
        if !batch.is_empty() {
            archive.flush(&mut pages, &mut batch)?;
        }
        if open.held != i128::from(reserved) || open.refund_held != i128::from(refund_reserved) {
            return Err(INVALID);
        }
        let index = Manifest {
            version: 1,
            scope: self,
            observed_us,
            wallet: Wallet {
                revision,
                available,
                reserved,
                refund_reserved,
                open_holds: open.totals.entries,
                open_postings: open.totals.postings,
                entries,
                postings,
            },
            totals: closed.totals,
            pages,
        };
        // Commit marker last. A partial directory never authorizes anything.
        let totals = archive.replay(&index)?;
        archive.write(INDEX, &index, INDEX_BYTES)?;
        Ok(totals)
    }

    /// Restore into an isolated, bounded in-memory ledger. No database access.
    pub fn verify(self, key: &Path, path: &Path) -> Result<Totals> {
        let archive = Archive::new(self, key, path, false)?;
        archive.replay(&archive.index()?)
    }

    /// A targeted lookup authenticates its page but is not a full verification.
    pub fn lookup(self, key: &Path, path: &Path, operation: Uuid) -> Result<Option<Totals>> {
        let archive = Archive::new(self, key, path, false)?;
        let index = archive.index()?;
        let Some(item) = archive.operation(&index, operation)? else {
            return Ok(None);
        };
        let mut replay = Replay::default();
        replay.apply(&item, false)?;
        Ok(Some(replay.totals))
    }
}

#[cfg(test)]
mod tests;
