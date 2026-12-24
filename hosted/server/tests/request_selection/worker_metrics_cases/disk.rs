use super::*;
use crate::text_stream_fixture::{
    StreamWriter, delta, qualifier, qualify, read_prefix, response_event, submit, usage,
};
use inference::FixtureDisk;
use tokio::sync::watch;

// Observe the actual admission loop, not the time since the value was sent.
async fn observe(
    f: &Fixture,
    disk: &watch::Sender<FixtureDisk>,
    used_pct: u8,
    free_mib: u64,
    paused: bool,
    stopped: bool,
) {
    disk.send(FixtureDisk::fixture(used_pct, free_mib).unwrap())
        .unwrap();
    let gauge = format!("relay_hosted_disk_used_percent {used_pct}\n");
    timeout(Duration::from_secs(12), async {
        loop {
            let metrics = scrape(f, &f.server.url).await;
            if metrics.contains(&gauge) {
                assert_eq!(writes_paused(&metrics), paused);
                let limit = request_limit(&metrics);
                if stopped || limit > 0 {
                    assert_eq!(limit == 0, stopped);
                    eprintln!(
                        "disk used_pct={used_pct} free_mib={free_mib} paused={paused} limit={limit}"
                    );
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("disk did not reach {used_pct}% / {free_mib} MiB"));
}

async fn refused_without_hold(f: &Fixture) {
    let before = (effects(f).await, f.sends());
    let response = f.submit("disk-contender", 1000, 100).send().await.unwrap();
    assert_eq!(response.status(), 429);
    assert!(!response.headers().contains_key("x-request-id"));
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "relay_capacity"
    );
    assert_eq!((effects(f).await, f.sends()), before);
}

async fn controlled_worker() -> (Fixture, watch::Sender<FixtureDisk>) {
    let mut f = Fixture::new().await;
    let (disk, receiver) = watch::channel(FixtureDisk::fixture(79, 256).unwrap());
    let router = |origin| {
        inference::router(
            f.worker.clone(),
            origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            inference::WorkerOptions {
                fixture_disk: Some(receiver.clone()),
                ..Default::default()
            },
        )
    };
    assert_eq!(
        router("https://relay.example").await.err(),
        Some("fixture disk requires a loopback origin")
    );
    f.server = Listener::start(router(ORIGIN).await.unwrap()).await;
    observe(&f, &disk, 79, 256, false, false).await;
    (f, disk)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pressure_preserves_inflight_settlement_and_recovers_on_the_same_worker() {
    let (f, disk) = controlled_worker().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    observe(&f, &disk, 80, 4096, true, false).await;
    let wire = StreamWriter::arm(&f.a, "text/event-stream");
    let mut reply = submit(&f, "disk-inflight").send().await.unwrap();
    assert_eq!(reply.status(), 200);
    let id = request_id(&reply);
    let created = response_event("in_progress", 0, Value::Null);
    wire.write(created.clone());
    wire.write(delta(1));
    read_prefix(&mut reply, &[created.as_ref(), &delta(1)].concat()).await;

    observe(&f, &disk, 90, 4096, true, true).await;
    refused_without_hold(&f).await;
    wire.write(response_event("failed", 2, usage(1000, 100, 5)));
    text_stream_cases::assert_error(&reply.bytes().await.unwrap(), "relay_upstream_failed", 3);
    check_diagnostic(&f, &f.server.url, id, "upstream_terminal", true).await;
    verify_receipt(&f.admin, id, f.a.item, 2765, 2300, "1855").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2765, 3).await;
    assert_eq!(f.sends(), (2, 0));

    observe(&f, &disk, 89, 4096, true, false).await;
    observe(&f, &disk, 69, 255, true, false).await;
    observe(&f, &disk, 68, 64, true, false).await;
    observe(&f, &disk, 67, 63, true, true).await;
    refused_without_hold(&f).await;
    observe(&f, &disk, 66, 256, false, false).await;

    let wire = StreamWriter::arm(&f.a, "text/event-stream");
    let reply = submit(&f, "disk-after-recovery").send().await.unwrap();
    let id = request_id(&reply);
    wire.write(response_event("in_progress", 0, Value::Null));
    wire.write(delta(1));
    wire.write(response_event("failed", 2, usage(1000, 100, 5)));
    let _ = reply.error_for_status().unwrap().bytes().await.unwrap();
    text_claim_fixture::wait_for_diagnostic_link(&f.admin, id, "upstream_terminal", true).await;
    verify_receipt(&f.admin, id, f.a.item, 2765, 2300, "1855").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2 * 2765, 5).await;
    assert_eq!(f.sends(), (3, 0));
}

async fn dialog_turn(f: &Fixture, n: u64) -> Uuid {
    let response = f
        .submit_model(&f.bearer, MODEL, &format!("disk-queue-{n}"), 100, 100)
        .header("x-session-id", "fixture-disk-queue")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "turn {n}");
    let id = request_id(&response);
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["status"], "completed");
    assert_eq!(body["output"][0]["content"][0]["text"], "OK");
    id
}

async fn settled(f: &Fixture, count: u64) {
    let (a, b) = f.sends();
    assert_eq!((a + b) as u64, count);
    let count = count as i64;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 800 * count, 1 + 2 * count).await;
    let (_, _, _, closed, applied) = effects(f).await;
    assert_eq!((closed, applied), (count, count));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone with RELAY_TEST_PG_BIN"]
async fn full_queue_then_disk_pause_preserve_accounting_and_count_every_skip() {
    let (f, disk) = controlled_worker().await;
    // Block only optional writes. Use the actual queue and SQL lock timeout.
    let mut lock = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.conversation_samples IN SHARE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut count = 0;
    loop {
        for _ in 0..16 {
            count += 1;
            dialog_turn(&f, count).await;
        }
        let metrics = scrape(&f, &f.server.url).await;
        assert!(!writes_paused(&metrics));
        if incomplete(&metrics, "queue") > 0 {
            break;
        }
        assert!(count < 512, "fixture did not outpace the blocked writer");
    }
    settled(&f, count).await;
    observe(&f, &disk, 80, 4096, true, false).await;
    let [rejected, unconfirmed, paused] = timeout(Duration::from_secs(3), async {
        loop {
            let metrics = scrape(&f, &f.server.url).await;
            let counts = ["queue", "unconfirmed", "paused"].map(|r| incomplete(&metrics, r));
            let sum: u64 = counts.iter().sum();
            assert!(sum <= count);
            if sum == count {
                break counts;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("each turn must have exactly one recorded skip");
    assert!(rejected > 0 && unconfirmed > 0 && paused > 0);
    eprintln!("disk turns={count} queue={rejected} unconfirmed={unconfirmed} paused={paused}");
    lock.rollback().await.unwrap();
    observe(&f, &disk, 79, 4096, false, false).await;
    let id = dialog_turn(&f, count + 1).await;
    settled(&f, count + 1).await;
    timeout(Duration::from_secs(3), async {
        loop {
            let ids: Vec<Uuid> =
                sqlx::query_scalar("SELECT request_id FROM relay_hosted.conversation_samples")
                    .fetch_all(&f.admin)
                    .await
                    .unwrap();
            if !ids.is_empty() {
                assert_eq!(ids, [id]);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("optional writes did not resume");
}
