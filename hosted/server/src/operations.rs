use crate::{db, inference};
use sqlx::{PgPool, Postgres, postgres::PgArguments, query::Query};
use std::{fmt, future::Future, time::Duration};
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
}

#[derive(Default)]
struct Sink(FailureStreak);

impl Sink {
    async fn record(&mut self, pool: &PgPool, query: Query<'_, Postgres, PgArguments>) {
        let result = tokio::time::timeout(
            Duration::from_millis(250),
            query.bind(self.0.active).execute(pool),
        )
        .await;
        self.0.record(
            !matches!(result, Ok(Ok(_))),
            format_args!("background job observations unavailable"),
        );
    }
}

#[derive(Default)]
pub struct Reconciliation(Sink);

impl Reconciliation {
    pub async fn run(&mut self, pool: &PgPool) -> Result<usize, sqlx::Error> {
        let result = inference::reconcile_due(pool).await;
        let observation =
            sqlx::query("SELECT relay_hosted.observe_reconciliation($1,$2)").bind(result.is_ok());
        self.0.record(pool, observation).await;
        result
    }
}

pub async fn reconcile_continuously(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    let mut reconciliation = Reconciliation::default();
    let mut failures = FailureStreak::default();
    loop {
        let missed = match db::check_installation(pool, origin).await {
            Ok(()) => reconciliation.run(pool).await.is_err(),
            Err(db::InstallationError::Unavailable) => true,
            Err(error) => return Err(error.message()),
        };
        failures.record(
            missed,
            format_args!("request reconciliation unavailable; will retry"),
        );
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
        never = activate_publications(pool, origin) => match never {},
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
    sink: Sink,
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
                .bind(diagnostics);
        self.sink.record(pool, observation).await;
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
