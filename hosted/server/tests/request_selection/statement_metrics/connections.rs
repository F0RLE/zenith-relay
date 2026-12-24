//! Sample only fixture roles. A wait spanning several ticks is one observation.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) struct Phases(BTreeMap<String, (i64, f64)>);

impl Phases {
    pub(super) fn calls(&self, phase: &str) -> i64 {
        self.0.get(phase).map_or(0, |&(n, _)| n)
    }

    pub(super) async fn read(db: &PgPool) -> Self {
        let rows: Vec<(String, i64, f64)> =
            sqlx::query_as("SELECT phase,calls,ms FROM metrics.phase_totals")
                .fetch_all(db)
                .await
                .unwrap();
        Self(rows.into_iter().map(|(k, n, ms)| (k, (n, ms))).collect())
    }

    pub(super) async fn finish(self, db: &PgPool) -> BTreeMap<String, i64> {
        let mut counts = BTreeMap::new();
        let mut totals = Self::read(db).await.0;
        for (phase, (calls, elapsed)) in self.0 {
            let (n, ms) = totals.get_mut(&phase).expect("SQL phase was evicted");
            *n -= calls;
            *ms -= elapsed;
            assert!(*n >= 0, "SQL counters reset for {phase}");
        }
        for (phase, (calls, ms)) in totals {
            if calls > 0 {
                println!("sql_phase={phase} commands={calls} total_ms={ms:.3}");
                counts.insert(phase, calls);
            }
        }
        counts
    }
}

#[derive(Default)]
struct Wait {
    age_us: i64,
    paths: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct Connections {
    pub(super) samples: u64,
    waiting: u64,
    peak_open: i64,
    peak_active: i64,
    peak_blocked: i64,
    waits: HashMap<(i32, i64), Wait>,
}

impl Connections {
    async fn observe_waits(&mut self, db: &PgPool, expected: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                self.sample(db).await;
                if self.waits.len() >= expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {expected} waits: {self}"));
    }

    async fn sample(&mut self, db: &PgPool) {
        let (open, active, blocked): (i64, i64, Vec<i32>) = sqlx::query_as(
            "SELECT count(*),count(*) FILTER (WHERE state='active'),
                coalesce(array_agg(pid) FILTER (WHERE wait_event_type='Lock'),'{}')
             FROM pg_stat_activity WHERE usename IN ('route_worker','route_vault','report_reader')",
        )
        .fetch_one(db)
        .await
        .unwrap();
        self.samples += 1;
        self.peak_open = self.peak_open.max(open);
        self.peak_active = self.peak_active.max(active);
        if blocked.is_empty() {
            return;
        }
        self.waiting += 1;
        self.peak_blocked = self.peak_blocked.max(blocked.len() as i64);
        // Avoid scanning the lock manager at every tick. A lock can be
        // granted between observations; missing data is not a zero wait.
        let waits: Vec<(i32, i64, i64, String)> = sqlx::query_as(
            "WITH actors AS MATERIALIZED (
                 SELECT pid,metrics.phase(usename,CASE WHEN state='active' THEN query END) AS phase
                 FROM pg_stat_activity WHERE usename IN ('route_worker','route_vault','report_reader')
             )
             SELECT l.pid,(extract(epoch FROM l.waitstart)*1e6)::bigint,
                    (extract(epoch FROM (statement_timestamp()-l.waitstart))*1e6)::bigint,
                    w.phase || '<-' || coalesce(b.phase,'unknown') || '/' || l.locktype
             FROM pg_locks l JOIN actors w ON w.pid=l.pid
             LEFT JOIN LATERAL unnest(pg_blocking_pids(l.pid)) blocker(id) ON true
             LEFT JOIN actors b ON b.pid=blocker.id
             WHERE NOT l.granted AND l.pid=ANY($1) AND l.waitstart<=statement_timestamp()",
        )
        .bind(&blocked)
        .fetch_all(db)
        .await
        .unwrap();
        for (pid, start, elapsed, path) in waits {
            let observed = self.waits.entry((pid, start)).or_default();
            observed.age_us = observed.age_us.max(elapsed);
            observed.paths.insert(path);
        }
    }
}

impl std::fmt::Display for Connections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "lock_wait_samples={}/{} sql_peak_open={} sql_peak_active={} sql_peak_blocked={} observed_lock_waits={}",
            self.waiting,
            self.samples,
            self.peak_open,
            self.peak_active,
            self.peak_blocked,
            self.waits.len()
        )?;
        if !self.waits.is_empty() {
            let mut paths = BTreeMap::new();
            for path in self.waits.values().flat_map(|w| &w.paths) {
                *paths.entry(path).or_insert(0usize) += 1;
            }
            write!(
                f,
                " lock_age_p50_p95_p99_us={:?} lock_paths={paths:?}",
                routing_histograms::percentiles(self.waits.values().map(|w| w.age_us).collect())
            )?;
        }
        Ok(())
    }
}

pub(super) async fn sample_waits(
    db: &PgPool,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) -> Connections {
    let mut timer = tokio::time::interval(Duration::from_millis(10));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut load = Connections::default();
    loop {
        tokio::select! {
            _ = &mut stop => return load,
            _ = timer.tick() => load.sample(db).await,
        }
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn consecutive_samples_of_one_blocked_worker_keep_one_wait() {
    let f = measured_fixture(1000).await;
    let mut load = Connections::default();
    load.sample(&f.admin).await;
    assert!(!load.to_string().contains("lock_age_"));
    let mut vault = sqlx::PgConnection::connect(&f._cluster.dsn("route_vault"))
        .await
        .unwrap();
    let mut owner = vault.begin().await.unwrap();
    let lock = "SELECT pg_advisory_xact_lock(917, 3)";
    sqlx::query(lock).execute(&mut *owner).await.unwrap();
    let pending = sqlx::query(lock).execute(&f.worker);
    tokio::pin!(pending);
    let observe = async {
        load.observe_waits(&f.admin, 1).await;
        let first = load.waits.values().next().unwrap().age_us;
        load.sample(&f.admin).await;
        assert_eq!(load.waits.len(), 1);
        assert!(load.waits.values().next().unwrap().age_us > first);
    };
    tokio::select! {
        result = &mut pending => panic!("worker did not wait: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(2), observe) => result.unwrap(),
    }
    owner.rollback().await.unwrap();
    pending.await.unwrap();
    let samples = load.waiting;
    load.sample(&f.admin).await;
    assert!(samples >= 2);
    assert_eq!(load.waiting, samples);
    assert_eq!(load.peak_blocked, 1);
    assert!(load.to_string().contains("lock_age_p50_p95_p99_us="));
    assert!(
        load.to_string()
            .contains("\"worker.other<-vault.inactive/advisory\": 1")
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn sampler_identifies_report_registration_ahead_of_a_settlement() {
    let f = measured_fixture(1000).await;
    let (reader, _) = usage_report_cases::export_readers(&f, false).await;
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(hold.claim(&f, f.b.id, f.b.item, 1).await);
    let attempt = hold.attempt();
    assert!(
        attempt
            .capture(&f.worker, "completed", [Some(500), Some(0), Some(100)])
            .await
    );

    // Keep a shared lock on the workspace, queue the exclusive snapshot
    // registration, then let settlement request a shared lock behind it.
    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1::text,29029))")
        .bind(f.space.to_string())
        .execute(&mut *barrier)
        .await
        .unwrap();
    let mut load = Connections::default();
    let report = tokio::spawn(async move { reader.start(24).await });
    load.observe_waits(&f.admin, 1).await;
    let settlement = attempt.reconcile(&f.worker, "deadline");
    tokio::pin!(settlement);
    tokio::select! {
        result = &mut settlement => panic!("settlement did not wait: {result}"),
        () = load.observe_waits(&f.admin, 2) => {}
    }
    barrier.rollback().await.unwrap();
    assert!(report.await.unwrap()["report_id"].is_string());
    assert_eq!(settlement.await, "settled");
    assert_eq!(load.peak_blocked, 2);
    for path in [
        "report.open<-unknown/advisory",
        "worker.settle<-report.open/advisory",
    ] {
        assert!(
            load.waits.values().any(|w| w.paths.contains(path)),
            "{load}"
        );
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2000, 3).await;
}
