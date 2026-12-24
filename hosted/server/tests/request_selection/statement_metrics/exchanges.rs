//! Separate diagnostic: never put an extra loopback hop in a latency baseline.
//! Count request-to-reply direction changes per socket, not packets or SQL
//! statements. No decoding, recording or logging of connection contents.
use super::*;
use socket_bytes::BytesTransferred;
use std::{
    io::ErrorKind,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

mod selection;
mod trace;

struct Observer {
    port: u16,
    traffic: BytesTransferred,
    resets: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Observer {
    async fn start(cluster: &Cluster) -> Self {
        Self::listen(cluster, None).await
    }

    async fn listen(cluster: &Cluster, trace: Option<Arc<trace::Trace>>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let target = cluster.pg_port;
        let traffic = BytesTransferred::default();
        let meter = traffic.clone();
        let resets = Arc::new(AtomicUsize::new(0));
        let failures = resets.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    Some(done) = connections.join_next() => done.unwrap(),
                    accepted = listener.accept() => {
                        let (client, _) = accepted.unwrap();
                        client.set_nodelay(true).unwrap();
                        let mut client = meter.wrap(client);
                        let failures = failures.clone();
                        let trace = trace.clone();
                        connections.spawn(async move {
                            let mut db = TcpStream::connect(("127.0.0.1", target)).await.unwrap();
                            db.set_nodelay(true).unwrap();
                            let result = match trace {
                                Some(t) => t.forward(&mut client, &mut db).await,
                                None => copy_bidirectional(&mut client, &mut db).await.map(|_| ()),
                            };
                            // On Windows a peer closing after Terminate can reset
                            // the socket. Never bring down the other connections.
                            if let Err(error) = result {
                                assert!(matches!(error.kind(), ErrorKind::ConnectionReset
                                    | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe),
                                    "SQL observation failed: {error}");
                                failures.fetch_add(1, Relaxed);
                            }
                        });
                    }
                }
            }
        });
        Self {
            port,
            traffic,
            resets,
            task,
        }
    }

    fn snapshot(&self) -> [usize; 4] {
        assert!(!self.task.is_finished(), "SQL observer stopped");
        [
            self.traffic.exchanges(),
            self.traffic.accepted(),
            self.traffic.read(),
            self.traffic.written(),
        ]
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn wait_for_return(pool: &PgPool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while pool.num_idle() != pool.size() as usize {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pool did not finish synchronizing");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn prepared_installation_check() {
    let mut f = measured_fixture(1000).await;
    // Only this new connection passes through the observer. Measure the actual
    // guard without a request, a pool checkout or a worker heartbeat.
    let meter = Observer::start(&f._cluster).await;
    f._cluster.measured_ports = Some([f._cluster.pg_port, meter.port, f._cluster.pg_port]);
    let mut conn = sqlx::PgConnection::connect(&f._cluster.dsn("route_vault"))
        .await
        .unwrap();
    let execution = || {
        sqlx::query_as::<_, (i64, f64)>(
            "SELECT sum(calls)::bigint, sum(total_exec_time)
             FROM metrics.pg_stat_statements(false)
             WHERE toplevel AND userid='route_vault'::regrole",
        )
        .fetch_one(&f.admin)
    };
    for _ in 0..WARMUP {
        db::check_installation(&mut conn, ORIGIN).await.unwrap();
    }
    let (calls, ms) = execution().await.unwrap();
    let before = meter.snapshot();
    for _ in 0..SAMPLE {
        db::check_installation(&mut conn, ORIGIN).await.unwrap();
    }
    let after = meter.snapshot();
    let (total, elapsed) = execution().await.unwrap();
    let [turns, opened, sent, received] = std::array::from_fn(|i| after[i] - before[i]);
    assert_eq!(total - calls, SAMPLE as i64);
    assert_eq!((turns, opened, meter.resets.load(Relaxed)), (SAMPLE, 0, 0));
    println!(
        "installation_wire samples={SAMPLE} exchanges={turns} bytes_to_pg={sent} \
         bytes_from_pg={received} sql_exec_ms={:.3}",
        elapsed - ms
    );
    // Allow framing and statement IDs, but not a list of checksums per call.
    assert!(sent <= SAMPLE * (ORIGIN.len() + 256), "{sent} bytes");
    conn.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn inference_vault_reuses_fresh_connections_and_checks_idle_ones() {
    let mut cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster.create_logins(&admin, &["route_vault"]).await;
    let meter = Observer::start(&cluster).await;
    cluster.measured_ports = Some([cluster.pg_port, meter.port, cluster.pg_port]);
    let mut config = fixture_config();
    config.database.max_connections = 1;
    let pool = db::connect_inference(&config, &cluster.dsn("route_vault"))
        .await
        .unwrap();
    let identity = "SELECT pg_backend_pid(), current_user::text";
    let (backend, role): (i32, String) = sqlx::query_as(identity).fetch_one(&pool).await.unwrap();
    assert_eq!(role, "route_vault");
    for (idle, expected) in [(false, 0), (true, 1)] {
        // Exclude SQLx's synchronization when the previous borrow ends.
        wait_for_return(&pool).await;
        if idle {
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
        let before = meter.snapshot()[0];
        let mut connection = pool.acquire().await.unwrap();
        assert_eq!(meter.snapshot()[0] - before, expected);
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        assert_eq!(pid, backend);
    }

    // Only the synthetic session above is disconnected. No request or
    // transaction may be retried to hide a lost connection.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1, 2000)")
        .bind(backend)
        .fetch_one(&admin)
        .await
        .unwrap();
    assert!(terminated);
    let (replacement, role): (i32, String) =
        sqlx::query_as(identity).fetch_one(&pool).await.unwrap();
    assert_ne!(replacement, backend);
    assert_eq!(role, "route_vault");
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_json_database_exchanges() {
    measure(false).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn funded_proxied_json_database_exchanges() {
    measure(true).await;
}

async fn measure(proxied: bool) {
    let mut cluster = Cluster::with_statement_metrics();
    let worker = Observer::start(&cluster).await;
    let vault = Observer::start(&cluster).await;
    cluster.measured_ports = Some([worker.port, vault.port, cluster.pg_port]);
    let f = instrument(cluster, 1000).await;
    let path = if proxied {
        let proxy = Source::new().await;
        let supplier = proxy_capacity_cases::stock_proxied(&f, &proxy).await;
        Some((proxy, supplier))
    } else {
        None
    };

    // One batch vs three individual waits on the same connection. Use the
    // vault role, not the worker pool with its background heartbeat.
    let mut control = sqlx::PgConnection::connect(&f._cluster.dsn("route_vault"))
        .await
        .unwrap();
    let first = vault.snapshot()[0];
    sqlx::raw_sql("SELECT 1; SELECT 1; SELECT 1")
        .execute(&mut control)
        .await
        .unwrap();
    let batch = vault.snapshot()[0];
    for _ in 0..3 {
        sqlx::raw_sql("SELECT 1")
            .execute(&mut control)
            .await
            .unwrap();
    }
    assert_eq!((batch - first, vault.snapshot()[0] - batch), (1, 3));

    for n in 0..WARMUP {
        submit(&f, n).await;
    }
    let observers = [&worker, &vault];
    let phases = connections::Phases::read(&f.admin).await;
    let before = snapshot(&f.admin).await;
    let initial = observers.map(Observer::snapshot);
    let resets = observers.map(|o| o.resets.load(Relaxed));
    for n in WARMUP..WARMUP + SAMPLE {
        submit(&f, n).await;
    }
    let after = snapshot(&f.admin).await;
    let mut total = 0;
    assert_eq!(after.report_calls, before.report_calls);
    let vault_calls = after.vault_calls - before.vault_calls;
    // BEGIN, shared lock, route plus its required slots, COMMIT. Adding a
    // proxy to the same route must not cause a fifth statement per request.
    assert_eq!(vault_calls, 4 * SAMPLE as i64);
    let worker_calls = after.calls - before.calls - vault_calls;
    let roles = [("worker", worker_calls), ("vault", vault_calls)];
    for (((role, calls), observer), start) in roles.into_iter().zip(observers).zip(initial) {
        let end = observer.snapshot();
        let [turns, opened, sent, received] = std::array::from_fn(|i| end[i] - start[i]);
        assert!(calls >= SAMPLE as i64 && turns >= SAMPLE && sent > 0 && received > 0);
        if role == "vault" {
            // Allow idle probes, but not a redundant ping on every warm read.
            assert!(turns < vault_calls as usize + 2 * SAMPLE, "{turns}");
        }
        total += turns;
        println!(
            "sql_wire role={role} statements={calls} exchanges={turns} new_connections={opened} \
             bytes_to_pg={sent} bytes_from_pg={received}"
        );
    }
    assert_eq!(observers.map(|o| o.resets.load(Relaxed)), resets);
    let counts = phases.finish(&f.admin).await;
    for phase in [
        "worker.access",
        "worker.reserve",
        "worker.quote",
        "worker.claim",
        "worker.capture",
        "worker.settle",
        "vault.shared_lock",
        "vault.route",
    ] {
        assert_eq!(counts.get(phase), Some(&(SAMPLE as i64)), "{phase}");
    }
    // Keep the calibration session idle throughout the measurement. Its
    // shutdown must not contribute a write or reset to the measured span.
    control.close().await.unwrap();
    let (a, b) = f.sends();
    let starts = WARMUP + SAMPLE;
    if let Some((proxy, supplier)) = path {
        assert_eq!((a, b), (0, 0));
        assert_eq!(supplier.provider.sends.load(SeqCst), 0);
        assert_eq!(proxy.provider.sends.load(SeqCst), starts);
        println!("tcp_proxy accepted={}", proxy.listener.bytes.accepted());
    } else {
        assert_eq!(a + b, starts);
    }
    let count = starts as i64;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 800 * count, 1 + 2 * count).await;
    assert!(after.calls > before.calls);
    println!(
        "sql_wire proxied={proxied} samples={SAMPLE} statements={} exchanges={total} per_start={:.3}",
        after.calls - before.calls,
        total as f64 / SAMPLE as f64
    );
}
