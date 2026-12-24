use sqlx::{PgExecutor, PgPool};
use std::time::Duration;
use uuid::Uuid;

pub(super) async fn lock_source<'e>(db: impl PgExecutor<'e>, source: Uuid) {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('text-source:'||$1::text,0))")
        .bind(source.to_string())
        .execute(db)
        .await
        .unwrap();
}

pub(super) async fn wait_for_worker(db: &PgPool, function: &str, event: Option<&str>, since: f64) {
    wait_for_workers(db, function, event, since, 1).await;
}

pub(super) async fn wait_for_workers(
    db: &PgPool,
    function: &str,
    event: Option<&str>,
    since: f64,
    count: i64,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let seen: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE usename='route_worker'
                    AND position($1::text IN query)>0 AND ($2::text IS NULL OR wait_event=$2)
                    AND query_start>to_timestamp($3)",
            )
            .bind(function)
            .bind(event)
            .bind(since)
            .fetch_one(db)
            .await
            .unwrap();
            if seen >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("selection worker did not reach {function}"));
}

// Expire only after reservation. An early expiry would not exercise the
// second owner check under the source lock or the release of an actual hold.
pub(super) async fn expire_gemini_at_claim<T>(
    db: &PgPool,
    source: Uuid,
    parent: Uuid,
    resume: impl Future<Output = T>,
) -> T {
    let mut lock = db.begin().await.unwrap();
    lock_source(&mut *lock, source).await;
    let expire = async {
        wait_for_worker(db, "claim_text_candidate", Some("advisory"), 0.0).await;
        assert_eq!(
            sqlx::query("UPDATE relay_hosted.gemini_continuation_bindings SET expires_at=clock_timestamp() WHERE parent_id=$1")
                .bind(parent)
                .execute(&mut *lock)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        lock.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(resume, expire);
    response
}

pub(super) async fn wait_for_diagnostic_link(db: &PgPool, rid: Uuid, code: &str, claimed: bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let matches: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM relay_hosted.request_diagnostics d
                 JOIN relay_hosted.text_requests r ON r.id=d.request_id
                 WHERE r.id=$1 AND d.code=$2
                   AND d.attempt_id IS NOT DISTINCT FROM CASE WHEN $3 THEN r.attempt_id END",
            )
            .bind(rid)
            .bind(code)
            .bind(claimed)
            .fetch_one(db)
            .await
            .unwrap();
            if matches > 0 {
                assert_eq!(matches, 1);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("did not retain {code}"));
}
