use super::*;

#[cfg(feature = "statement-metrics-tests")]
pub(crate) async fn export_readers(f: &Fixture, change_pool: bool) -> (Reader, Reader) {
    setup_reader(f).await;
    if change_pool {
        refund_race::owner_session(&f.admin).await;
    }
    let reader = Reader::new(f, f.space, 1).await;
    let peer = Reader::new(f, add_workspace(f).await.0, 2).await;
    (reader, peer)
}

#[cfg(feature = "statement-metrics-tests")]
async fn await_handoff(f: &Fixture) {
    // Reservations take the workspace wallet lock before pinning supply.
    // Once a new two-source hold has claimed, older A-only holds are visible
    // too. Let those claim before pausing A; never pause the HTTP generator.
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let ready: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT FROM relay_hosted.text_requests r
                     JOIN relay_hosted.source_serving_changes b ON b.source_id=$2 AND b.revision=2
                     WHERE r.workspace_id=$1 AND r.started_at>=b.changed_at AND b.action='resume'
                       AND r.claimed_at IS NOT NULL AND relay_hosted.text_supply_items(r) @> ARRAY[$3,$4]::uuid[]
                 ) AND NOT EXISTS (
                     SELECT FROM relay_hosted.text_requests r WHERE r.workspace_id=$1
                       AND r.execution='reserved' AND ($4=ANY(relay_hosted.text_supply_items(r))) IS NOT TRUE
                 )",
            )
            .bind(f.space)
            .bind(f.b.id)
            .bind(f.a.item)
            .bind(f.b.item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            if ready {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("no two-source claim or an A-only hold still needs a permit");
}

#[cfg(feature = "statement-metrics-tests")]
pub(crate) async fn export_during_traffic(
    f: &Fixture,
    reader: Reader,
    peer: Reader,
    change_pool: bool,
) {
    use supply_confirmation_race::serving_change;

    let (a, b) = f.sends();
    let sent = || {
        let (now_a, now_b) = f.sends();
        now_a + now_b - a - b
    };
    let await_sends = async |target| {
        tokio::time::timeout(Duration::from_secs(15), async {
            while sent() < target {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("mixed traffic stopped during exports");
    };
    await_sends(20).await;
    let report = id(&reader.start(24).await["report_id"]);
    let original = receipt_ids(&reader.download(report, "completed").await);
    assert!(!original.is_empty());
    let mut export_us = Vec::new();
    for source in [&f.b, &f.a] {
        let change = async |revision, action| {
            let result =
                serving_change(&reader.pool, source.id, Uuid::new_v4(), revision, action).await;
            assert_eq!(result, "applied");
        };
        let since = if change_pool {
            change(0, "pause").await;
            // Already issued permits may finish. Count only claims inside the pause.
            let time: String = sqlx::query_scalar("SELECT clock_timestamp()::text")
                .fetch_one(&f.admin)
                .await
                .unwrap();
            Some(time)
        } else {
            None
        };
        let start = sent();
        for step in 1..=4 {
            await_sends(start + 5 * step).await;
            let timer = std::time::Instant::now();
            let (download, denied) = tokio::join!(
                reader.download(report, "completed"),
                peer.download(report, "completed")
            );
            export_us.push(timer.elapsed().as_micros() as i64);
            assert_eq!(receipt_ids(&download), original);
            assert_eq!(denied["error"], "report_not_found");
        }
        let Some(since) = since else { continue };
        let (claims, forbidden): (i64, i64) = sqlx::query_as(
            "SELECT count(*),count(*) FILTER (WHERE p.item=$2)
             FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts p USING(attempt_id)
             WHERE r.claimed_at>$1::text::timestamptz AND r.workspace_id=$3",
        )
        .bind(since)
        .bind(source.item)
        .bind(f.space)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert!(claims > 0);
        assert_eq!(forbidden, 0);
        change(1, "resume").await;
        println!("pool change: claims={claims} paused_claims={forbidden}");
        if source.id == f.b.id {
            await_handoff(f).await;
        }
    }
    // Include settlements after the last batch of exports.
    await_sends(sent() + 5).await;
    let fresh = id(&reader.refresh(24).await["report_id"]);
    let current = receipt_ids(&reader.download(fresh, "completed").await);
    assert!(current.len() > original.len());
    assert!(original.iter().all(|id| current.contains(id)));
    println!(
        "mixed exports: pinned={} refreshed={} pair_p50_p95_p99_us={:?}",
        original.len(),
        current.len(),
        routing_histograms::percentiles(export_us),
    );
}

async fn purchase(f: &Fixture, n: usize) -> Uuid {
    let request = f.submit_model(&f.bearer, MODEL, &format!("export-{n}"), 1000, 100);
    let response = request.send().await.unwrap();
    let id = request_id(&response);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    id
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn filtered_exports_stay_pinned_while_live_purchases_settle() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 1).await;
    f.vault.revoke(f.a.id, Purpose::Provider, 1).await.unwrap();
    let mut settled = Vec::new();
    for n in 0..36 {
        settled.push(purchase(&f, n).await);
    }
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let pending = tokio::spawn(f.submit("export-pending", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();

    // Freeze the report with a real dispatch in flight, then finish it
    // between page reads. The cursor must still describe the original 36.
    let report = id(&reader.start(24).await["report_id"]);
    let filter = || Selection {
        execution: Some("completed"),
        ..Selection::default()
    };
    let first = reader.select(report, filter(), None, "page").await.unwrap();
    let cursor = id(&first["items"][31]["request_id"]);
    let original = reader.download(report, "completed").await;
    let expected: Vec<_> = settled.iter().rev().copied().collect();
    assert_eq!(receipt_ids(&original), expected);
    assert_eq!(page_ids(&first), expected[..33]);
    let in_flight = receipt_ids(&reader.download(report, "dispatched").await);
    assert_eq!(in_flight.len(), 1);
    gate.release.notify_one();
    let completed = pending.await.unwrap().unwrap();
    assert_eq!(request_id(&completed), in_flight[0]);
    f.verify_purchase(completed, f.b.item, 3500, 1600, "1600")
        .await;
    settled.push(in_flight[0]);

    for n in 36..48 {
        let (rid, json, csv, second) = tokio::join!(
            purchase(&f, n),
            reader.download(report, "completed"),
            reader.select(report, filter(), None, "export"),
            reader.select(report, filter(), Some(cursor), "page"),
        );
        settled.push(rid);
        let (csv, second) = (csv.unwrap(), second.unwrap());
        assert_eq!(receipt_ids(&json), expected);
        assert_eq!(first["totals"], csv["totals"]);
        assert_eq!(second["totals"], csv["totals"]);
        assert_eq!(page_ids(&csv), expected);
        assert_eq!(page_ids(&second), expected[32..]);
    }
    let prior = reader.download(report, "dispatched").await;
    assert_eq!(receipt_ids(&prior), in_flight);
    assert!(prior["items"][0]["diagnostic"].is_null());
    let fresh = id(&reader.refresh(24).await["report_id"]);
    let latest = reader.download(fresh, "completed").await;
    settled.reverse();
    assert_eq!(receipt_ids(&latest), settled);
    assert_eq!(f.sends(), (0, settled.len()));
    let count = settled.len() as i64;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500 * count, 1 + 2 * count).await;
}
