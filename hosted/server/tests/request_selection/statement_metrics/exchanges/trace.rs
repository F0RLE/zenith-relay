//! Attribution only. Holding back a reply for the sampler changes latency.
use super::*;
use socket_bytes::SocketBytes;
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
pub(super) struct Trace {
    admin: OnceLock<PgPool>,
    counts: Mutex<BTreeMap<String, usize>>,
}

impl Trace {
    // The sequential fixture sends small, non-pipelined commands. Before
    // releasing the first reply byte SQLx cannot yet start its next command.
    // Ask PostgreSQL for the label on this particular socket, not the latest
    // query by the role (which may also be sending a heartbeat).
    pub(super) async fn forward(
        &self,
        client: &mut SocketBytes<TcpStream>,
        db: &mut TcpStream,
    ) -> std::io::Result<()> {
        let port = i32::from(db.local_addr()?.port());
        let mut previous = None;
        let (mut request, mut response) = ([0; 8192], [0; 8192]);
        loop {
            tokio::select! {
                n = client.read(&mut request) => {
                    let n = n?;
                    if n == 0 { return Ok(()); }
                    db.write_all(&request[..n]).await?;
                }
                n = db.read(&mut response) => {
                    let n = n?;
                    if n == 0 { return Ok(()); }
                    if client.awaiting_reply() && let Some(admin) = self.admin.get() {
                        let (phase, start): (String, Option<i64>) = sqlx::query_as(
                            "SELECT metrics.phase(usename,query),
                                    (extract(epoch FROM query_start)*1e6)::bigint
                             FROM pg_stat_activity WHERE client_port=$1
                               AND usename IN ('route_worker','route_vault','report_reader')",
                        )
                        .bind(port)
                        .fetch_optional(admin)
                        .await
                        .unwrap()
                        .unwrap_or_else(|| ("connecting".to_owned(), None));
                        // Pool synchronization can exchange bytes without a new
                        // SQL statement. Do not charge it as a second execution.
                        let label = if start == previous {
                            format!("after:{phase}")
                        } else {
                            phase
                        };
                        previous = start;
                        *self.counts.lock().unwrap().entry(label).or_default() += 1;
                    }
                    client.write_all(&response[..n]).await?;
                }
            }
        }
    }
}

async fn traced_fixture() -> (Fixture, Observer, Arc<Trace>) {
    let mut cluster = Cluster::with_statement_metrics();
    let trace = Arc::new(Trace::default());
    let meter = Observer::listen(&cluster, Some(trace.clone())).await;
    cluster.measured_ports = Some([meter.port; 3]);
    let f = instrument(cluster, 1000).await;
    trace.admin.set(f.admin.clone()).unwrap();
    (f, meter, trace)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn warmed_http_and_report_turns_by_phase() {
    let (f, meter, trace) = traced_fixture().await;
    let (reader, _peer) = usage_report_cases::export_readers(&f, false).await;
    for n in 0..WARMUP {
        submit(&f, n).await;
    }
    let report = async || {
        let report = reader.start(24).await;
        let id = report["report_id"].as_str().unwrap().parse().unwrap();
        let export = reader.download(id, "completed").await;
        assert!(!export["items"].as_array().unwrap().is_empty());
    };
    report().await;
    wait_for_return(&reader.pool).await;
    wait_for_return(&f.worker).await;

    const TURNS: usize = 8;
    let phases = connections::Phases::read(&f.admin).await;
    trace.counts.lock().unwrap().clear();
    let initial = meter.snapshot();
    let resets = meter.resets.load(Relaxed);
    for n in WARMUP..WARMUP + TURNS {
        submit(&f, n).await;
        wait_for_return(&f.worker).await;
        report().await;
        wait_for_return(&reader.pool).await;
    }
    let end = meter.snapshot();
    let counts = trace.counts.lock().unwrap().clone();
    let commands = phases.finish(&f.admin).await;
    let exchanges = end[0] - initial[0];
    println!("wire_phases requests={TURNS} reports={TURNS} exchanges={exchanges} paths={counts:?}");
    assert_eq!(end[1], initial[1], "new session during warm trace");
    assert_eq!(meter.resets.load(Relaxed), resets);
    assert_eq!(counts.values().sum::<usize>(), exchanges);
    for phase in [
        "worker.access",
        "worker.reserve",
        "worker.quote",
        "worker.claim",
        "worker.capture",
        "worker.settle",
        "vault.begin",
        "vault.shared_lock",
        "vault.route",
        "vault.commit",
        "report.open",
        "report.export",
    ] {
        assert_eq!(commands.get(phase), Some(&(TURNS as i64)), "{phase}");
        assert_eq!(counts.get(phase), Some(&TURNS), "{phase}");
    }
    let total = (WARMUP + TURNS) as i64;
    let (a, b) = f.sends();
    assert_eq!(a + b, total as usize);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 800 * total, 1 + 2 * total).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn parked_stream_turns_by_phase() {
    use text_stream_fixture::{StreamWriter, completed_stream, qualifier, qualify, usage};
    let (f, meter, trace) = traced_fixture().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(held.claim(&f, f.a.id, f.a.item, 1).await);
    let stream = StreamWriter::arm(&f.a, "text/event-stream");
    let expected = completed_stream(MODEL, usage(1000, 100, 100));
    stream.write(expected.clone());
    drop(stream);

    // Parse/Describe can change query_start before the first execution.
    // Use completed statements on the unmetered fixture connection as the
    // boundary, then let SQLx finish returning the worker connection.
    let wait_for_quotes = async |initial: &connections::Phases, n: i64| {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let now = connections::Phases::read(&f.admin).await;
                if now.calls("worker.listen") > 0
                    && now.calls("worker.quote") >= initial.calls("worker.quote") + n
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            wait_for_return(&f.worker).await;
        })
        .await
        .expect("no repeated quote while waiting for the only stream route");
        assert_eq!(f.sends(), (1, 0), "qualification only");
    };
    let startup = connections::Phases::read(&f.admin).await;
    let queued = tokio::spawn(text_stream_fixture::submit(&f, "wire-queue").send());
    wait_for_quotes(&startup, 1 + i64::from(f.worker.size())).await;
    let phases = connections::Phases::read(&f.admin).await;
    trace.counts.lock().unwrap().clear();
    let before = meter.snapshot();
    let resets = meter.resets.load(Relaxed);
    wait_for_quotes(&phases, 2).await;
    let after = meter.snapshot();
    let counts = trace.counts.lock().unwrap().clone();
    let commands = phases.finish(&f.admin).await;
    let exchanges = after[0] - before[0];
    println!("wire_queue exchanges={exchanges} paths={counts:?}");
    assert_eq!(after[1], before[1], "new session during recheck");
    assert_eq!(meter.resets.load(Relaxed), resets);
    assert_eq!(counts.values().sum::<usize>(), exchanges);
    assert_eq!(commands["worker.quote"], counts["worker.quote"] as i64);
    for phase in commands.keys() {
        assert!(
            matches!(phase.as_str(), "worker.quote" | "worker.pulse"),
            "{phase}"
        );
    }

    // The separate blocker and the queued client must each settle once.
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    let reply = queued.await.unwrap().unwrap();
    assert_eq!(reply.status(), 200);
    let id = request_id(&reply);
    assert_eq!(reply.bytes().await.unwrap(), expected);
    verify_receipt(&f.admin, id, f.a.item, 3240, 2300, "2140").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500 - 3240, 5).await;
    assert_eq!(f.sends(), (2, 0));
}
