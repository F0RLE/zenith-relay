use super::*;
use sqlx::Connection;
use std::time::Instant;

mod binding;
mod connections;
mod contention;
mod diagnostics;
mod exchanges;
mod mixed;
mod occupancy;
mod storage;

pub(super) use binding::Reads;
use connections::sample_waits;
pub(crate) use mixed::routes;

const WARMUP: usize = 16;
const SAMPLE: usize = 256;

async fn function_timings(db: &mut sqlx::PgConnection) -> Vec<(String, i64, f64, f64)> {
    sqlx::query_as(
        "SELECT funcname::text,calls,total_time,self_time FROM pg_stat_xact_user_functions
         WHERE schemaname='relay_hosted' AND calls>0 ORDER BY self_time DESC",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

// The HTTP control runs first, without profiling. Inspect the same SQL
// decisions in rollback-only worker transactions, never issuing a send.
pub(super) async fn profile_large_quote(f: &Fixture) {
    let (source, item): (Uuid, Uuid) = sqlx::query_as(
        "SELECT source_id,item FROM relay_hosted.current_text_routes
         WHERE scope_id=$1 AND model='scale-1' ORDER BY item LIMIT 1",
    )
    .bind(f.scope)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    binding::check_target(f, source, item).await;
    for (streaming, entries) in [(false, 7), (true, 9)] {
        profile_transport(f, streaming, source, item).await;
        payment::assert_wallet(&f.admin, f.space, CREDIT - 7000, entries).await;
    }
    binding::profile(f, source).await;
}

async fn profile_transport(f: &Fixture, streaming: bool, source: Uuid, item: Uuid) {
    let hold = Held::reserve_http(
        &f.worker,
        &f.admin,
        &f.origin,
        (f.key, &f.bearer),
        "scale-1",
        f.space,
        streaming,
    )
    .await;
    for phase in [
        "features",
        "cold_features",
        "reserve",
        "cold_reserve",
        "quote",
        "cold_quote",
        "claim",
    ] {
        let operation = phase.strip_prefix("cold_").unwrap_or(phase);
        let cold = phase != operation;
        if streaming && operation != "quote" && operation != "claim" {
            continue;
        }
        // A rollback does not flush the backend's pending function counters.
        // Never lend a profiled session to the next phase.
        let mut connection = f.admin.acquire().await.unwrap();
        connection.close_on_drop();
        let mut tx = connection.begin().await.unwrap();
        if operation == "features" {
            let present: bool = sqlx::query_scalar(
                "SELECT (relay_hosted.current_text_supply_ref($1,false)).snapshot IS NOT NULL",
            )
            .bind(hold.offer)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert!(present, "preflight must start with a warm JSON member set");
        }
        if cold {
            // Evict only in this transaction, before switching to the worker.
            let evicted = sqlx::query(
                "DELETE FROM relay_hosted.text_supply_cache WHERE offer_id=$1 AND streaming=$2",
            )
            .bind(hold.offer)
            .bind(streaming)
            .execute(&mut *tx)
            .await
            .unwrap();
            assert_eq!(evicted.rows_affected(), 1);
        }
        sqlx::raw_sql(
            "SET LOCAL track_functions='all'; SET LOCAL search_path=pg_catalog;
             SET LOCAL ROLE route_worker",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        if operation == "features" {
            // The plain control has no tools. This follows the actual
            // preflight but must not confer a capability on the model.
            let allowed = f
                .features_allowed(&mut *tx, hold.model, json!(["function_tools"]))
                .await;
            assert!(!allowed);
        } else if operation == "reserve" {
            let second = Held::reserve_using(
                &mut *tx, &f.admin, &f.origin, f.key, &f.bearer, hold.model, f.space,
            )
            .await;
            assert_eq!(second.amount, hold.amount);
        } else if operation == "quote" {
            let rows = hold.quotes(&mut *tx).await;
            assert_eq!(rows.len(), 1000);
            assert!(rows.contains(&(item, 1, 0)));
            assert!(
                rows.iter()
                    .all(|&(_, revision, cost)| (revision, cost) == (1, 0))
            );
        } else {
            let before = Reads::snapshot(&mut tx).await;
            assert_eq!(
                hold.claim_on(&mut *tx, f.space, source, item, 1).await,
                "claimed"
            );
            // Count actual table visits inside the locked production call,
            // not only a separately explained, parameter-specific query.
            before
                .check(&mut tx, if streaming { "sse_claim" } else { "claim" })
                .await;
        }
        let functions = function_timings(&mut tx).await;
        tx.rollback().await.unwrap();
        assert!(!functions.is_empty());
        let calls = |name: &str| {
            functions
                .iter()
                .filter(|row| row.0 == name)
                .map(|row| row.1)
                .sum::<i64>()
        };
        for (entry, owner) in [
            ("key_http_features_allowed", "features"),
            ("reserve_text", "reserve"),
            ("request_text_candidates", "quote"),
            ("claim_bound_text_candidate", "claim"),
        ] {
            assert_eq!(
                calls(entry),
                i64::from(operation == owner),
                "{phase}: {entry}"
            );
        }
        if operation == "features" {
            eprintln!(
                "binding profile={phase} compatible={} probes={} messages={}",
                calls("text_compatible_supply"),
                calls("source_probe_failed"),
                calls("native_message_features")
            );
            // This native-only preflight must not consult the catalog's
            // combined profile or borrow a converted supplier's features.
            assert_eq!(calls("native_http_profile"), 1);
            assert_eq!(calls("native_message_features"), 0);
            assert_eq!(calls("text_http_profile"), 0);
            assert_eq!(calls("converted_http_features"), 0);
            // On a miss the listing checks one source without probes.
            // Both profile fields then share one probe-aware selection.
            assert_eq!(calls("listed_text_supply"), 1);
            assert_eq!(calls("affordable_text_offer_supply"), 0);
            assert_eq!(calls("text_compatible_supply"), 2 * i64::from(cold));
            assert_eq!(calls("source_probe_failed"), 1000 * i64::from(cold));
        } else if operation == "reserve" {
            assert!(calls("qualified_key_workspace") > 0);
            assert_eq!(calls("admitted_account_only"), 1);
            assert_eq!(calls("text_generation_fenced"), 0);
            assert_eq!(calls("capture_text_supply"), i64::from(cold));
            // Catalog, locked authority, then the full set. Only the
            // latter two consult probes; the hold still pins every member.
            assert_eq!(calls("listed_text_supply"), 2);
            assert_eq!(calls("text_compatible_supply"), 3 * i64::from(cold));
            assert_eq!(calls("source_probe_failed"), 1001 * i64::from(cold));
        } else if operation == "quote" {
            let scans = i64::from(cold);
            assert_eq!(calls("text_compatible_supply"), scans, "{phase}");
            assert_eq!(calls("source_probe_failed"), scans * 1000, "{phase}");
            assert_eq!(calls("text_stream_available"), 1000 * i64::from(streaming));
            // All 1,000 accounts have an explicit physical policy. The
            // quote must not rescan active requests for each one.
            assert_eq!(calls("text_capacity_busy"), 0);
            assert_eq!(calls("text_state_at_capacity"), 1000);
            assert_eq!(calls("text_probe_in_flight"), 0);
            assert_eq!(calls("text_request_purchase_bound"), 0);
            assert_eq!(calls("text_transport_purchase_bound"), 0);
            assert_eq!(calls("text_cache_purchase_bound"), 1000);
            assert_eq!(calls("text_cost_bound"), 1000);
        } else if phase == "claim" {
            assert_eq!(calls("text_compatible_supply"), 1);
            assert_eq!(calls("source_probe_failed"), 1);
            assert_eq!(calls("text_stream_available"), i64::from(streaming));
            assert_eq!(calls("text_request_purchase_bound"), 1);
            assert_eq!(calls("text_transport_purchase_bound"), 1);
            assert_eq!(calls("text_cache_purchase_bound"), 1);
            assert_eq!(calls("text_cost_bound"), 1);
            assert_eq!(calls("text_capacity_busy"), 2);
            assert_eq!(calls("text_probe_in_flight"), 2);
        }
        let prefix = if streaming { "sse_" } else { "" };
        for (name, calls, total, own) in functions.into_iter().take(12) {
            eprintln!("{prefix}{phase} {name} calls={calls} total_ms={total:.3} self_ms={own:.3}");
        }
    }
    occupancy::check(f, &hold, source, item).await;
    assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
}

struct Snapshot {
    storage: storage::Footprint,
    calls: i64,
    vault_calls: i64,
    report_calls: i64,
    exec_ms: f64,
}

async fn snapshot(db: &PgPool) -> Snapshot {
    let storage = storage::Footprint::read(db).await;
    // Exclude fixture setup and the sampler. Never retrieve statement text.
    let (calls, vault_calls, report_calls, exec_ms, evictions): (i64, i64, i64, f64, i64) =
        sqlx::query_as(
            "SELECT sum(calls)::bigint,
                    coalesce(sum(calls) FILTER (WHERE p.rolname='route_vault'),0)::bigint,
                    coalesce(sum(calls) FILTER (WHERE p.rolname='report_reader'),0)::bigint,
                    sum(total_exec_time),
                    (SELECT dealloc FROM metrics.pg_stat_statements_info)
             FROM metrics.pg_stat_statements(false) s JOIN pg_roles p ON p.oid=s.userid
             WHERE toplevel AND p.rolname IN ('route_worker','route_vault','report_reader')",
        )
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(evictions, 0, "incomplete SQL counters");
    Snapshot {
        storage,
        calls,
        vault_calls,
        report_calls,
        exec_ms,
    }
}

fn valid_json(bytes: &[u8], input: usize) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|reply| {
        reply["status"] == "completed"
            && reply["output"][0]["content"][0]["text"] == "OK"
            && reply["usage"]["input_tokens"] == input
            && reply["usage"]["output_tokens"] == 100
    })
}

fn accepted(f: &Fixture) -> [usize; 3] {
    [&f.server, &f.a.listener, &f.b.listener].map(|server| server.bytes.accepted())
}

fn report_connections(f: &Fixture, initial: [usize; 3]) {
    let current = accepted(f);
    let [client, a, b] = std::array::from_fn(|i| current[i] - initial[i]);
    println!("tcp_new client={client} supplier_a={a} supplier_b={b}");
}

async fn submit(f: &Fixture, n: usize) -> Duration {
    submit_json(f, n, false).await
}

async fn submit_json(f: &Fixture, n: usize, dialog: bool) -> Duration {
    let operation = format!("baseline-{n}");
    let start = Instant::now();
    let mut request = f.submit_model(&f.bearer, MODEL, &operation, 100, 100);
    if dialog {
        request = request.header("x-session-id", "fixture-diagnostic-control");
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), 200, "operation {n}");
    let bytes = response.bytes().await.unwrap();
    let elapsed = start.elapsed();
    assert!(valid_json(&bytes, 100), "invalid JSON reply for start {n}");
    elapsed
}

pub(super) async fn measured_fixture(input_limit: i32) -> Fixture {
    instrument(Cluster::with_statement_metrics(), input_limit).await
}

async fn instrument(cluster: Cluster, input_limit: i32) -> Fixture {
    let f = Fixture::setup_in(cluster, ORIGIN, false, input_limit).await;
    enable_metrics(&f).await;
    f
}

pub(super) async fn enable_metrics(f: &Fixture) {
    sqlx::raw_sql("CREATE SCHEMA metrics; CREATE EXTENSION pg_stat_statements WITH SCHEMA metrics")
        .execute(&f.admin)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("statement_metrics/phases.sql"))
        .execute(&f.admin)
        .await
        .unwrap();
    let (schema, config): (i64, Value) = sqlx::query_as(
        "SELECT (SELECT max(version) FROM relay_hosted._sqlx_migrations WHERE success),
             jsonb_object_agg(name,current_setting(name)) FROM pg_settings
         WHERE name IN ('server_version_num','shared_buffers','work_mem','max_connections',
             'fsync','synchronous_commit','wal_level','checkpoint_timeout','jit','plan_cache_mode')",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let (lock, statement): (String, String) = sqlx::query_as(
        "SELECT current_setting('lock_timeout'),current_setting('statement_timeout')",
    )
    .fetch_one(&f.worker)
    .await
    .unwrap();
    println!(
        "control version={} schema={schema} os={} arch={} debug_assertions={} parallelism={} \
         worker_pool={} acquire_ms={} lock_timeout={lock} statement_timeout={statement} postgres={config}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(debug_assertions),
        std::thread::available_parallelism().unwrap(),
        f.worker.options().get_max_connections(),
        fixture_config().database.connect_timeout_ms
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn readiness_uses_one_statement_per_role_without_caching_the_result() {
    let f = measured_fixture(1000).await;
    let ready = || f.http.get(format!("{}/health/ready", f.server.url)).send();
    assert_eq!(ready().await.unwrap().status(), 200);
    let before = snapshot(&f.admin).await;
    for expected in [200, 503, 200, 200] {
        sqlx::query(
            "UPDATE relay_hosted._sqlx_migrations SET success=$1 WHERE version=1 AND success<>$1",
        )
        .bind(expected == 200)
        .execute(&f.admin)
        .await
        .unwrap();
        assert_eq!(ready().await.unwrap().status(), expected);
    }
    let after = snapshot(&f.admin).await;
    // Three checks use both roles. A failed inference check skips the vault.
    // The independent executor pulse can coincide with this short sample.
    let calls = after.calls - before.calls;
    assert!((7..=8).contains(&calls), "{calls} statements");
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn scoped_reads_check_migrations_in_the_data_statement() {
    let f = measured_fixture(1000).await;
    let status = format!("/api/hosted/v1/requests/{}/status", Uuid::new_v4());
    for compatible in [true, false] {
        if !compatible {
            sqlx::query("UPDATE relay_hosted._sqlx_migrations SET success=false WHERE version=1")
                .execute(&f.admin)
                .await
                .unwrap();
        }
        let before = snapshot(&f.admin).await;
        for (path, expected) in [
            ("/v1/models", 200),
            ("/v1/images/models", 200),
            ("/v1beta/cachedContents", 200),
            (status.as_str(), 404),
        ] {
            let request = f.http.get(format!("{}{path}", f.server.url));
            let request = if path.starts_with("/v1beta/") {
                request.header("x-goog-api-key", &f.bearer)
            } else {
                request.bearer_auth(&f.bearer)
            };
            let response = request.send().await.unwrap();
            let expected = if compatible { expected } else { 503 };
            assert_eq!(response.status(), expected, "{path}");
        }
        // Allow the independent executor pulse, but not a second read per endpoint.
        let calls = snapshot(&f.admin).await.calls - before.calls;
        assert!((4..=5).contains(&calls), "{calls} statements");
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_json_baseline() {
    json_control(None).await;
}

async fn json_control(diagnostics: Option<diagnostics::Control>) {
    let f = measured_fixture(1000).await;
    let dialog = diagnostics.as_ref().is_some_and(|control| control.dialog);
    let send = |n| submit_json(&f, n, dialog);
    let cold = send(0).await;
    let mut priming = Vec::with_capacity(WARMUP - 1);
    for n in 1..WARMUP {
        priming.push(send(n).await.as_micros());
    }
    let (a, b) = f.sends();
    assert_eq!(a + b, WARMUP);
    println!(
        "baseline cold_us={} priming={} priming_p50_p95_p99_us={:?}",
        cold.as_micros(),
        priming.len(),
        routing_histograms::percentiles(priming)
    );
    let mut times = Vec::with_capacity(SAMPLE);
    let (stop, receiver) = tokio::sync::oneshot::channel();
    let mut journal = 0;
    if let Some(control) = &diagnostics {
        control.drain_writes(&f, WARMUP).await;
        journal = control.check(&f, WARMUP).await;
    }
    let before = snapshot(&f.admin).await;
    let initial = accepted(&f);
    println!("baseline_start pid={}", std::process::id());
    let start = Instant::now();
    let (elapsed, connections) = tokio::join!(
        async {
            for n in WARMUP..WARMUP + SAMPLE {
                times.push(send(n).await);
            }
            stop.send(()).unwrap();
            start.elapsed()
        },
        sample_waits(&f.admin, receiver)
    );
    println!("baseline_end pid={}", std::process::id());
    if let Some(control) = &diagnostics {
        control.drain_writes(&f, WARMUP + SAMPLE).await;
    }
    let after = snapshot(&f.admin).await;
    if let Some(control) = &diagnostics {
        let growth = control.check(&f, WARMUP + SAMPLE).await - journal;
        println!("diagnostic_journal_growth_bytes={growth}");
    }
    let growth = after.storage - before.storage;
    assert!(connections.samples > 0 && after.calls > before.calls && growth.wal > 0);
    let sends = f.sends();
    let total = (WARMUP + SAMPLE) as i64;
    assert_eq!((sends.0 + sends.1) as i64, total);
    report_connections(&f, initial);
    println!(
        "baseline started={SAMPLE} successful={} sends={:?}",
        times.len(),
        (sends.0 - a, sends.1 - b)
    );
    payment::assert_wallet(&f.admin, f.space, CREDIT - 800 * total, 1 + 2 * total).await;
    let (rows, row_bytes, ref_bytes, sets): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), avg(pg_column_size(r))::bigint, avg(pg_column_size(supply_set_id))::bigint,
                count(DISTINCT supply_set_id)
         FROM relay_hosted.text_requests r WHERE workspace_id=$1 AND charged=800
           AND supply_items IS NULL AND cardinality(relay_hosted.text_supply_items(r))=2",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(rows, total);
    assert_eq!((ref_bytes, sets), (8, 1));

    let [p50, p95, p99] = routing_histograms::percentiles(times);
    println!(
        "baseline mode=sequential_http samples={SAMPLE} elapsed_ms={} p50_us={} p95_us={} p99_us={} \
         {connections} sql_calls={} sql_exec_ms={:.2} \
         relation_growth_bytes={} index_growth_bytes={} toast_growth_bytes={} wal_bytes={} \
         mean_request_tuple_bytes={row_bytes} mean_supply_reference_bytes={ref_bytes} supply_sets={sets}",
        elapsed.as_millis(),
        p50.as_micros(),
        p95.as_micros(),
        p99.as_micros(),
        after.calls - before.calls,
        after.exec_ms - before.exec_ms,
        growth.total,
        growth.indexes,
        growth.toast,
        growth.wal,
    );
}
