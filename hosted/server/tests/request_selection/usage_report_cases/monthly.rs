//! Bounded query-plan control, not a capacity or financial-history generator.
use super::*;
use std::time::Instant;

const BUSY: i32 = 43_200;
const QUIET: i32 = 720;

async fn history(f: &Fixture, key: Uuid, count: i32) {
    // Leave one hour for setup. The closed, unsent rows do not invent
    // purchases, supplier usage or money. A funded control follows separately.
    let inserted = sqlx::query(
        "INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,
            input_tag,send_tag,input_bound,output_bound,held,started_at,claim_by,close_by,
            execution,accounting,closed_at,basis,charged)
         SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,100,100,0,stamp,
            stamp+interval '30 seconds',stamp+interval '65 seconds',
            'failed','released',stamp,'not_sent',0
         FROM relay_hosted.customer_keys k CROSS JOIN generate_series(1,$3::integer) n
         CROSS JOIN LATERAL (SELECT now()-interval '719 hours'*n/$3 AS stamp) s
         WHERE k.id=$2",
    )
    .bind(f.offer)
    .bind(key)
    .bind(count)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(inserted.rows_affected(), count as u64);
}

#[tokio::test]
#[ignore = "isolated PostgreSQL 16; run alone"]
async fn rolling_month_observes_one_funded_request_before_and_after_settlement() {
    let f = Fixture::new().await;
    let owner = owner_usage_cases::owner(&f).await;
    let reader = Reader::new(&f, f.space, 1).await;
    history(&f, f.key, BUSY).await;
    periods::drain_with_budget(&f.admin, &reader.pool, 2 * 720 + 128).await;
    sqlx::raw_sql("ANALYZE relay_hosted.text_requests; ANALYZE relay_hosted.usage_periods")
        .execute(&f.admin)
        .await
        .unwrap();
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let reply = tokio::spawn(f.submit("live-month", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    let read = async |state: &str| {
        let start = Instant::now();
        let report = id(&reader.refresh(720).await["report_id"]);
        let (overview, page) = tokio::join!(
            reader.read(report, None, None, None, true),
            reader.read(report, None, None, None, false),
        );
        let customer = page.unwrap();
        let middle = Instant::now();
        let admin: Value = sqlx::query_scalar(
            "SELECT relay_hosted.owner_request_page($1,$2,720,NULL,NULL,NULL,NULL,false)",
        )
        .bind(ORIGIN)
        .bind(owner_usage_cases::TAG)
        .fetch_one(&owner)
        .await
        .unwrap();
        eprintln!(
            "rolling month {state}: customer_read_us={} owner_read_us={}",
            (middle - start).as_micros(),
            middle.elapsed().as_micros()
        );
        assert_eq!(customer["totals"], overview.unwrap()["totals"]);
        assert_eq!(customer["totals"]["requests"], BUSY + 1);
        assert_eq!(admin["totals"]["requests"], (BUSY + 1).to_string());
        let spend = if state == "held" { "0" } else { "3500" };
        for view in [&customer, &admin] {
            assert_eq!(view["totals"]["spend_micro_usd"], spend);
            assert_eq!(view["items"][0]["accounting"], state);
            assert_eq!(view["items"][0]["hold_micro_usd"], "3500");
        }
        let first = page_ids(&customer)[0];
        assert_eq!(admin["items"][0]["request_id"], json!(first));
        first
    };
    let first = read("held").await;
    gate.release.notify_one();
    let response = reply.await.unwrap().unwrap();
    assert_eq!(request_id(&response), first);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    assert_eq!(read("settled").await, first);
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
}

// EXPLAIN the inlined live-page branch, not just a call to the PL/pgSQL
// wrapper. Avoid printing literals, plans or request identifiers.
async fn page_plan(f: &Fixture, report: Uuid, pass: &str) {
    let plan: Value = sqlx::query_scalar(
        "EXPLAIN (ANALYZE, BUFFERS, TIMING OFF, FORMAT JSON)
         SELECT p.* FROM relay_hosted.usage_reports h
         CROSS JOIN LATERAL (
            SELECT r.request_id,r.started_at,r.saved
            FROM relay_hosted.usage_report_live(h,NULL,h.as_of-interval '720 hours',
                h.as_of,NULL,NULL,NULL) r
            ORDER BY r.started_at DESC,r.request_id DESC LIMIT 33
         ) p WHERE h.id=$1",
    )
    .bind(report)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let root = &plan[0]["Plan"];
    assert_eq!(root["Actual Rows"], 33);
    let mut nodes = vec![root];
    let mut history = Vec::new();
    while let Some(node) = nodes.pop() {
        if node["Relation Name"] == "text_requests" || node["Index Name"] == "text_history" {
            history.push((
                node["Node Type"].as_str().unwrap(),
                node["Index Name"].as_str(),
                node["Actual Rows"].as_u64().unwrap(),
            ));
        }
        if let Some(children) = node["Plans"].as_array() {
            nodes.extend(children);
        }
    }
    assert!(!history.is_empty(), "missing inlined history plan");
    eprintln!(
        "monthly live_page={pass} history={history:?} shared_hits={} reads={} temp_writes={} exec_ms={}",
        root["Shared Hit Blocks"],
        root["Shared Read Blocks"],
        root["Temp Written Blocks"],
        plan[0]["Execution Time"]
    );
}

async fn read_month(reader: &Reader, key: Uuid, pass: &str) -> (Uuid, Vec<Uuid>) {
    let start = Instant::now();
    let report = id(&reader.refresh(720).await["report_id"]);
    let opened = Instant::now();
    let overview = reader.read(report, None, None, None, true).await.unwrap();
    let chart = Instant::now();
    let page = reader.read(report, None, None, None, false).await.unwrap();
    let first = Instant::now();
    let cached = reader.read(report, None, None, None, true).await.unwrap();
    let repeated = Instant::now();
    assert_eq!(overview, cached);
    assert_eq!(overview["keys"].as_array().unwrap().len(), 1);
    assert_eq!(id(&overview["keys"][0]["id"]), key);
    assert_eq!(page["totals"], overview["totals"]);
    assert_eq!(page["totals"]["requests"], BUSY + 1);
    assert_eq!(page["totals"]["spend_micro_usd"], "3500");
    assert_eq!(page["totals"]["unsettled"], 0);
    assert_eq!(page["totals"]["completed"], 1);
    let ids = page_ids(&page);
    assert_eq!(ids.len(), 33);
    eprintln!(
        "monthly pass={pass} open_us={} overview_us={} page_us={} cached_overview_us={}",
        (opened - start).as_micros(),
        (chart - opened).as_micros(),
        (first - chart).as_micros(),
        (repeated - first).as_micros()
    );
    (report, ids)
}

#[tokio::test]
#[ignore = "isolated PostgreSQL 16; run alone, restarts only the disposable cluster"]
async fn monthly_window_after_restart_and_with_warm_buffers() {
    let mut f = Fixture::new().await;
    setup_reader(&f).await;
    let (other, key) = add_workspace(&f).await;
    history(&f, f.key, BUSY).await;
    history(&f, key, QUIET).await;
    let response = f.submit("monthly-funded", 1000, 100).send().await.unwrap();
    let paid = request_id(&response);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    sqlx::query("ANALYZE relay_hosted.text_requests")
        .execute(&f.admin)
        .await
        .unwrap();
    let worker = Reader::new(&f, f.space, 1).await;
    periods::drain_with_budget(&f.admin, &worker.pool, 2 * 720 + 128).await;
    worker.pool.close().await;
    sqlx::query("ANALYZE relay_hosted.usage_periods")
        .execute(&f.admin)
        .await
        .unwrap();

    // Only PostgreSQL shared buffers are reset. Do not touch the OS cache.
    f.restart().await;
    let reader = Reader::new(&f, f.space, 2).await;
    let (report, first) = read_month(&reader, f.key, "restart").await;
    let (fresh, second) = read_month(&reader, f.key, "warm").await;
    assert_ne!(report, fresh);
    assert_eq!(first, second);
    assert_eq!(first[0], paid);
    let expected: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM relay_hosted.text_requests WHERE workspace_id=$1
         ORDER BY started_at DESC,id DESC LIMIT 33",
    )
    .bind(f.space)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(first, expected);
    let (projected, raw) = chart::split(&f, report).await;
    assert_eq!(projected + raw, i64::from(BUSY) + 1);
    assert!(projected > raw);
    eprintln!("monthly projected={projected} raw={raw}");
    let peer = Reader::new(&f, other, 3).await;
    for overview in [true, false] {
        let denied = peer.read(report, None, None, None, overview).await.unwrap();
        assert_eq!(denied, json!({"error":"report_not_found"}));
    }
    let theirs = id(&peer.refresh(720).await["report_id"]);
    let own = peer.read(theirs, None, None, None, true).await.unwrap();
    assert_eq!(own["totals"]["requests"], QUIET);
    assert_eq!(own["totals"]["spend_micro_usd"], "0");
    assert_eq!(id(&own["keys"][0]["id"]), key);
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    reader.pool.close().await;
    peer.pool.close().await;
    f.restart().await;
    page_plan(&f, report, "restart").await;
    page_plan(&f, report, "warm").await;
}
