//! Roll back each dispatch decision. The observer sees only the worker under
//! test; setup, metrics and the independent lock sampler never share its wire.
use super::*;
use sqlx::{PgConnection, Row, postgres::PgRow};
use std::collections::BTreeSet;

mod shape;
mod windows;

const TRIALS: usize = 5;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Route {
    item: Uuid,
    source: Uuid,
    physical: Option<Uuid>,
    cost: i64,
}

struct Case<'a> {
    phase: &'static str,
    space: Uuid,
    hold: &'a Held,
    routes: &'a [Route],
    target: Route,
    streaming: bool,
    cold: bool,
    waiting: bool,
    verdict: &'static str,
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn same_catalog_one_and_one_thousand_sources() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (f, _, _) = server_dispatch_cases::scale_install(
        Cluster::with_statement_metrics(),
        socket.local_addr().unwrap().port(),
    )
    .await;
    enable_metrics(&f).await;
    let rows: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT item,source_id,resource_id FROM relay_hosted.current_text_routes
         WHERE scope_id=$1 AND account AND admitted AND model='scale-1' ORDER BY item",
    )
    .bind(f.scope)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    let routes: Vec<_> = rows
        .into_iter()
        .map(|(item, source, physical)| Route {
            item,
            source,
            physical: Some(physical),
            cost: 0,
        })
        .collect();
    assert_eq!(routes.len(), 1000);
    let accounts: BTreeSet<_> = routes.iter().map(|r| r.physical).collect();
    assert_eq!(accounts.len(), 1000);
    let target = routes[0];
    let offer = publish(&f.admin, target.item, 1, None).await;
    let mut probe = Probe::new(&f).await;
    for (size, entries) in [(1, 3), (1000, 5)] {
        let changed = sqlx::query(
            "UPDATE relay_hosted.text_model_rules SET admitted=$1
             WHERE scope_id=$2 AND model='scale-1' AND id<>$3 AND admitted<>$1",
        )
        .bind(size == 1000)
        .bind(f.scope)
        .bind(target.item)
        .execute(&f.admin)
        .await
        .unwrap();
        assert_eq!(changed.rows_affected(), 999);
        let hold = Held::reserve_model(&f, f.key, &f.bearer, "scale-1").await;
        assert_eq!(hold.offer, offer);
        let mut case = Case {
            phase: "evicted",
            space: f.space,
            hold: &hold,
            routes: &routes[..size],
            target,
            streaming: false,
            cold: true,
            waiting: false,
            verdict: "claimed",
        };
        let cold = probe.measure(&f, &case).await;
        case.phase = "warm";
        case.cold = false;
        let warm = probe.measure(&f, &case).await;
        assert!(cold == warm, "cache changed a candidate field or order");
        case.phase = "unrelated_window";
        windows::unrelated(&f, &mut probe, &case, &warm).await;
        assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
        payment::assert_wallet(&f.admin, f.space, CREDIT, entries).await;
        shape::measure(&f.admin, "accounts", &warm).await;
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn two_free_sources_with_and_without_live_waiters() {
    let f = measured_fixture(1000).await;
    let holds = contention::reservations(&f).await;
    let routes = [(&f.a, 2300), (&f.b, 1600)].map(|(s, cost)| Route {
        item: s.item,
        source: s.id,
        physical: None,
        cost,
    });
    let mut probe = Probe::new(&f).await;
    let mut free = None;
    for (phase, index, verdict) in [
        ("uncontested", 0, "claimed"),
        ("oldest", 0, "claimed"),
        ("newest", holds.len() - 1, "busy"),
    ] {
        let (space, hold) = &holds[index];
        let case = Case {
            phase,
            space: *space,
            hold,
            routes: &routes,
            target: routes[1],
            streaming: true,
            cold: false,
            waiting: phase != "uncontested",
            verdict,
        };
        let items = probe.measure(&f, &case).await;
        if !case.waiting {
            free = Some(items);
        }
    }
    contention::release(&f, holds).await;
    shape::measure(&f.admin, "api", &free.unwrap()).await;
}

struct Probe {
    conn: PgConnection,
    pid: i32,
    meter: Observer,
}

async fn quote(
    conn: &mut PgConnection,
    origin: &str,
    hold: &Held,
    streaming: bool,
    affinity: Option<&[u8]>,
) -> PgRow {
    sqlx::query(
        "SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5,$7::bytea),
                CASE WHEN $6 THEN relay_hosted.text_stream_window($2,$3,$4,$5) END",
    )
    .bind(origin)
    .bind(hold.id)
    .bind(hold.attempt)
    .bind(hold.key)
    .bind(SEAL)
    .bind(streaming)
    .bind(affinity)
    .fetch_one(conn)
    .await
    .unwrap()
}

impl Probe {
    async fn new(f: &Fixture) -> Self {
        let meter = Observer::start(&f._cluster).await;
        let options = f.admin.connect_options().as_ref().clone().port(meter.port);
        let mut conn = PgConnection::connect_with(&options).await.unwrap();
        let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        Self { conn, pid, meter }
    }

    async fn measure(&mut self, f: &Fixture, case: &Case<'_>) -> Value {
        // Prepare on the same session. "Evicted" refers only to membership,
        // not SQL plans, filesystem cache or PostgreSQL shared buffers.
        let (reference, _, _) = self.trial(f, case, false).await;
        let before = counters(&f.admin).await;
        let mut received = 0;
        let mut bounds = vec![];
        for _ in 0..TRIALS {
            let (items, bytes, observation) = self.trial(f, case, true).await;
            assert!(items == reference, "unstable candidate projection");
            received += bytes;
            if let Some(interval) = observation {
                bounds.push(interval);
            }
        }
        assert!(!bounds.is_empty(), "source lock was never observed");
        let after = counters(&f.admin).await;
        let phase = case.phase;
        let size = case.routes.len();
        let (lower, upper) = bounds.iter().copied().unzip();
        println!(
            "selection phase={phase} size={size} trials={TRIALS} quote_bytes={received} \
             source_lock_observed={} median_bounds_us={}:{}",
            bounds.len(),
            routing_histograms::percentiles(lower)[0],
            routing_histograms::percentiles(upper)[0],
        );
        for ((name, calls, hits, reads, ms), (prev, n, h, r, t)) in after.into_iter().zip(before) {
            assert_eq!(name, prev);
            assert_eq!(calls - n, TRIALS as i64);
            assert!(hits >= h && reads >= r && ms >= t);
            println!(
                "selection phase={phase} size={size} step={name} calls={TRIALS} exchanges={TRIALS} \
                 shared_hits={} shared_reads={} exec_ms={:.3}",
                hits - h,
                reads - r,
                ms - t
            );
        }
        reference
    }

    async fn trial(
        &mut self,
        f: &Fixture,
        case: &Case<'_>,
        prepared: bool,
    ) -> (Value, usize, Bounds) {
        let mut tx = self.conn.begin().await.unwrap();
        let mut sampler = f.admin.acquire().await.unwrap();
        let hold = case.hold;
        if case.waiting {
            contention::mark_waiting(&mut *tx).await;
        }
        if case.cold {
            let evicted = sqlx::query(
                "DELETE FROM relay_hosted.text_supply_cache WHERE offer_id=$1 AND NOT streaming",
            )
            .bind(hold.offer)
            .execute(&mut *tx)
            .await
            .unwrap();
            assert_eq!(evicted.rows_affected(), 1);
        }
        if !case.streaming {
            let members: Option<i32> = sqlx::query_scalar(
                "SELECT cardinality(s.items) FROM relay_hosted.text_requests r
                 JOIN relay_hosted.text_supply_sets s ON s.id=r.supply_set_id
                 WHERE r.id=$1 AND s.id=(relay_hosted.current_text_supply_ref(r.offer_id,false)).snapshot",
            )
            .bind(hold.id)
            .fetch_optional(&mut *tx)
            .await
            .unwrap();
            assert_eq!(members, (!case.cold).then_some(case.routes.len() as i32));
        }
        sqlx::raw_sql("SET LOCAL search_path=pg_catalog; SET LOCAL ROLE route_worker")
            .execute(&mut *tx)
            .await
            .unwrap();
        let before = self.meter.snapshot();
        let row = quote(&mut tx, &f.origin, hold, case.streaming, None).await;
        let quoted = self.meter.snapshot();
        let Route { item, source, .. } = case.target;
        let (verdict, claimed, bounds) = observe_lock(&mut sampler, self.pid, source, async {
            let verdict = hold.claim_on(&mut *tx, case.space, source, item, 1).await;
            let claimed = self.meter.snapshot();
            tx.rollback().await.unwrap();
            (verdict, claimed)
        })
        .await;
        assert_eq!(verdict, case.verdict);
        assert_eq!(
            (before[1], claimed[1], self.meter.resets.load(Relaxed)),
            (1, 1, 0)
        );
        if prepared {
            assert_eq!((quoted[0] - before[0], claimed[0] - quoted[0]), (1, 1));
        }
        let mut data: Value = row.get(0);
        assert_eq!(row.get::<Option<i64>, _>(1).is_some(), case.streaming);
        let items = data["items"].take();
        let list = items.as_array().unwrap();
        assert_eq!(list.len(), case.routes.len());
        let actual: BTreeSet<_> = list
            .iter()
            .map(|v| {
                assert_eq!(v["rate_revision"], 1);
                assert_eq!(v["busy"], false);
                assert_eq!(v["model"], hold.model);
                Route {
                    item: v["item"].as_str().unwrap().parse().unwrap(),
                    source: v["source"].as_str().unwrap().parse().unwrap(),
                    physical: v["account"]["physical"]
                        .as_str()
                        .map(|s| s.parse().unwrap()),
                    cost: v["cost"].as_i64().unwrap(),
                }
            })
            .collect();
        assert!(
            actual == case.routes.iter().copied().collect(),
            "wrong routes"
        );
        (items, quoted[3] - before[3], bounds)
    }
}

async fn counters(db: &PgPool) -> Vec<(String, i64, i64, i64, f64)> {
    let rows = sqlx::query_as(
        "SELECT phase,calls,hits,reads,ms FROM metrics.phase_totals
         WHERE phase IN ('worker.quote','worker.claim') ORDER BY phase",
    )
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    rows
}

type Bounds = Option<(u128, u128)>;

// The acquisition is inside the function, not at query start. Bound the
// interval conservatively from observed possession and the last prior miss.
// Never delay ROLLBACK to make the lock visible, or count a miss as zero.
async fn observe_lock(
    db: &mut PgConnection,
    pid: i32,
    source: Uuid,
    claim: impl Future<Output = (String, [usize; 4])>,
) -> (String, [usize; 4], Bounds) {
    let held = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE pid=$1 AND granted
             AND locktype='advisory' AND objsubid=1
             AND ((classid::bigint<<32) | objid::bigint)=hashtextextended('text-source:'||$2::uuid::text,0))",
        )
        .bind(pid)
        .bind(source)
    };
    let mut prior = Instant::now();
    assert!(!held().fetch_one(&mut *db).await.unwrap());
    let done = AtomicBool::new(false);
    let mut first = None;
    let mut last = prior;
    let ((result, end), ()) = tokio::join!(
        async {
            let result = claim.await;
            done.store(true, Relaxed);
            (result, Instant::now())
        },
        async {
            while !done.load(Relaxed) {
                let start = Instant::now();
                if held().fetch_one(&mut *db).await.unwrap() {
                    first.get_or_insert_with(Instant::now);
                    last = start;
                } else if first.is_none() {
                    prior = start;
                }
            }
        }
    );
    let bounds = first.map(|seen| {
        (
            last.saturating_duration_since(seen).as_micros(),
            end.duration_since(prior).as_micros(),
        )
    });
    (result.0, result.1, bounds)
}
