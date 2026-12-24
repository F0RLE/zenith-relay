//! Read-only delivery evidence on a separate operator listener.
mod repository;

use crate::auth::AccountReplica;
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
pub use repository::Repository;
use sqlx::PgPool;
use std::{
    future::Future,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::watch, time};
use uuid::Uuid;

const PERIOD: Duration = Duration::from_secs(60);
const MAX_AGE: Duration = Duration::from_secs(90);
const SCAN_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(sqlx::FromRow)]
struct Primary {
    system_id: i64,
    version: i32,
    timeline: String,
    segment_bytes: i64,
    wal_file: Option<String>,
    wal_at: Option<i64>,
    oldest_pending: Option<i64>,
}

async fn primary(pool: &PgPool, origin: &str, installation: Uuid) -> Option<Primary> {
    time::timeout(Duration::from_secs(2), async {
        let mut tx = pool.begin_with("BEGIN READ ONLY").await?;
        let row = sqlx::query_as(
            "SELECT system_identifier AS system_id,
                current_setting('server_version_num')::integer / 10000 AS version,
                left(pg_walfile_name(pg_current_wal_lsn()),8) AS timeline,
                pg_size_bytes(current_setting('wal_segment_size')) AS segment_bytes,
                last_archived_wal AS wal_file,
                floor(extract(epoch FROM last_archived_time))::bigint AS wal_at,
                (SELECT floor(extract(epoch FROM min(modification)))::bigint
                    FROM pg_ls_archive_statusdir() WHERE name LIKE '%.ready') AS oldest_pending
             FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
             CROSS JOIN pg_control_system() CROSS JOIN pg_stat_archiver
             WHERE i.singleton AND i.id=$1 AND i.public_origin=$2 AND s.restore_operation IS NULL
                 AND NOT pg_is_in_recovery() AND current_setting('archive_mode')='on'",
        )
        .bind(installation)
        .bind(origin)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(row)
    })
    .await
    .ok()?
    .ok()?
}

#[derive(Default)]
struct Delivery {
    backup_at: Option<u64>,
    wal_at: Option<u64>,
    oldest_pending: Option<u64>,
}

async fn check(pool: &PgPool, origin: &str, id: Uuid, repo: &Repository) -> Option<Delivery> {
    let db = primary(pool, origin, id).await?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let oldest_pending = match db.oldest_pending {
        Some(value) => epoch(value, now),
        None => Some(0),
    };
    let Some(info) = repo.info(&db).await else {
        return Some(Delivery {
            oldest_pending,
            ..Delivery::default()
        });
    };
    let wal = db
        .wal_file
        .as_deref()
        .filter(|wal| repository::on_timeline(wal, &db.timeline))
        .zip(db.wal_at.and_then(|value| epoch(value, now)));
    let base = info.backup(now, &db.timeline);
    let (backup_at, wal_at) = tokio::join!(
        async {
            let backup = base?;
            repo.has_manifest(backup.label).await.then_some(backup.at)
        },
        async {
            let (wal, at) = wal?;
            let delivery = repo.segment_time(info.archive_id(), base, wal, db.segment_bytes, now);
            let delivered = time::timeout(SCAN_TIMEOUT, delivery).await.ok()??;
            // Re-archiving an object already present must not refresh evidence.
            Some(at.min(epoch(delivered, now)?))
        }
    );
    Some(Delivery {
        backup_at,
        wal_at,
        oldest_pending,
    })
}

impl Repository {
    // A newer archived segment (or a backup completed after the named point)
    // cannot substitute for the segment that contains the account checkpoint.
    pub(crate) async fn checkpoint_base(
        &self,
        pool: &PgPool,
        origin: &str,
        installation: Uuid,
        system_id: i64,
        captured_at: u64,
        wal: &str,
    ) -> Option<String> {
        let archived =
            async {
                loop {
                    let db = primary(pool, origin, installation).await?;
                    if db.system_id != system_id || !repository::on_timeline(wal, &db.timeline) {
                        return None;
                    }
                    if db.wal_file.as_deref().is_some_and(|last| {
                        repository::on_timeline(last, &db.timeline) && last >= wal
                    }) {
                        return Some(db);
                    }
                    time::sleep(Duration::from_secs(2)).await;
                }
            };
        let db = time::timeout(Duration::from_secs(120), archived)
            .await
            .ok()??;
        self.verified_base(&db, captured_at, wal).await
    }

    async fn verified_base(&self, db: &Primary, captured_at: u64, wal: &str) -> Option<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if captured_at == 0 || captured_at > now || !repository::on_timeline(wal, &db.timeline) {
            return None;
        }
        let info = self.info(db).await?;
        // Timestamps only have second precision: use a strictly earlier base.
        let base = info.backup(captured_at - 1, &db.timeline)?;
        let chain = self.segment_time(info.archive_id(), Some(base), wal, db.segment_bytes, now);
        let (manifest, segment) = tokio::join!(
            self.has_manifest(base.label),
            time::timeout(SCAN_TIMEOUT, chain)
        );
        segment.ok()??;
        manifest.then(|| base.label.to_owned())
    }
}

fn epoch(value: i64, now: u64) -> Option<u64> {
    let at = u64::try_from(value).ok()?;
    (at > 0 && at <= now).then_some(at)
}

struct Snapshot {
    observed: time::Instant,
    delivery: Delivery,
}

#[derive(Clone)]
struct Sample {
    db: watch::Receiver<Option<Snapshot>>,
    accounts: watch::Receiver<Option<(time::Instant, u64)>>,
}

pub(crate) async fn check_accounts(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    repo: &Repository,
    replica: &AccountReplica,
) -> Option<u64> {
    let db = primary(pool, origin, installation).await?;
    let point = replica.read(installation, db.system_id).await?;
    let at = point.captured_at?;
    let label = repo.verified_base(&db, at, &point.wal_segment).await?;
    (point.backup_label? == label).then_some(at)
}

/// The returned poller is owned by the same process as the loopback listener.
pub fn start(
    pool: PgPool,
    origin: String,
    installation: Uuid,
    repo: Repository,
    replica: Option<AccountReplica>,
) -> Result<(Router, impl Future<Output = std::convert::Infallible>), &'static str> {
    if installation.is_nil() {
        return Err("backup monitor requires a non-nil installation ID");
    }
    let (write, db) = watch::channel(None);
    let (account_write, accounts) = watch::channel(None);
    let poll = async move {
        let database = async {
            let mut interval = time::interval(PERIOD);
            interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let observed = time::Instant::now();
                let delivery = check(&pool, &origin, installation, &repo).await;
                write.send_replace(delivery.map(|delivery| Snapshot { observed, delivery }));
            }
        };
        // A stalled archive mount must neither stop the DB poller nor create
        // another file read on each tick. Its own sample expires independently.
        let account_files = async {
            let Some(replica) = replica else {
                return std::future::pending().await;
            };
            let mut interval = time::interval(PERIOD);
            interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let observed = time::Instant::now();
                let at = check_accounts(&pool, &origin, installation, &repo, &replica).await;
                account_write.send_replace(at.map(|at| (observed, at)));
            }
        };
        tokio::select! {
            never = database => never,
            never = account_files => never,
        }
    };
    Ok((
        Router::new()
            .route("/metrics", get(scrape))
            .with_state(Sample { db, accounts }),
        poll,
    ))
}

async fn scrape(State(read): State<Sample>, headers: HeaderMap) -> Response {
    if !crate::probes::loopback_host(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut body = String::new();
    let db = read.db.borrow();
    let current = db.as_ref().filter(|s| s.observed.elapsed() < MAX_AGE);
    let accounts = read.accounts.borrow();
    for (name, value) in [
        (
            "backup_completed",
            current.and_then(|s| s.delivery.backup_at),
        ),
        ("wal_archived", current.and_then(|s| s.delivery.wal_at)),
        (
            "wal_oldest_pending",
            current.and_then(|s| s.delivery.oldest_pending),
        ),
        (
            "account_checkpoint",
            accounts
                .filter(|(t, _)| t.elapsed() < MAX_AGE)
                .map(|(_, at)| at),
        ),
    ] {
        if let Some(value) = value {
            use std::fmt::Write;
            let _ = writeln!(body, "# TYPE relay_hosted_{name}_timestamp_seconds gauge");
            let _ = writeln!(body, "relay_hosted_{name}_timestamp_seconds {value}");
        }
    }
    (
        [
            (
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::postgres::checkpoint_fixture;
