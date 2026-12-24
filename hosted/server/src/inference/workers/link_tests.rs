use super::*;
use crate::inference::admission::Capacity;
use cost::Job;
use std::net::Ipv4Addr;

const TARGET: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

fn pulse(node: &Node, cpu: u8, network: u8, lag: u64) {
    node.refresh(
        &Snapshot::Detailed(LoadReport {
            version: env!("CARGO_PKG_VERSION").into(),
            host: zenith_relay_worker::HostStats {
                cpu: Some(cpu),
                memory: Some(30),
                ..Default::default()
            },
            pressure: Some(Pressure {
                network_pct: Some(network),
                ..Default::default()
            }),
            https: vec![TARGET],
            slots: 8,
            active: 0,
        }),
        Duration::from_millis(lag),
        &Control {
            slots: 8,
            enabled: true,
            updating: false,
            update: None,
        },
    );
}

// An in-memory link, not an outbound connection to the advertised target.
async fn node(pool: &Pool) -> Arc<Node> {
    let (local, remote) = tokio::io::duplex(65536);
    tokio::spawn(async move {
        let handler = hyper::service::service_fn(|req: Request<Incoming>| async move {
            assert_eq!(req.uri().path(), "/decode");
            req.into_body().collect().await.unwrap();
            Ok::<_, std::io::Error>(Response::new(Body::from("incorrect")))
        });
        let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
            .serve_connection(TokioIo::new(remote), handler)
            .await;
    });
    let (tx, driver) = http2::handshake(TokioExecutor::new(), TokioIo::new(local))
        .await
        .unwrap();
    tokio::spawn(driver);
    let node = Arc::new(Node::new(tx));
    pool.insert(Uuid::new_v4(), &node);
    node
}

#[tokio::test(start_paused = true)]
async fn resource_pressure_moves_only_new_work_and_a_tunnel_fault_is_destination_local() {
    let capacity = Capacity::default();
    capacity.sample_cpu(90);
    let pool = Pool::new(capacity);
    let a = node(&pool).await;
    let b = node(&pool).await;
    for _ in 0..4 {
        pulse(&a, 1, 0, 1);
        pulse(&b, 24, 0, 4);
    }
    let tunnel = pool.https(TARGET).unwrap();
    assert!(!a.idle() && b.idle());
    let job = Job::Buffer(524_288);
    for (cpu, network, lag) in [(89, 0, 1), (1, 96, 1), (1, 0, 190)] {
        pulse(&a, cpu, network, lag);
        let next = pool.reserve(job, false).unwrap();
        assert!(!a.idle() && !b.idle());
        next.complete();
        assert!(!a.idle() && b.idle());
        for _ in 0..4 {
            pulse(&a, 1, 0, 1);
        }
    }
    tunnel.fault();
    let replacement = pool.https(TARGET).unwrap();
    assert!(a.idle() && !b.idle());
    let upload = pool.reserve(job, false).unwrap();
    assert!(!a.idle());
    upload.complete();
    replacement.complete();
    assert!(a.idle() && b.idle());
}

#[tokio::test]
async fn bad_decode_penalizes_the_worker_only_after_verifying_the_client_input() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    let workers = Workers::new(Capacity::default()).unwrap();
    let node = node(&workers.pool).await;
    pulse(&node, 1, 0, 1);
    let mut headers = HeaderMap::new();
    headers.insert("content-encoding", "gzip".parse().unwrap());
    let raw = b"synthetic";
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(raw).unwrap();
    let encoded = Bytes::from(gzip.finish().unwrap());
    let hash = |bytes: &[u8]| hex::encode(digest(&SHA256, bytes)).parse().unwrap();
    let failed = || node.metrics(Load::default(), Duration::ZERO)["failed"].clone();
    headers.insert("x-relay-decoded-sha256", hash(b"bad digest"));
    assert!(workers.decode(&headers, encoded.clone()).await.is_none());
    headers.insert("x-relay-decoded-sha256", hash(raw));
    assert!(workers.decode(&headers, Bytes::from("bad")).await.is_none());
    assert_eq!(failed(), 0);
    assert_eq!(workers.decode(&headers, encoded).await.unwrap(), &raw[..]);
    assert_eq!(failed(), 1);
    assert!(node.idle());
    pulse(&node, 1, 0, 1);
    assert!(workers.pool.reserve(Job::Decode(64), false).is_none());
    assert!(workers.pool.reserve(Job::Decode(100_000), false).is_some());
}
