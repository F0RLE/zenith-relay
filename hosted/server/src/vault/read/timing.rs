//! Isolate the time a route read borrows the vault connection. The file
//! control uses the same generations under a shared lock, without SQL.
use super::*;
use crate::{db, test_cluster::Cluster};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const ORIGIN: &str = "https://relay.example";
const ENDPOINT: &str = "https://supplier.example/v1";
const PROXY: &[u8] = b"http://127.0.0.1:19111/";
const WARM: usize = 16;
const RUN: usize = 256;

fn percentiles(mut times: Vec<Duration>) -> [u128; 3] {
    assert_eq!(times.len(), RUN);
    times.sort_unstable();
    [50, 95, 99].map(|p| times[(RUN * p).div_ceil(100) - 1].as_micros())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; run alone"]
async fn connection_hold_and_file_cost() {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&admin, ORIGIN).await.unwrap();
    let vault = Vault::local_fixture(&cluster, &admin, ORIGIN).await;
    let id = Uuid::new_v4();
    vault
        .put(id, Purpose::Provider, 0, b"fixture")
        .await
        .unwrap();
    vault.put(id, Purpose::Proxy, 0, PROXY).await.unwrap();

    // A single, pre-opened connection, no background clients. Measure
    // checkout after the pool's liveness probe through return after COMMIT.
    let start = Arc::new(Mutex::new(None::<Instant>));
    let started = start.clone();
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            assert!(started.lock().unwrap().replace(Instant::now()).is_none());
            Box::pin(async { Ok(true) })
        })
        .after_release(move |_, _| {
            if let Some(t) = start.lock().unwrap().take() {
                send.try_send(t.elapsed()).unwrap();
            }
            Box::pin(async { Ok(true) })
        })
        .connect(&cluster.dsn("test_vault"))
        .await
        .unwrap();
    let reader = Vault {
        pool,
        ..vault.clone()
    };
    for proxied in [false, true] {
        let mut held = Vec::with_capacity(RUN);
        let mut total = Vec::with_capacity(RUN);
        for i in 0..WARM + RUN {
            let t = Instant::now();
            let data = reader
                .read_source(id, ENDPOINT, 1, proxied.then_some(1))
                .await
                .unwrap();
            let elapsed = t.elapsed();
            assert_eq!(data.provider.as_slice(), b"fixture");
            assert_eq!(data.proxy_tag.is_some(), proxied);
            let duration = tokio::time::timeout(Duration::from_secs(2), receive.recv())
                .await
                .unwrap()
                .unwrap();
            if i >= WARM {
                held.push(duration);
                total.push(elapsed);
            }
        }
        let files = files_only(&vault, id, proxied).await;
        println!(
            "vault_read proxied={proxied} n={RUN} p50_p95_p99_us hold={:?} read={:?} files={:?}",
            percentiles(held),
            percentiles(total),
            percentiles(files)
        );
    }
}

async fn files_only(vault: &Vault, id: Uuid, proxied: bool) -> Vec<Duration> {
    let mut tx = lock(&vault.pool, false).await.unwrap();
    let mut slots = Vec::new();
    for purpose in [Purpose::Provider, Purpose::Proxy] {
        let slot = vault.slot(&mut tx, id, purpose).await.unwrap().unwrap();
        slots.push((purpose, slot));
        if !proxied {
            break;
        }
    }
    let mut times = Vec::with_capacity(RUN);
    for i in 0..WARM + RUN {
        let t = Instant::now();
        vault.verify_marker().unwrap();
        for (purpose, slot) in &slots {
            let _ = slot.unseal(&vault.files, id, *purpose).unwrap();
        }
        if i >= WARM {
            times.push(t.elapsed());
        }
    }
    tx.commit().await.unwrap();
    times
}
