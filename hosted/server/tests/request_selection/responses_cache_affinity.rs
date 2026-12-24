use super::{
    text_stream_fixture::{StreamWriter, qualifier, qualify, response_event, usage},
    *,
};

const LABEL: &str = "synthetic-cache-prefix";
const TIED_OUTPUT_CAP: u32 = 90;

fn routes(f: &Fixture) -> (&Source, &Source, u32) {
    // The fixtures tie at 200 input bytes and 90 output tokens. The
    // cold order would choose the smaller item ID, so warm up the other one.
    if f.a.item < f.b.item {
        (&f.b, &f.a, 89)
    } else {
        (&f.a, &f.b, 91)
    }
}

async fn call(
    f: &Fixture,
    bearer: &str,
    label: Option<&str>,
    output_cap: u32,
    stream: bool,
) -> reqwest::Response {
    call_at(
        f,
        &format!("{}/v1/responses", f.server.url),
        bearer,
        label,
        output_cap,
        stream,
    )
    .await
}

async fn call_at(
    f: &Fixture,
    url: &str,
    bearer: &str,
    label: Option<&str>,
    output_cap: u32,
    stream: bool,
) -> reqwest::Response {
    f.http
        .post(url)
        .bearer_auth(bearer)
        .json(&json!({
            "model":MODEL,"input":"x".repeat(200),"max_output_tokens":output_cap,
            "prompt_cache_key":label,"stream":stream
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
}

async fn purchased(f: &Fixture, rid: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT a.item FROM relay_hosted.text_purchase_attempts a
         JOIN relay_hosted.text_requests r ON r.attempt_id=a.attempt_id WHERE r.id=$1",
    )
    .bind(rid)
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

async fn json_item(f: &Fixture, bearer: &str, label: Option<&str>, cap: u32) -> Uuid {
    let reply = call(f, bearer, label, cap, false).await;
    completed_item(f, reply).await
}

async fn completed_item(f: &Fixture, reply: reqwest::Response) -> Uuid {
    let rid = request_id(&reply);
    assert_eq!(reply.json::<Value>().await.unwrap()["status"], "completed");
    purchased(f, rid).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn separate_executors_share_only_settled_scoped_preferences() {
    let f = Fixture::new().await;
    let config = include_str!("../../config.example.toml")
        .replace("# max_connections = 4", "max_connections = 1");
    assert!(config.contains("max_connections = 1"));
    let (peer, url) = workspace_dispatch_cases::start_text_worker(&f, &config).await;
    let (warm, cold, cap) = routes(&f);
    let reply = call_at(&f, &url, &f.bearer, Some(LABEL), cap, false).await;
    assert_eq!(completed_item(&f, reply).await, warm.item);
    drop(peer);
    assert_eq!(
        json_item(&f, &f.bearer, Some(LABEL), TIED_OUTPUT_CAP).await,
        warm.item
    );
    let (_, other) = issue(&f.admin, f.scope, f.space).await;
    assert_eq!(
        json_item(&f, &other, Some(LABEL), TIED_OUTPUT_CAP).await,
        cold.item
    );
    sqlx::query("UPDATE relay_hosted.text_route_hints SET latest=now()-interval '6 minutes'")
        .execute(&f.admin)
        .await
        .unwrap();
    let (_restarted, url) = workspace_dispatch_cases::start_text_worker(&f, &config).await;
    let reply = call_at(&f, &url, &f.bearer, Some(LABEL), TIED_OUTPUT_CAP, false).await;
    assert_eq!(completed_item(&f, reply).await, cold.item);
    let (a, b) = f.sends();
    assert_eq!(a + b, 4);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_locked_hint_cache_cannot_block_a_quote_or_roll_back_accounting() {
    let f = Fixture::new().await;
    let (warm, cold, cap) = routes(&f);
    assert_eq!(json_item(&f, &f.bearer, Some(LABEL), cap).await, warm.item);
    let mut maintenance = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.text_route_hints IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *maintenance)
        .await
        .unwrap();
    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        call(&f, &f.bearer, Some(LABEL), TIED_OUTPUT_CAP, false),
    )
    .await
    .unwrap();
    let id = request_id(&reply);
    assert_eq!(completed_item(&f, reply).await, cold.item);
    tokio::time::timeout(
        Duration::from_secs(1),
        sqlx::query("SELECT relay_hosted.purge_text_route_hints()").execute(&f.worker),
    )
    .await
    .unwrap()
    .unwrap();
    maintenance.rollback().await.unwrap();
    assert_eq!(f.sends(), (1, 1));
    let settled: bool = sqlx::query_scalar(
        "SELECT accounting='settled' AND closed_at IS NOT NULL FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(settled);
    let metrics = worker_metrics_cases::samples(&f, &f.server).await;
    assert!(metrics.contains(&"relay_hosted_text_affinity_skipped_total 1".to_owned()));
}

#[cfg(feature = "local-account-workspace")]
pub(super) async fn check_priced_account_reads(f: &Fixture, written: Uuid, next: &Held) {
    // These reads were metered alongside separate 30m and 12h writes, not
    // by the ordinary three counters. The offer also has nonzero overhead.
    let key = [12_u8; 32];
    let saved: bool = sqlx::query_scalar(
        "SELECT relay_hosted.remember_text_route(id,attempt_id,$2,NULL)
         FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(written)
    .bind(key.as_slice())
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(saved);
    let quote = warm_quote(f, next, &key).await;
    assert_eq!(quote["warm"]["input_bytes"], "automatic write".len());
    assert_eq!(quote["warm"]["input_tokens"], 100);
    assert_eq!(quote["warm"]["reads"], 20);
}

async fn warm_quote(f: &Fixture, next: &Held, key: &[u8]) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.warm_text_candidates($1,$2,$3,$4,$5,$6)")
        .bind(&f.origin)
        .bind(next.id)
        .bind(next.attempt)
        .bind(next.key)
        .bind(SEAL)
        .bind(key)
        .fetch_one(&f.worker)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn spillover_cannot_extend_or_replace_a_live_owner_or_revive_old_evidence() {
    let f = Fixture::new().await;
    let key = [42_u8; 32];
    let record = async |h: &Held, busy: Option<Uuid>| {
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.remember_text_route($1,$2,$3,$4)")
            .bind(h.id)
            .bind(h.attempt)
            .bind(key.as_slice())
            .bind(busy)
            .fetch_one(&f.worker)
            .await
            .unwrap()
    };
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(first.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(!record(&first, None).await);
    assert_eq!(first.finish(&f.worker, "completed").await, "settled");
    assert!(record(&first, None).await);
    let spare = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(spare.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(spare.finish(&f.worker, "completed").await, "settled");
    assert!(!record(&spare, Some(f.b.item)).await);
    assert!(record(&spare, Some(f.a.item)).await);
    assert!(!record(&first, None).await);

    let next = Held::reserve(&f, f.key, &f.bearer).await;
    let quote = || warm_quote(&f, &next, &key);
    let q = quote().await;
    assert_eq!(q["warm"]["item"], json!(f.a.item));
    assert_eq!(q["warm"]["spare"], json!(f.b.item));
    sqlx::query("UPDATE relay_hosted.text_route_hints SET preferred_at=now()-interval '6 minutes'")
        .execute(&f.admin)
        .await
        .unwrap();
    let q = quote().await;
    assert_eq!(q["warm"]["item"], json!(f.b.item));
    assert!(q["warm"]["spare"].is_null());
    assert!(next.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(next.finish(&f.worker, "completed").await, "settled");
    assert!(record(&next, Some(f.b.item)).await);
    let pending = Held::reserve(&f, f.key, &f.bearer).await;
    let quote = || warm_quote(&f, &pending, &key);
    let q = quote().await;
    assert_eq!(q["warm"]["item"], json!(f.b.item));
    assert_eq!(q["warm"]["spare"], json!(f.a.item));
    let retained: bool = sqlx::query_scalar(
        "SELECT h.preferred_at=e.observed_at FROM relay_hosted.text_route_hints h
         JOIN relay_hosted.text_terminal_evidence e ON h.preferred=e.request_id WHERE h.preferred=$1",
    )
    .bind(spare.id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(retained);
    sqlx::query("UPDATE relay_hosted.text_route_hints SET latest=now()-interval '6 minutes'")
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(quote().await.get("warm").is_none());
    sqlx::query("SELECT relay_hosted.purge_text_route_hints()")
        .execute(&f.worker)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.text_route_hints")
            .fetch_one(&f.admin)
            .await
            .unwrap(),
        0
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn prefers_the_last_completion_without_bypassing_key_scope_price_or_budget() {
    let f = Fixture::new().await;
    let (warm, cold, warm_cap) = routes(&f);
    let label = Some(LABEL);
    assert_eq!(json_item(&f, &f.bearer, label, warm_cap).await, warm.item);
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        warm.item
    );

    let (_, other_key) = issue(&f.admin, f.scope, f.space).await;
    assert_eq!(
        json_item(&f, &other_key, label, TIED_OUTPUT_CAP).await,
        cold.item
    );

    limit(&f.admin, warm.id, Some(0)).await;
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        cold.item
    );
    limit(&f.admin, warm.id, None).await;
    // Only the other key's tied, independent turn advanced the cursor.
    // Neither a warm completion nor a forced fallback accrues rotation debt.
    assert_eq!(
        json_item(&f, &f.bearer, None, TIED_OUTPUT_CAP).await,
        warm.item
    );
    assert_eq!(
        json_item(&f, &f.bearer, None, TIED_OUTPUT_CAP).await,
        cold.item
    );
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        cold.item,
        "successful fallback updated the hint"
    );
    assert_eq!(
        json_item(&f, &f.bearer, None, TIED_OUTPUT_CAP).await,
        warm.item,
        "retaining a warm session did not consume an independent turn"
    );
    assert_eq!(
        json_item(&f, &f.bearer, label, warm_cap).await,
        warm.item,
        "a cheaper eligible source still wins"
    );
    assert_eq!(warm.provider.sends.load(SeqCst), 5);
    assert_eq!(cold.provider.sends.load(SeqCst), 4);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn busy_cache_estimate_is_revision_scoped_and_never_authorizes_a_claim() {
    let f = Fixture::new().await;
    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(active.claim(&f, f.a.id, f.a.item, 1).await);
    let pending = Held::reserve(&f, f.key, &f.bearer).await;
    for (revision, reads, discounted) in [(1_i64, 1000_i64, true), (2, 1000, false), (1, 0, false)]
    {
        let quote: Value = sqlx::query_scalar(
            "SELECT item FROM jsonb_array_elements(
                 relay_hosted.request_text_candidates($1,$2,$3,$4,$5,$6,$7,$8)->'items') item
             WHERE (item->>'item')::uuid=$6",
        )
        .bind(ORIGIN)
        .bind(pending.id)
        .bind(pending.attempt)
        .bind(f.key)
        .bind(SEAL)
        .bind(f.a.item)
        .bind(revision)
        .bind(reads)
        .fetch_one(&f.worker)
        .await
        .unwrap();
        assert_eq!(quote["busy"], true);
        assert_eq!(quote["cost"], 2300);
        assert_eq!(quote.get("rank_cost").is_some(), discounted);
        if discounted {
            assert!(quote["rank_cost"].as_i64().unwrap() < 1600);
        }
    }
    assert_eq!(
        pending
            .claim_on(&f.worker, f.space, f.a.id, f.a.item, 1)
            .await,
        "busy"
    );
    active.finish(&f.worker, "completed").await;
    assert!(pending.claim(&f, f.a.id, f.a.item, 1).await);
    let bound: i64 = sqlx::query_scalar(
        "SELECT bound_micro_usd FROM relay_hosted.text_purchase_attempts WHERE attempt_id=$1",
    )
    .bind(pending.attempt)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(bound, 2300);
    pending.finish(&f.worker, "completed").await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn measured_cache_savings_change_ranking_but_never_reduce_the_hold_or_the_bill() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    qualify(&f, &q, &f.a).await;
    qualify(&f, &q, &f.b).await;
    let label = Some(LABEL);
    let supplier = StreamWriter::arm(&f.a, "text/event-stream");
    supplier.write(response_event("in_progress", 0, Value::Null));
    supplier.write(response_event("completed", 1, usage(200, 180, 2)));
    drop(supplier);
    let reply = call(&f, &f.bearer, label, 91, true).await;
    let id = request_id(&reply);
    assert!(reply.text().await.unwrap().contains("response.completed"));
    assert_eq!(purchased(&f, id).await, f.a.item);

    // B's cold bound is 665 vs A's 667. Only this key measured a hit on A.
    let (_, other_key) = issue(&f.admin, f.scope, f.space).await;
    assert_eq!(json_item(&f, &other_key, label, 89).await, f.b.item);
    let miss = call(&f, &f.bearer, label, 89, false).await;
    f.verify_purchase(miss, f.a.item, 1045, 667, "667").await;
    // A's last completion reported zero reads. Do not carry the older saving.
    assert_eq!(json_item(&f, &f.bearer, label, 89).await, f.b.item);

    // One settled SSE hit and three JSON misses. Do not count qualification.
    let metrics = worker_metrics_cases::samples(&f, &f.server).await;
    for expected in [
        "routing_seconds_count{stage=\"first_output\"} 0",
        "affinity_eligible_total 2",
        "affinity_retained_total 1",
        "measured_cache_hits_total 1",
        "measured_cache_misses_total 3",
        "measured_input_tokens_total 800",
        "measured_cache_read_tokens_total 180",
    ] {
        assert!(
            metrics.contains(&format!("relay_hosted_text_{expected}")),
            "{expected}"
        );
    }
    assert!(metrics.iter().all(|line| !line.contains(LABEL)));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn learns_completed_sse_but_not_failed_sse() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    let (warm, cold, warm_cap) = routes(&f);
    qualify(&f, &q, warm).await;
    qualify(&f, &q, cold).await;
    let label = Some(LABEL);

    let sse = async |state| {
        let supplier = StreamWriter::arm(warm, "text/event-stream");
        supplier.write(response_event("in_progress", 0, Value::Null));
        supplier.write(response_event(state, 1, usage(200, 0, 2)));
        drop(supplier);
        let reply = call(&f, &f.bearer, label, warm_cap, true).await;
        let rid = request_id(&reply);
        let stream = reply.text().await.unwrap();
        assert_eq!(purchased(&f, rid).await, warm.item);
        stream
    };
    assert!(sse("failed").await.contains("relay_upstream_failed"));
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        cold.item,
        "failed stream did not pin the first supplier"
    );
    assert_eq!(
        json_item(&f, &f.bearer, None, TIED_OUTPUT_CAP).await,
        warm.item
    );
    assert!(sse("completed").await.contains("response.completed"));
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        warm.item,
        "completed stream replaced the prior JSON source"
    );
}
