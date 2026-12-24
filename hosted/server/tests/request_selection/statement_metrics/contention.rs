//! Isolate dispatch SQL from HTTP scheduling, pool checkout and supplier latency.
use super::*;

const WAITERS: usize = 24;

pub(super) async fn reservations(f: &Fixture) -> Vec<(Uuid, Held)> {
    let q = text_stream_fixture::qualifier(f).await;
    for source in [&f.a, &f.b] {
        text_stream_fixture::qualify(f, &q, source).await;
    }
    let mut holds = vec![];
    for n in 0..WAITERS {
        let (space, key, bearer) =
            workspace_dispatch_cases::fund_workspace_with_key(f, &format!("waiting-{n}")).await;
        let hold = Held::reserve_http(
            &f.worker,
            &f.admin,
            &f.origin,
            (key, &bearer),
            MODEL,
            space,
            true,
        )
        .await;
        holds.push((space, hold));
    }
    // No prior dispatches: order is by enqueue time, then workspace on a tie.
    let order: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM relay_hosted.text_requests WHERE execution='reserved'
         ORDER BY started_at, workspace_id",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(order.len(), WAITERS);
    holds.sort_by_key(|(_, h)| order.iter().position(|id| *id == h.id).unwrap());
    holds
}

pub(super) async fn mark_waiting<'e>(db: impl PgExecutor<'e>) {
    let live = sqlx::query(
        "UPDATE relay_hosted.text_requests
         SET dispatch_wait_until=least(claim_by,statement_timestamp()+interval '1 second')
         WHERE execution='reserved' AND claim_by>statement_timestamp()",
    )
    .execute(db)
    .await
    .unwrap();
    assert_eq!(live.rows_affected(), WAITERS as u64);
}

pub(super) async fn release(f: &Fixture, holds: Vec<(Uuid, Held)>) {
    assert_eq!(f.sends(), (1, 1));
    for (space, hold) in holds {
        assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
        payment::assert_wallet(&f.admin, space, CREDIT, 3).await;
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn two_free_sources_with_live_waiters() {
    let f = measured_fixture(1000).await;
    let holds = reservations(&f).await;
    for (phase, index) in [("uncontested", 0), ("oldest", 0), ("newest", WAITERS - 1)] {
        let (space, hold) = &holds[index];
        for mode in ["auto", "deployed"] {
            profile(&f, phase, *space, hold, mode).await;
        }
    }
    release(&f, holds).await;
}

// The fixture normally tracks only top-level statements. Enable nested
// planning counters just inside each trial; read no SQL or parameters.
async fn plans(conn: &mut sqlx::PgConnection) -> (i64, f64) {
    let (plans, ms, evicted): (i64, f64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(plans),0)::bigint,coalesce(sum(total_plan_time),0),
                (SELECT dealloc FROM metrics.pg_stat_statements_info)
         FROM metrics.pg_stat_statements(false) WHERE NOT toplevel",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    assert_eq!(evicted, 0, "incomplete planning counters");
    (plans, ms)
}

async fn profile(f: &Fixture, phase: &str, space: Uuid, hold: &Held, mode: &str) {
    let mut conn = f.admin.acquire().await.unwrap();
    conn.close_on_drop();
    let mut tx = conn.begin().await.unwrap();
    // Remove only the dispatch overrides in the rollback-only control.
    // Use a new backend per arm so prepared statements cannot cross over.
    if mode == "auto" {
        sqlx::raw_sql(
            "ALTER FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)
                RESET plan_cache_mode;
             ALTER FUNCTION relay_hosted.claim_bound_text_candidate
                RESET plan_cache_mode;
             ALTER FUNCTION relay_hosted.text_compatible_supply(
                uuid,text,integer,integer,integer,integer,integer,boolean,text,uuid)
                RESET plan_cache_mode",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    let overrides: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace
            AND proname IN ('request_text_candidates','claim_bound_text_candidate','text_compatible_supply')
            AND 'plan_cache_mode=force_generic_plan'=ANY(proconfig)",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(overrides, if mode == "auto" { 0 } else { 3 });
    let mut samples = Vec::new();
    let mut before = plans(&mut tx).await;
    // Repeat under savepoints on one connection to measure plan reuse. All
    // synthetic heartbeats and claims are rolled back; no send can follow.
    for n in 1..=11 {
        let mut trial = tx.begin().await.unwrap();
        if phase != "uncontested" {
            mark_waiting(&mut *trial).await;
        }
        sqlx::raw_sql(
            "SET LOCAL track_functions='all'; SET LOCAL search_path=pg_catalog;
             SET LOCAL pg_stat_statements.track='all'; SET LOCAL pg_stat_statements.track_planning=on;
             SET LOCAL ROLE route_worker",
        )
        .execute(&mut *trial)
        .await
        .unwrap();
        let start = Instant::now();
        let routes = hold.quotes(&mut *trial).await;
        let quote = start.elapsed().as_micros();
        assert_eq!(routes.len(), 2);
        assert!(routes.contains(&(f.a.item, 1, 2300)));
        assert!(routes.contains(&(f.b.item, 1, 1600)));
        let start = Instant::now();
        let verdict = hold.claim_on(&mut *trial, space, f.b.id, f.b.item, 1).await;
        samples.push((quote, start.elapsed().as_micros()));
        assert_eq!(verdict, if phase == "newest" { "busy" } else { "claimed" });
        trial.rollback().await.unwrap();
        if matches!(n, 1 | 6 | 11) {
            let after = plans(&mut tx).await;
            let count = if n == 1 { 1 } else { 5 };
            let elapsed: u128 = samples[n - count..].iter().map(|(q, c)| q + c).sum();
            println!(
                "planning phase={phase} plan_cache={mode} trials={}-{} quote_claim_us={elapsed} nested_plans={} nested_plan_ms={:.3}",
                n - count + 1,
                n,
                after.0 - before.0,
                after.1 - before.1
            );
            if n == 1 {
                assert!(after.0 > before.0, "missing cold planning counters");
            }
            before = after;
        }
    }
    let functions = function_timings(&mut tx).await;
    let setting: String = sqlx::query_scalar("SHOW plan_cache_mode")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(setting, "auto");
    tx.rollback().await.unwrap();
    let cold = samples.remove(0);
    let (quotes, claims) = samples.into_iter().unzip();
    println!(
        "contention mode=sql_fixture phase={phase} plan_cache={mode} cold_quote_claim_us={cold:?} warm_quote_us={:?} warm_claim_us={:?}",
        routing_histograms::percentiles(quotes),
        routing_histograms::percentiles(claims)
    );
    assert!(functions.iter().any(|r| r.0 == "text_dispatch_preceded"));
    if phase == "oldest" {
        // One rank per competing workspace, plus the claimant once per
        // comparison statement, not once again for every competing row.
        let calls = functions
            .iter()
            .find(|r| r.0 == "text_dispatch_rank")
            .expect("missing rank counters")
            .1;
        assert!((1..=11 * WAITERS as i64).contains(&calls), "{calls} ranks");
    }
    for (index, (name, calls, total, own)) in functions.into_iter().enumerate() {
        if index >= 10 && name != "text_dispatch_rank" {
            continue;
        }
        println!(
            "{phase} {name} plan_cache={mode} calls={calls} total_ms={total:.3} self_ms={own:.3}"
        );
    }
}
