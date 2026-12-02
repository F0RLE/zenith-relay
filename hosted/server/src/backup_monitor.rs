//! Read-only delivery evidence on a separate operator listener.
mod repository;

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use repository::Repository;
use sqlx::PgPool;
use std::{
    future::Future,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::watch, time};
use uuid::Uuid;

const PERIOD: Duration = Duration::from_secs(60);
const MAX_AGE: Duration = Duration::from_secs(90);

#[derive(sqlx::FromRow)]
struct Primary {
    system_id: i64,
    version: i32,
    timeline: String,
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
    let (backup_at, wal_at) = tokio::join!(
        async {
            let (label, at) = info.backup(now, &db.timeline)?;
            repo.has_manifest(label).await.then_some(at)
        },
        async {
            let (wal, at) = wal?;
            let delivered = repo.segment_time(info.archive_id(), wal).await?;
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

fn epoch(value: i64, now: u64) -> Option<u64> {
    let at = u64::try_from(value).ok()?;
    (at > 0 && at <= now).then_some(at)
}

struct Snapshot {
    observed: time::Instant,
    delivery: Delivery,
}

type Sample = watch::Receiver<Option<Snapshot>>;

/// The returned poller is owned by the same process as the loopback listener.
pub fn start(
    pool: PgPool,
    origin: String,
    installation: Uuid,
    program: &Path,
    repo_config: &Path,
    stanza: &str,
    repo: u16,
) -> Result<(Router, impl Future<Output = std::convert::Infallible>), &'static str> {
    if installation.is_nil() {
        return Err("backup monitor requires a non-nil installation ID");
    }
    let repo = Repository::new(program, repo_config, stanza, repo)?;
    let (write, read) = watch::channel(None);
    let poll = async move {
        let mut interval = time::interval(PERIOD);
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let observed = time::Instant::now();
            let delivery = check(&pool, &origin, installation, &repo).await;
            write.send_replace(delivery.map(|delivery| Snapshot { observed, delivery }));
        }
    };
    Ok((
        Router::new()
            .route("/metrics", get(scrape))
            .with_state(read),
        poll,
    ))
}

async fn scrape(State(read): State<Sample>, headers: HeaderMap) -> Response {
    if !crate::probes::loopback_host(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut body = String::new();
    if let Some(snapshot) = read.borrow().as_ref()
        && snapshot.observed.elapsed() < MAX_AGE
    {
        let d = &snapshot.delivery;
        for (name, value) in [
            ("backup_completed", d.backup_at),
            ("wal_archived", d.wal_at),
            ("wal_oldest_pending", d.oldest_pending),
        ] {
            if let Some(value) = value {
                use std::fmt::Write;
                let _ = writeln!(body, "# TYPE relay_hosted_{name}_timestamp_seconds gauge");
                let _ = writeln!(body, "relay_hosted_{name}_timestamp_seconds {value}");
            }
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
