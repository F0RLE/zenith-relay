//! Background recovery owns leases, never provider sends or a second ledger.
use super::WorkerDatabase;
use futures_util::{StreamExt, stream};
use sqlx::PgPool;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct RecoveryMetrics {
    processed: AtomicU64,
    retries: AtomicU64,
}

impl RecoveryMetrics {
    pub(crate) fn counters(&self) -> (u64, u64) {
        (self.processed.load(Relaxed), self.retries.load(Relaxed))
    }
}

enum Outcome {
    Processed,
    Deferred,
    Stale,
}

async fn recover(pool: &PgPool, request: Uuid, version: Uuid) -> sqlx::Result<Outcome> {
    let result: sqlx::Result<String> =
        sqlx::query_scalar("SELECT relay_hosted.finish_text_recovery($1,$2)")
            .bind(request)
            .bind(version)
            .fetch_one(pool)
            .await;
    match result {
        Ok(state) => {
            if state == "stale" {
                return Ok(Outcome::Stale);
            }
            if !matches!(state.as_str(), "settled" | "released" | "pending" | "held") {
                return Err(sqlx::Error::Protocol("unexpected recovery state".into()));
            }
            // A partial observation was successfully applied even when the
            // original deadline has not arrived. It is not a failed attempt.
            Ok(Outcome::Processed)
        }
        Err(error) => {
            // Connection, schema, grant or storage failures affect the whole
            // worker. Do not quarantine healthy requests because of them.
            let code = error.as_database_error().and_then(|db| db.code());
            if !code.as_deref().is_some_and(|code| {
                matches!(code, "55P03" | "57014" | "40P01" | "40001")
                    || code.starts_with("22")
                    || code.starts_with("23")
                    || code.starts_with("P0")
            }) {
                return Err(error);
            }
            // A failed SQL statement rolls back. Defer in a separate transaction
            // only if we still own the lease (including a lost commit reply).
            let scheduled: bool =
                sqlx::query_scalar("SELECT relay_hosted.defer_text_recovery($1,$2)")
                    .bind(request)
                    .bind(version)
                    .fetch_one(pool)
                    .await?;
            if scheduled {
                Ok(Outcome::Deferred)
            } else {
                Ok(Outcome::Stale)
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Batch {
    pub processed: usize,
    pub deferred: usize,
}

pub(crate) async fn batch(db: &WorkerDatabase) -> sqlx::Result<Batch> {
    // Release the claim slot before waiting for any of the finishers, even
    // when a single connection serves both phases.
    let claim = sqlx::query_as("SELECT * FROM relay_hosted.claim_text_recovery()");
    let leases: Vec<(Uuid, Uuid)> = db.limited(claim.fetch_all(&db.pool)).await?;
    let parallel = crate::db::shared_parallelism(&db.pool);
    let mut results = stream::iter(leases)
        .map(|(id, version)| db.limited(recover(&db.pool, id, version)))
        .buffer_unordered(parallel);
    let mut batch = Batch::default();
    let mut failure = None;
    while let Some(result) = results.next().await {
        match result {
            Ok(Outcome::Processed) => {
                db.recovery.processed.fetch_add(1, Relaxed);
                batch.processed += 1;
            }
            Ok(Outcome::Deferred) => {
                db.recovery.retries.fetch_add(1, Relaxed);
                batch.deferred += 1;
            }
            Ok(Outcome::Stale) => {}
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    failure.map_or(Ok(batch), Err)
}

pub(crate) async fn cleanup(db: &WorkerDatabase) -> sqlx::Result<()> {
    let mut first_error = None;
    for purge in [
        "SELECT relay_hosted.purge_gemini_cached_contents()",
        "SELECT relay_hosted.purge_gemini_continuations()",
        "SELECT relay_hosted.purge_message_threads()",
        "SELECT relay_hosted.purge_text_route_hints()",
    ] {
        if let Err(error) = db.limited(sqlx::query(purge).execute(&db.pool)).await {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// The manual command performs one pass, including best-effort cache maintenance.
pub async fn reconcile_due(pool: &PgPool) -> sqlx::Result<usize> {
    let db = WorkerDatabase::new(pool.clone());
    let batch = batch(&db).await?;
    if cleanup(&db).await.is_err() {
        eprintln!("relay-hosted: request cache cleanup unavailable");
    }
    batch.result()
}

impl Batch {
    pub(crate) fn result(self) -> sqlx::Result<usize> {
        if self.deferred > 0 {
            return Err(sqlx::Error::Protocol("request recovery deferred".into()));
        }
        Ok(self.processed)
    }
}
