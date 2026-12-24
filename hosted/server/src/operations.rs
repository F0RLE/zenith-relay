use crate::{db, inference};
use sqlx::PgPool;
use std::{fmt, future::Future, sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Default)]
struct FailureStreak {
    active: bool,
}

impl FailureStreak {
    fn record(&mut self, failed: bool, message: fmt::Arguments<'_>) {
        if failed && !self.active {
            eprintln!("relay-hosted: {message}");
        }
        self.active = failed;
    }

    async fn cleanup<T>(
        &mut self,
        name: &str,
        work: impl Future<Output = sqlx::Result<T>>,
    ) -> bool {
        let success = work.await.is_ok();
        self.record(!success, format_args!("{name} cleanup unavailable"));
        success
    }

    async fn observe<T>(&mut self, write: impl Future<Output = sqlx::Result<T>>) {
        let result = tokio::time::timeout(Duration::from_millis(250), write).await;
        self.record(
            !matches!(result, Ok(Ok(_))),
            format_args!("background job observations unavailable"),
        );
    }
}

pub struct Reconciliation {
    sink: FailureStreak,
    db: Arc<inference::WorkerDatabase>,
}

impl Reconciliation {
    pub fn new(pool: &PgPool) -> Self {
        Self {
            sink: FailureStreak::default(),
            db: Arc::new(inference::WorkerDatabase::new(pool.clone())),
        }
    }

    pub fn database(&self) -> Arc<inference::WorkerDatabase> {
        self.db.clone()
    }

    pub async fn run(&mut self) -> Result<usize, sqlx::Error> {
        self.pass().await?.result()
    }

    async fn pass(&mut self) -> sqlx::Result<inference::recovery::Batch> {
        let result = inference::recovery::batch(&self.db).await;
        let observation = sqlx::query("SELECT relay_hosted.observe_reconciliation($1,$2)")
            .bind(result.as_ref().is_ok_and(|batch| batch.deferred == 0))
            .bind(self.sink.active)
            .execute(&self.db.pool);
        self.sink.observe(self.db.limited(observation)).await;
        result
    }
}

pub async fn reconcile_continuously(
    origin: &str,
    mut reconciliation: Reconciliation,
) -> Result<(), &'static str> {
    let database = reconciliation.database();
    tokio::select! {
        result = recover_requests(origin, &mut reconciliation) => result,
        result = cleanup_requests(&database, origin) => result,
    }
}

async fn recover_requests(
    origin: &str,
    reconciliation: &mut Reconciliation,
) -> Result<(), &'static str> {
    let mut failures = FailureStreak::default();
    loop {
        let (missed, progressed) = match reconciliation.db.check_installation(origin).await {
            Ok(()) => match reconciliation.pass().await {
                Ok(batch) => (batch.deferred > 0, batch.processed + batch.deferred > 0),
                Err(_) => (true, false),
            },
            Err(db::InstallationError::Unavailable) => (true, false),
            Err(error) => return Err(error.message()),
        };
        failures.record(
            missed,
            format_args!("request reconciliation unavailable; will retry"),
        );
        if !progressed {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

async fn cleanup_requests(
    db: &inference::WorkerDatabase,
    origin: &str,
) -> Result<(), &'static str> {
    let mut failures = FailureStreak::default();
    loop {
        match db.check_installation(origin).await {
            Ok(()) => {
                failures
                    .cleanup("request cache", inference::recovery::cleanup(db))
                    .await;
            }
            Err(db::InstallationError::Unavailable) => {}
            Err(error) => return Err(error.message()),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub async fn run_slot_jobs(pool: &PgPool, origin: &str) -> ! {
    let mut failures = FailureStreak::default();
    loop {
        match db::ControlLease::try_acquire(pool).await {
            Ok(lease) => {
                failures.active = false;
                if let Some(mut lease) = lease {
                    eprintln!("relay-hosted: control jobs lease acquired");
                    eprintln!(
                        "relay-hosted: {}",
                        run_control_jobs(pool, origin, &mut lease).await
                    );
                }
            }
            Err(reason) => failures.record(true, format_args!("{reason}; will retry")),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub async fn run_control_jobs(
    pool: &PgPool,
    origin: &str,
    lease: &mut db::ControlLease,
) -> &'static str {
    tokio::select! {
        reason = lease.wait_lost() => reason,
        never = prune_projections(pool) => match never {},
        never = project_usage_periods(pool) => match never {},
        never = activate_publications(pool, origin) => match never {},
    }
}

async fn project_usage_periods(pool: &PgPool) -> ! {
    let mut failures = FailureStreak::default();
    loop {
        // Commit staging before reading history. A stalled rebuild must not
        // keep a lock on the marker written by the next financial transaction.
        let result =
            sqlx::query_scalar::<_, Option<bool>>("SELECT relay_hosted.maintain_usage_periods()")
                .fetch_one(pool)
                .await;
        failures.record(
            !matches!(result, Ok(Some(_))),
            format_args!("usage projection deferred; will retry"),
        );
        let delay = match result {
            Ok(Some(true)) => Duration::from_millis(5),
            Ok(None) => Duration::from_millis(100),
            Ok(Some(false)) | Err(_) => Duration::from_secs(2),
        };
        tokio::time::sleep(delay).await;
    }
}

pub async fn activate_publications(pool: &PgPool, origin: &str) -> ! {
    let mut failures = FailureStreak::default();
    loop {
        let next =
            match sqlx::query_scalar::<_, Uuid>("SELECT relay_hosted.due_model_publications($1)")
                .bind(origin)
                .fetch_all(pool)
                .await
            {
                Ok(jobs) => {
                    let mut missed = false;
                    for id in jobs {
                        let result = sqlx::query_scalar::<_, String>(
                            "SELECT relay_hosted.apply_model_publication($1,$2)",
                        )
                        .bind(origin)
                        .bind(id)
                        .fetch_one(pool)
                        .await;
                        missed |= !matches!(
                            result.as_deref(),
                            Ok("applied" | "cancelled" | "superseded" | "early" | "inactive")
                        );
                    }
                    missed
                }
                Err(_) => true,
            };
        failures.record(
            next,
            format_args!("scheduled model publication unavailable"),
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[derive(Default)]
pub struct ProjectionCleanup {
    sink: FailureStreak,
    reports: FailureStreak,
    notices: FailureStreak,
    quotes: FailureStreak,
    resumes: FailureStreak,
    diagnostics: FailureStreak,
    completions: FailureStreak,
    observations: FailureStreak,
    intakes: FailureStreak,
}

impl ProjectionCleanup {
    pub async fn run(&mut self, pool: &PgPool) {
        let (reports, notices, quotes, resumes, diagnostics, ..) = tokio::join!(
            self.reports.cleanup(
                "usage report",
                sqlx::query("SELECT relay_hosted.prune_usage_reports()").execute(pool),
            ),
            self.notices.cleanup(
                "notification",
                sqlx::query("SELECT relay_hosted.prune_service_notices()").execute(pool),
            ),
            self.quotes.cleanup(
                "checkout quote",
                sqlx::query("SELECT relay_hosted.prune_checkout_quotes()").execute(pool),
            ),
            self.resumes.cleanup(
                "checkout resume",
                sqlx::query("SELECT relay_hosted.prune_checkout_resume_checks()").execute(pool),
            ),
            self.diagnostics
                .cleanup("request diagnostics", prune_diagnostics(pool)),
            self.completions.cleanup(
                "model status timing",
                sqlx::query("SELECT relay_hosted.prune_model_status_completions()").execute(pool),
            ),
            self.observations.cleanup(
                "model availability",
                sqlx::query("SELECT relay_hosted.prune_model_status_observations()").execute(pool),
            ),
            self.intakes.cleanup(
                "source intake",
                sqlx::query("SELECT relay_hosted.prune_web_source_intakes()").execute(pool),
            ),
        );
        let observation =
            sqlx::query("SELECT relay_hosted.observe_projection_cleanup($1,$2,$3,$4,$5,$6)")
                .bind(reports)
                .bind(notices)
                .bind(quotes)
                .bind(resumes)
                .bind(diagnostics)
                .bind(self.sink.active);
        self.sink.observe(observation.execute(pool)).await;
    }
}

async fn prune_projections(pool: &PgPool) -> ! {
    let mut cleanup = ProjectionCleanup::default();
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        cleanup.run(pool).await;
    }
}

async fn prune_diagnostics(pool: &PgPool) -> Result<(), sqlx::Error> {
    let (normal, sweep, events) = tokio::join!(
        sqlx::query("SELECT relay_hosted.prune_request_diagnostics()").execute(pool),
        sqlx::query("SELECT relay_hosted.sweep_diagnostic_capture()").execute(pool),
        sqlx::query("SELECT relay_hosted.prune_capture_events()").execute(pool),
    );
    // Disarm commits independently, even when the closure audit cannot be written.
    let audit = sqlx::query("SELECT relay_hosted.prune_diagnostic_captures()")
        .execute(pool)
        .await;
    normal.and(sweep).and(events).and(audit).map(|_| ())
}
