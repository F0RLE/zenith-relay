//! Open-loop controls. Not a simulation of a week of service.
use super::*;
use axum::body::Bytes;
use routing_histograms::percentiles;
use std::collections::HashMap;
use tenants::{Audience, Customer, REGULAR, WAVE};
use text_stream_fixture::{completed_stream, qualifier, qualify, usage};

mod calibration;
mod client;
mod rejection;
pub(crate) mod routes;
mod settlement;
mod tenants;

use client::{Delivery, ExpectedStream, Outcomes};
use rejection::Rejection;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Background {
    None,
    Exports,
    PoolChangesAndExports,
}

#[derive(Clone, Copy)]
struct Profile {
    audience: Audience,
    requests: usize,
    interval: Duration,
    reply_delay_ms: u64,
    api_ceiling: i32,
    input: usize,
    body_bytes: Option<usize>,
    background: Background,
    check_peak: bool,
    #[cfg(feature = "peak-load-tests")]
    independent_timer: bool,
}

impl Profile {
    async fn wait_until(self, scheduled: tokio::time::Instant) {
        #[cfg(feature = "peak-load-tests")]
        if self.independent_timer {
            return independent_sleep(scheduled.into_std()).await;
        }
        tokio::time::sleep_until(scheduled).await;
    }

    fn arrival(self, n: usize) -> (usize, bool) {
        (self.audience.index(n), n % 5 != 4)
    }

    fn body(self, model: &str, streaming: bool) -> client::Template {
        let mut body =
            json!({"model":model, "input":"x".repeat(self.input), "max_output_tokens":100});
        if streaming {
            body["stream"] = true.into();
        }
        let mut bytes = serde_json::to_vec(&body).unwrap();
        if let Some(size) = self.body_bytes {
            // Keep the same token counts for JSON and SSE. Padding is outside the input.
            assert!(bytes.len() <= size && size - bytes.len() < 256);
            bytes.resize(size, b' ');
        }
        client::Template::new(bytes, self.input)
    }
}

fn stream(model: &str, input: usize) -> Vec<u8> {
    completed_stream(model, usage(input as i64, 100, 100))
}

pub(crate) fn stream_reply(model: &str, input: usize) -> Response {
    let bytes = stream(model, input);
    ([("content-type", "text/event-stream")], bytes).into_response()
}

async fn check_routing(f: &Fixture, profile: Profile) {
    let lines = worker_metrics_cases::samples(f, &f.server).await;
    let n = profile.requests;
    let streams = n * 4 / 5;
    let metrics = lines.join("\n");
    let sample = |name| {
        let prefix = format!("relay_hosted_text_{name} ");
        lines
            .iter()
            .find_map(|line| line.strip_prefix(&prefix))
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    let limit = sample("request_limit");
    let misses = sample("local_selection_misses_total");
    let wakeups = sample("unstarted_lease_wakeups_total");
    println!(
        "mixed worker_limit_after_drain={limit} local_misses={misses} \
         unstarted_wakeups={wakeups} local_yields={} busy_claims={}",
        sample("local_selection_yields_total"),
        sample("busy_claims_total")
    );
    assert!(wakeups <= misses);
    routing_histograms::check(std::slice::from_ref(&metrics), n);
    if profile.check_peak {
        routing_histograms::check_peak_admission(&metrics);
    }
    for name in ["outstanding", "blocked", "quarantined", "oldest_seconds"] {
        let sample = format!("relay_hosted_recovery_{name} 0");
        assert!(lines.contains(&sample), "missing {sample}");
    }
    for (name, expected) in [
        ("measured_cache_hits", streams),
        ("measured_cache_misses", n - streams),
        ("measured_input_tokens", n * profile.input),
        ("measured_cache_read_tokens", streams * 100),
    ] {
        let sample = format!("relay_hosted_text_{name}_total {expected}");
        assert!(lines.contains(&sample), "missing {sample}");
    }
}

type Owners = HashMap<Uuid, (usize, Uuid, bool, Duration)>;

struct Completion {
    n: usize,
    workspace: Uuid,
    index: usize,
    streaming: bool,
    start: Duration,
    lag: Duration,
    delivery: Delivery,
}

#[derive(Default)]
struct Samples {
    owners: Owners,
    initial_sends: (usize, usize),
    lag: Vec<u128>,
    json: Outcomes,
    sse: Outcomes,
    regular: Vec<u128>,
    quiet: Vec<u128>,
    starts: Vec<Duration>,
    last_completion: Duration,
    first_failure: Option<Rejection>,
    peak_pending: usize,
}

impl Samples {
    async fn observe(&mut self, result: Completion, audience: Audience, f: &Fixture) {
        let delivery = result.delivery;
        self.starts.push(result.start);
        self.lag.push(result.lag.as_micros());
        self.last_completion = self.last_completion.max(result.start + delivery.elapsed);
        if result.streaming {
            self.sse.observe(&delivery);
        } else {
            self.json.observe(&delivery);
        }
        if let Err(reason) = delivery.result {
            if self.first_failure.is_none() {
                let rejection = Rejection {
                    n: result.n,
                    reason,
                    start: result.start,
                    lag: result.lag,
                    elapsed: delivery.elapsed,
                };
                rejection.report(f, self).await;
                self.first_failure = Some(rejection);
            }
            return;
        }
        let owner = (
            result.n,
            result.workspace,
            result.streaming,
            delivery.elapsed,
        );
        let id = delivery.request_id.unwrap();
        assert!(self.owners.insert(id, owner).is_none());
        let us = delivery.elapsed.as_micros();
        if matches!(audience, Audience::Uneven) {
            if result.index < REGULAR {
                self.regular.push(us);
            } else {
                self.quiet.push(us);
            }
        }
    }

    fn finish(self, profile: Profile) -> Result<(Owners, bool), Rejection> {
        let started = self.starts.len();
        let successful = self.json.successes() + self.sse.successes();
        assert_eq!(started, self.json.starts() + self.sse.starts());
        assert_eq!(successful, self.owners.len());
        let elapsed = self.last_completion;
        let lag = percentiles(self.lag);
        let window = profile.interval * profile.requests as u32;
        let (first, last, gap) = arrival_times(self.starts);
        let on_schedule =
            started == profile.requests && last < window && lag[1] <= profile.interval.as_micros();
        println!(
            "mixed mode=paced_http planned={} arrivals={started} unstarted={} \
             successful={successful} failed={} success_pct={:.4} useful_completions_per_s={:.3} \
             on_schedule={on_schedule} window_ms={} last_start_ms={} \
             arrival_span_us={} max_arrival_gap_us={} drain_us={} elapsed_ms={} peak_pending={} \
             p50_p95_p99_us launch_lag={lag:?}",
            profile.requests,
            profile.requests - started,
            started - successful,
            100.0 * successful as f64 / started as f64,
            successful as f64 / elapsed.as_secs_f64(),
            window.as_millis(),
            last.as_millis(),
            (last - first).as_micros(),
            gap.as_micros(),
            (elapsed - last).as_micros(),
            elapsed.as_millis(),
            self.peak_pending,
        );
        let streams = self.sse.starts();
        self.sse.report("sse");
        self.json.report("json");
        if let Some(rejection) = self.first_failure {
            return Err(rejection);
        }
        assert_eq!(successful, profile.requests);
        assert_eq!(streams, profile.requests * 4 / 5);
        if matches!(profile.audience, Audience::Uneven) {
            let waves = profile.requests / WAVE;
            assert_eq!(self.regular.len(), 600 * waves);
            assert_eq!(self.quiet.len(), 900 * waves);
            println!(
                "mixed p50_p95_p99_us regular={:?} quiet={:?}",
                percentiles(self.regular),
                percentiles(self.quiet)
            );
        }
        Ok((self.owners, on_schedule))
    }
}

// Completion order need not match send order. A long gap followed by a burst
// can disappear in launch percentiles; neither setup nor drain is traffic.
fn arrival_times(mut starts: Vec<Duration>) -> (Duration, Duration, Duration) {
    starts.sort_unstable();
    let gap = starts.windows(2).map(|pair| pair[1] - pair[0]).max();
    (starts[0], *starts.last().unwrap(), gap.unwrap_or_default())
}

#[test]
fn arrival_gap_survives_out_of_order_completions_and_catch_up() {
    let times = [120, 100, 100, 10, 30].map(Duration::from_millis);
    let (first, last, gap) = arrival_times(times.into());
    assert_eq!([first, last, gap].map(|d| d.as_millis()), [10, 120, 70]);
}

async fn exercise(
    f: &Fixture,
    profile: Profile,
    customers: &mut [Customer],
) -> Result<(Owners, bool), Rejection> {
    let mut pending = tokio::task::JoinSet::new();
    let mut samples = Samples {
        initial_sends: f.sends(),
        ..Samples::default()
    };
    let bodies = [false, true].map(|streaming| profile.body(MODEL, streaming));
    let expected = ExpectedStream::new(MODEL, profile.input, b"");
    let start = tokio::time::Instant::now();
    'launch: for n in 0..profile.requests {
        let scheduled = start + profile.interval * n as u32;
        let (index, streaming) = profile.arrival(n);
        let body = bodies[usize::from(streaming)].numbered(n);
        // Reaping a completed request must not restart the arrival timer.
        let timer = profile.wait_until(scheduled);
        tokio::pin!(timer);
        loop {
            tokio::select! {
                _ = &mut timer => break,
                Some(done) = pending.join_next(), if !pending.is_empty() => {
                    samples.observe(done.unwrap(), profile.audience, f).await;
                    if samples.first_failure.is_some() {
                        break 'launch;
                    }
                }
            }
        }
        // 400 arrivals fit the client's 8 s timeout at 50/s. Don't turn
        // an overloaded generator into a slower, closed-loop benchmark.
        if pending.len() >= 512 {
            eprintln!("load generator saturated at request {n}");
            break;
        }
        let customer = &mut customers[index];
        let workspace = customer.workspace;
        // Operation IDs intentionally repeat across different workspaces.
        let op = format!("mixed-{}", customer.sent);
        customer.sent += 1;
        customer.streams += usize::from(streaming);
        let request = f
            .http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(&customer.bearer)
            .header("idempotency-key", op)
            .header("content-type", "application/json")
            .body(body);
        let stream = streaming.then(|| expected.clone());
        pending.spawn(async move {
            let sent = tokio::time::Instant::now();
            Completion {
                n,
                workspace,
                index,
                streaming,
                start: sent - start,
                lag: sent - scheduled,
                delivery: client::receive(request, sent, profile.input, stream).await,
            }
        });
        samples.peak_pending = samples.peak_pending.max(pending.len());
    }
    while let Some(result) = pending.join_next().await {
        samples.observe(result.unwrap(), profile.audience, f).await;
    }
    if samples.first_failure.is_some() {
        let (a, b) = f.sends();
        eprintln!(
            "mixed after_drain sends={:?}",
            (a - samples.initial_sends.0, b - samples.initial_sends.1)
        );
    }
    samples.finish(profile)
}

const BASE: Profile = Profile {
    audience: Audience::Single,
    requests: 100,
    interval: Duration::from_millis(100),
    reply_delay_ms: 20,
    api_ceiling: 1,
    input: 1000,
    body_bytes: None,
    background: Background::None,
    check_peak: false,
    #[cfg(feature = "peak-load-tests")]
    independent_timer: false,
};

const PEAK: Profile = Profile {
    audience: Audience::Uneven,
    requests: 30 * WAVE,
    interval: Duration::from_millis(20),
    check_peak: true,
    ..BASE
};

#[test]
fn peak_schedule_fits_each_funded_workspace() {
    let mut sent = [0; 1000];
    let mut streams = [0; 1000];
    assert_eq!(PEAK.requests, 45_000);
    assert_eq!(PEAK.api_ceiling, 1);
    assert_eq!(
        PEAK.interval * PEAK.requests as u32,
        Duration::from_secs(900)
    );
    for n in 0..PEAK.requests {
        let (index, streaming) = PEAK.arrival(n);
        sent[index] += 1;
        streams[index] += i64::from(streaming);
    }
    assert_eq!(streams.iter().sum::<i64>(), 36_000);
    for (index, count) in sent.into_iter().enumerate() {
        assert_eq!(count, if index < REGULAR { 180 } else { 30 });
        assert!(count * 3500 <= CREDIT);
        if index < REGULAR {
            assert!((1..count).contains(&streams[index]));
        }
    }
}

#[cfg(feature = "peak-load-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "one-minute rehearsal on a dedicated PostgreSQL fixture; run alone"]
async fn funded_peak_rehearsal() {
    run(Profile {
        requests: 2 * WAVE,
        ..PEAK
    })
    .await;
}

#[cfg(feature = "peak-load-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "separate adaptive supply control, not single-slot peak acceptance; run alone"]
async fn funded_adaptive_window_control() {
    run(Profile {
        requests: 2 * WAVE,
        api_ceiling: 4,
        ..PEAK
    })
    .await;
}

#[cfg(feature = "peak-load-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "separate diagnostic control, not peak acceptance; run alone"]
async fn funded_peak_independent_clock_control() {
    run(Profile {
        requests: 2 * WAVE,
        independent_timer: true,
        ..PEAK
    })
    .await;
}

#[cfg(feature = "peak-load-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "15 minutes on a dedicated PostgreSQL fixture; run alone"]
async fn funded_peak_fifteen_minutes() {
    run(PEAK).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_mixed_control() {
    run(BASE).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_mixed_exports() {
    run(Profile {
        background: Background::Exports,
        ..BASE
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_mixed_pool_changes_and_exports() {
    run(Profile {
        background: Background::PoolChangesAndExports,
        ..BASE
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_thousand_workspace_control() {
    run(Profile {
        audience: Audience::Uneven,
        requests: WAVE,
        ..BASE
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_slow_reply_control() {
    // Each reply spans the next arrival. Two independent slots should
    // overlap, but neither can be borrowed twice at the same time.
    run(Profile {
        requests: 20,
        interval: Duration::from_millis(500),
        reply_delay_ms: 600,
        ..BASE
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_large_context_control() {
    for size in [1024 * 1024, 2 * 1024 * 1024] {
        run(Profile {
            requests: 20,
            interval: Duration::from_millis(500),
            // Leave space for the envelope and keep all fixture rates integral.
            input: (size - 160) / 10 * 10,
            body_bytes: Some(size),
            ..BASE
        })
        .await;
    }
}

// Only the measured requests have holds in this fixture. Use a single database
// snapshot, including partial occupancy for claims still open on rejection.
async fn permit_window(db: &PgPool) -> sqlx::Result<Value> {
    let (mut window, widths): (Value, Vec<i32>) = sqlx::query_as(concat!(
        "SELECT (
         WITH requests AS MATERIALIZED (
            SELECT r.started_at,r.claimed_at,r.closed_at,r.execution,r.dispatch_wait_until,
                e.observed_at,e.applied_at,i.source_id
            FROM relay_hosted.text_requests r
            LEFT JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
            LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
            LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        ),",
        include_str!("mixed/permit_window.sql"),
        "), ARRAY(SELECT slots::int FROM relay_hosted.text_api_windows ORDER BY source_id)"
    ))
    .fetch_one(db)
    .await?;
    if !widths.is_empty() {
        // A changing number of slots makes the single-slot free/full
        // breakdown invalid. The current widths do not describe past slots.
        let fields = window.as_object_mut().unwrap();
        fields.remove("both_free_pending_us");
        fields.remove("one_free_pending_us");
        fields.remove("full_pending_us");
        fields.remove("handoff");
        fields.insert("observed_api_slots".into(), json!(widths));
    }
    Ok(window)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn permit_timeline_counts_waits_and_simultaneous_handoffs() {
    let cluster = Cluster::new();
    let db = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    // Two running requests, a handoff at 40, an unclaimed release at
    // 50, then one open permit and one reservation at observation (80).
    let window: Value = sqlx::query_scalar(concat!(
        "WITH requests AS (
            SELECT statement_timestamp()+(s-80)*interval '1 us' AS started_at,
                   statement_timestamp()+(c-80)*interval '1 us' AS claimed_at,
                   statement_timestamp()+(e-80)*interval '1 us' AS closed_at,
                   NULL::text AS execution,NULL::timestamptz AS dispatch_wait_until,
                   NULL::timestamptz AS observed_at,NULL::timestamptz AS applied_at,source_id
            FROM (VALUES (0,10,40,1),(15,20,60,2),(25,40,NULL,1),
                         (30,NULL,50,NULL),(70,NULL,NULL,NULL)) r(s,c,e,source_id)
        ),",
        include_str!("mixed/permit_window.sql")
    ))
    .fetch_one(&db)
    .await
    .unwrap();
    for (field, expected) in [
        ("window_us", 80),
        ("peak_pending", 2),
        ("peak_held", 2),
        ("pending_request_us", 60),
        ("held_us", 110),
        ("occupied_slot_us", 110),
        ("both_free_pending_us", 10),
        ("one_free_pending_us", 15),
        ("full_pending_us", 25),
    ] {
        assert_eq!(window[field], expected, "{field}");
    }
    assert_eq!(window["handoff"], json!({"samples":1,"p50_p95_us":[0,0]}));
    assert_eq!(window["held_p50_p95_us"], json!([30, 40]));
    assert!(window["idle_since_close_us"].is_null());
}

// The adaptive fixture has only successful replies; slots never decrease.
// Check peak occupancy of each actual purchased source, not its offer.
async fn check_adaptive_occupancy(f: &Fixture, ceiling: i32) {
    let rows: Vec<(i32, i32, i64)> = sqlx::query_as(
        "WITH edges AS (
            SELECT i.source_id,tick,sum(delta) AS change
            FROM relay_hosted.text_requests r
            JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
            JOIN relay_hosted.text_inventory i ON i.id=a.item
            CROSS JOIN LATERAL (VALUES (r.claimed_at,1),(r.closed_at,-1)) t(tick,delta)
            GROUP BY i.source_id,tick
         ), occupancy AS (
            SELECT source_id,sum(change) OVER (PARTITION BY source_id ORDER BY tick) AS held
            FROM edges
         )
         SELECT w.ceiling::int,w.slots::int,coalesce(max(o.held),0)::bigint
         FROM relay_hosted.text_api_windows w LEFT JOIN occupancy o USING(source_id)
         GROUP BY w.source_id ORDER BY w.source_id",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    println!("mixed api_ceiling_final_peak={rows:?}");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|&(_, _, peak)| peak > 1));
    for (configured, slots, peak) in rows {
        assert_eq!(configured, ceiling);
        assert!(slots <= ceiling && peak <= i64::from(slots));
    }
}

async fn check_permits(f: &Fixture, ids: &[Uuid], profile: Profile, pending_us: i64) {
    let rows: Vec<(i64, i64, bool, bool)> = sqlx::query_as(
        "SELECT (extract(epoch FROM (e.observed_at-r.claimed_at))*1000000)::bigint,
                (extract(epoch FROM (e.applied_at-e.observed_at))*1000000)::bigint,
                coalesce(r.claimed_at<lag(r.closed_at) OVER
                    (PARTITION BY i.source_id ORDER BY r.claimed_at,r.id),false),
                coalesce(r.claimed_at<max(r.closed_at) OVER (ORDER BY r.claimed_at,r.id
                    ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING),false)
         FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
         JOIN relay_hosted.text_inventory i ON i.id=a.item
         JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
         WHERE r.id=ANY($1) AND r.claimed_at<=e.observed_at AND e.observed_at<=e.applied_at
           AND r.closed_at IS NOT NULL AND e.outcome='completed'",
    )
    .bind(ids)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(rows.len(), ids.len());
    let mut overlaps = 0;
    let mut terminal = Vec::with_capacity(rows.len());
    let mut apply = Vec::with_capacity(rows.len());
    for (elapsed, settled, conflict, parallel) in rows {
        if profile.api_ceiling == 1 {
            assert!(!conflict, "overlapping permits for one supplier");
        }
        overlaps += usize::from(parallel);
        terminal.push(elapsed);
        apply.push(settled);
    }
    if Duration::from_millis(profile.reply_delay_ms) > profile.interval {
        assert!(overlaps > 0, "slow profile did not exercise both slots");
    }
    let window = permit_window(&f.admin).await.unwrap();
    for field in ["claimed", "closed", "terminal", "applied"] {
        assert_eq!(window[field], ids.len(), "{field}");
    }
    for field in ["reserved", "dispatched", "waiting"] {
        assert_eq!(window[field], 0, "{field}");
    }
    assert_eq!(window["claim_to_terminal_us"], terminal.iter().sum::<i64>());
    assert_eq!(window["terminal_to_apply_us"], apply.iter().sum::<i64>());
    assert_eq!(window["pending_request_us"], pending_us);
    let held = window["held_us"].as_i64().unwrap();
    assert_eq!(window["occupied_slot_us"], held);
    if profile.api_ceiling == 1 {
        assert_eq!(window["peak_held"], if overlaps == 0 { 1 } else { 2 });
    } else {
        check_adaptive_occupancy(f, profile.api_ceiling).await;
    }
    println!("mixed permit_window={window}");
    println!(
        "mixed held_us={held} mean_held_us={}",
        held / ids.len() as i64
    );
    println!(
        "mixed permits={} overlaps={overlaps} claim_to_terminal_p50_p95_p99_us={:?} terminal_to_apply_p50_p95_p99_us={:?}",
        ids.len(),
        percentiles(terminal),
        percentiles(apply)
    );
}

async fn run(profile: Profile) {
    let Profile {
        requests,
        input,
        reply_delay_ms,
        ..
    } = profile;
    let f = measured_fixture(input as i32).await;
    let mut customers = profile.audience.fund(&f, profile).await;
    let pool_changes = profile.background == Background::PoolChangesAndExports;
    let readers = if profile.background != Background::None {
        Some(usage_report_cases::export_readers(&f, pool_changes).await)
    } else {
        None
    };
    let q = qualifier(&f).await;
    #[cfg(feature = "peak-load-tests")]
    println!("mixed independent_timer={}", profile.independent_timer);
    for source in [&f.a, &f.b] {
        qualify(&f, &q, source).await;
        if profile.api_ceiling > 1 {
            sqlx::query("SELECT relay_hosted.configure_text_api_window($1, $2)")
                .bind(source.id)
                .bind(profile.api_ceiling)
                .execute(&f.admin)
                .await
                .unwrap();
        }
        #[cfg(feature = "peak-load-tests")]
        source
            .provider
            .independent_timer
            .store(profile.independent_timer, SeqCst);
        source.provider.reply_delay_ms.store(reply_delay_ms, SeqCst);
        *source.provider.stream_override.lock().unwrap() =
            Some(Box::new(move || stream_reply(MODEL, input)));
    }
    let (a, b) = f.sends();
    let bytes = &f.server.bytes;
    let initial = accepted(&f);
    let (rx, tx) = (bytes.read(), bytes.written());
    let phases = connections::Phases::read(&f.admin).await;
    let before = snapshot(&f.admin).await;
    let (stop, receiver) = tokio::sync::oneshot::channel();
    println!(
        "mixed pid={} loopback workers=1 suppliers=2 initial_slots=1 api_ceiling={} workspaces={} \
         samples={requests} sse={} json={} input={input} output=100 body_bytes={:?} \
         interval_ms={} supplier_delay_ms={reply_delay_ms} pool_changes={pool_changes} exports={}",
        std::process::id(),
        profile.api_ceiling,
        customers.len(),
        requests * 4 / 5,
        requests / 5,
        profile.body_bytes,
        profile.interval.as_millis(),
        readers.is_some()
    );
    let traffic = async {
        let owners = exercise(&f, profile, &mut customers).await;
        stop.send(()).unwrap();
        owners
    };
    let exports = async {
        if let Some((reader, peer)) = readers {
            usage_report_cases::export_during_traffic(&f, reader, peer, pool_changes).await;
        }
        Ok(())
    };
    // On rejection the export reader cannot reach its next send target.
    // Cancel that wait, but still finish sampling and surface the first error.
    let (outcome, connections) = tokio::join!(
        async { tokio::try_join!(traffic, exports) },
        sample_waits(&f.admin, receiver)
    );
    if outcome.is_err() {
        eprintln!("mixed stopped: {connections}");
    }
    report_connections(&f, initial);
    let ((mut owners, on_schedule), ()) = outcome.expect("mixed request failed");
    let after = snapshot(&f.admin).await;
    let counts = phases.finish(&f.admin).await;
    if profile.background != Background::None {
        assert_eq!(counts["report.open"], 2);
        assert_eq!(counts["report.export"], 18);
        assert_eq!(
            counts.get("report.change").copied(),
            pool_changes.then_some(4)
        );
    }
    let calls = after.report_calls - before.report_calls;
    match profile.background {
        Background::None => assert_eq!(calls, 0),
        // Two report opens and eighteen exports, with no owner writes.
        Background::Exports => assert_eq!(calls, 20),
        Background::PoolChangesAndExports => {
            assert!(calls >= 24, "missing concurrent SQL activity: {calls}");
        }
    }
    if calls > 0 {
        println!("mixed report_and_pool_sql_calls={calls}");
    }
    let network = (bytes.read() - rx, bytes.written() - tx);
    let (open, peak) = bytes.sockets();
    assert!(peak > 0 && peak >= open);
    let ids: Vec<_> = owners.keys().copied().collect();
    let (sent_a, sent_b) = f.sends();
    let sends = (sent_a - a, sent_b - b);
    assert_eq!(sends.0 + sends.1, requests);
    // Link the actual supplier observation to the client and the receipt,
    // even when multiple slots finish in a different order than they started.
    let mut pauses = HashMap::with_capacity(requests);
    for (source, count) in [(&f.a, sends.0), (&f.b, sends.1)] {
        let delays = std::mem::take(&mut *source.provider.reply_waits.lock().unwrap());
        assert_eq!(delays.len(), count);
        for (n, streaming, delay) in delays {
            assert!(n < requests);
            let entry = (source.item, streaming, delay);
            assert!(pauses.insert(n, entry).is_none(), "duplicate send {n}");
        }
    }
    let input = input as i64;
    let sale = input * 3 + 500;
    let receipts: Vec<(Uuid, Uuid, i64, Uuid, bool, i64)> = sqlx::query_as(
        "SELECT r.id,r.workspace_id,(extract(epoch FROM (r.claimed_at-r.started_at))*1000000)::bigint,
                a.item,r.streaming,v.valued_micro_usd::bigint
         FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
         JOIN relay_hosted.text_purchase_results v USING(attempt_id)
         WHERE r.id=ANY($1) AND r.execution='completed' AND r.accounting='settled'
           AND r.closed_at IS NOT NULL AND r.input_tokens=$2 AND r.output_tokens=100
           AND (v.input_tokens,v.cached_tokens,v.output_tokens)=(r.input_tokens,r.cached_tokens,r.output_tokens)
           AND v.valued_micro_usd<=a.bound_micro_usd
           AND (CASE WHEN r.streaming THEN r.cached_tokens=100 AND r.charged=$3::bigint-260
                     ELSE r.cached_tokens=0 AND r.charged=$3 END)
           AND (SELECT count(*) FROM relay_hosted.journal_transactions j WHERE j.request_id=r.id)=2",
    )
    .bind(&ids)
    .bind(input)
    .bind(sale)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(receipts.len(), requests);
    let mut claim_us = Vec::with_capacity(requests);
    let mut reply_us = Vec::with_capacity(requests);
    let mut outside_pause = Vec::with_capacity(requests);
    let (mut count_a, mut streams, mut purchases) = (0, 0, 0);
    for (id, workspace, elapsed, item, streaming, cost) in receipts {
        let (n, space, stream, duration) = owners.remove(&id).unwrap();
        assert_eq!((space, stream), (workspace, streaming));
        let (supplier, observed_stream, delay) = pauses.remove(&n).unwrap();
        assert_eq!((supplier, observed_stream), (item, streaming), "start {n}");
        let expected = if item == f.a.item {
            count_a += 1;
            input * 2 + 300 - i64::from(streaming) * 160
        } else {
            assert_eq!(item, f.b.item);
            input * 11 / 10 + 500 - i64::from(streaming) * 85
        };
        assert_eq!(cost, expected);
        reply_us.push(delay.as_micros());
        outside_pause.push(duration.checked_sub(delay).unwrap().as_micros());
        purchases += cost;
        streams += usize::from(streaming);
        claim_us.push(elapsed);
    }
    assert!(owners.is_empty() && pauses.is_empty());
    check_permits(&f, &ids, profile, claim_us.iter().sum()).await;
    assert_eq!((count_a, requests - count_a), sends);
    println!(
        "mixed supplier_wait_us={} supplier_wait_p50_p95_p99_us={:?}",
        reply_us.iter().sum::<u128>(),
        percentiles(reply_us),
    );
    println!(
        "mixed http_excluding_supplier_pause_p50_p95_p99_us={:?}",
        percentiles(outside_pause)
    );
    assert_eq!(streams, requests * 4 / 5);
    let charged = requests as i64 * sale - streams as i64 * 260;
    profile.audience.verify(&f, &customers, sale, charged).await;
    // Reconcile the independent supplier ledger and revenue postings, not
    // just the receipts. No untimed repair should be needed on a clean run.
    let totals: (i64, i64, bool, i64, i64) = sqlx::query_as(
        "SELECT sum(accounted_micro_usd)::bigint,sum(outstanding_micro_usd)::bigint,
                bool_or(unpriced),
                (SELECT sum(p.amount_micro_usd)::bigint FROM relay_hosted.journal_postings p
                 JOIN relay_hosted.ledger_accounts a ON a.id=p.account_id
                 WHERE a.account_kind='inference_revenue'),
                (SELECT count(*) FROM relay_hosted.text_requests WHERE closed_at IS NULL)
         FROM relay_hosted.text_purchase_periods",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(totals, (purchases, 0, false, charged, 0));
    let growth = after.storage - before.storage;
    assert!(connections.samples > 0 && after.calls > before.calls && growth.wal > 0);
    println!(
        "mixed reserve_to_claim_p50_p95_p99_us={:?} sends={sends:?} purchase_micro_usd={purchases} charged_micro_usd={charged} \
         {connections} \
         sql_calls={} sql_exec_ms={:.2} rx_bytes={} tx_bytes={} tcp_peak_open={peak} tcp_after_drain={open} \
         relation_growth_bytes={} \
         index_growth_bytes={} toast_growth_bytes={} wal_bytes={}",
        percentiles(claim_us),
        after.calls - before.calls,
        after.exec_ms - before.exec_ms,
        network.0,
        network.1,
        growth.total,
        growth.indexes,
        growth.toast,
        growth.wal,
    );
    check_routing(&f, profile).await;
    if profile.check_peak {
        assert!(on_schedule, "generator missed the peak arrival schedule");
    }
}
