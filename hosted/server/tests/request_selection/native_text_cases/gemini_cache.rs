use super::*;
use crate::gemini_cache_fixture::{TTL, timestamp};
use axum::http::Method;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

async fn purchase(f: &Fixture, s: &Source, sse: bool, creation: i32, storage: i32) {
    sqlx::query(
        "WITH p AS (INSERT INTO relay_hosted.gemini_cache_purchase_rates VALUES($1,1,$4,$5) RETURNING *)
        INSERT INTO relay_hosted.gemini_cache_checks
        SELECT p.item,p.revision,$2,now()-interval '1 second',now()+interval '20 minutes',$3 FROM p",
    ).bind(s.item).bind(f.space).bind(sse).bind(creation).bind(storage).execute(&f.admin).await.unwrap();
}

async fn sale(f: &Fixture, s: &Source, storage: i32) {
    sqlx::query(
        "INSERT INTO relay_hosted.gemini_cache_sale_rates
        SELECT last_offer,2,$2 FROM relay_hosted.text_model_rules WHERE id=$1",
    )
    .bind(s.item)
    .bind(storage)
    .execute(&f.admin)
    .await
    .unwrap();
}

async fn check_sse(f: &Fixture, s: &Source) {
    {
        let writer = StreamWriter::arm(s, "text/event-stream");
        for frame in gemini_frames() {
            writer.write(frame);
        }
    }
    text_stream_fixture::check(f, &qualifier(f).await, Uuid::new_v4(), s.item)
        .await
        .unwrap();
}

fn cache_call(f: &Fixture, method: Method, name: &str, op: &str) -> reqwest::RequestBuilder {
    f.http
        .request(method, format!("{}/v1beta/{name}", f.server.url))
        .header("x-goog-api-key", &f.bearer)
        .header("idempotency-key", op)
}

fn build_body() -> Value {
    json!({"model":format!("models/{GEMINI}"),"ttl":format!("{TTL}s"),"displayName":"Context fixture",
        "contents":[{"role":"user","parts":[{"text":"Synthetic stored prefix"}]}]})
}

fn start(f: &Fixture, op: &str) -> reqwest::RequestBuilder {
    cache_call(f, Method::POST, "cachedContents", op).json(&build_body())
}

fn generate(
    f: &Fixture,
    name: &str,
    model: &str,
    stream: bool,
    op: &str,
    key: &str,
) -> reqwest::RequestBuilder {
    let mut body = hosted_probe_body(WireApi::Gemini, model, "Read cached prefix.", 64, stream);
    body["cachedContent"] = json!(name);
    f.http
        .post(format!(
            "{}{}",
            f.server.url,
            hosted_text_path(WireApi::Gemini, model, stream).unwrap()
        ))
        .header("x-goog-api-key", key)
        .header("idempotency-key", op)
        .json(&body)
}

async fn status(call: reqwest::RequestBuilder, expected: u16) -> reqwest::Response {
    let response = call.send().await.unwrap();
    let actual = response.status();
    if actual.as_u16() != expected {
        panic!(
            "expected {expected}, got {actual}: {}",
            response.text().await.unwrap()
        );
    }
    response
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn gemini_cache_writes_accept_large_prefixes_and_reject_oversize_before_dispatch() {
    use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;

    let f = Fixture::new().await;
    let s = prepare_native_with_input_bound(&f, WireApi::Gemini, GEMINI, 256 * 1024).await;
    publish(&f.admin, s.item, 1, None).await;
    sale(&f, &s, 36).await;
    purchase(&f, &s, false, 1, 18).await;
    let mut body = build_body();
    body["contents"][0]["parts"][0]["text"] = json!("x".repeat(96 * 1024));
    let create = |op| cache_call(&f, Method::POST, "cachedContents", op);
    let accepted = status(create("large-prefix").json(&body), 200).await;
    let id = request_id(&accepted);
    assert_eq!(receipt(&f, id).await["execution"], "completed");

    body["contents"][0]["parts"][0]["text"] = json!("x".repeat(HOSTED_TEXT_BODY_BYTES));
    let reply = status(create("oversize-prefix").json(&body), 413).await;
    assert!(!reply.headers().contains_key("x-request-id"));
    assert_eq!(
        reply.json::<Value>().await.unwrap()["error"]["message"],
        "relay_request_too_large"
    );
    let body = build_body();
    let duplicate = format!(r#"{{"ttl":"300s",{}"#, &body.to_string()[1..]);
    let malformed = create("duplicate-field")
        .header("content-type", "application/json")
        .body(duplicate);
    status(malformed, 400).await;
    for (field, value) in [
        ("displayName", json!("")),
        ("displayName", json!("Context fixture\n")),
        ("displayName", json!("Context\u{0085}fixture")),
        ("ttl", json!("0s")),
        ("ttl", json!("00000015s")),
        ("ttl", json!("14.999999s")),
        ("ttl", json!("3600.000001s")),
        ("ttl", json!("7200s")),
        ("ttl", json!("60.000000001s")),
        (
            "systemInstruction",
            json!({"role":"system","parts":[{"text":"Instructions"}]}),
        ),
    ] {
        let mut invalid = body.clone();
        invalid[field] = value;
        status(create("invalid-field").json(&invalid), 400).await;
    }
    assert_eq!(s.provider.gemini_cache.mutations.load(SeqCst), 1);
    let holds: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.gemini_cache_commands")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(holds, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn gemini_cache_create_settles_after_client_disconnect_without_resend() {
    let f = Fixture::new().await;
    let s = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    sale(&f, &s, 36).await;
    purchase(&f, &s, false, 1, 18).await;
    let supplier = &s.provider.gemini_cache;
    supplier.hold_create.store(true, SeqCst);
    let caller = tokio::spawn(start(&f, "disconnected-create").send());
    tokio::time::timeout(Duration::from_secs(5), supplier.create_received.notified())
        .await
        .unwrap();
    let repeat = status(start(&f, "disconnected-create"), 409).await;
    let id = request_id(&repeat);
    assert_eq!(repeat.headers()["x-should-retry"], "false");
    assert_eq!(
        repeat.json::<Value>().await.unwrap()["error"]["message"],
        "relay_request_in_progress"
    );
    let held = receipt(&f, id).await;
    assert_eq!(held["accounting"], "held");
    assert!(held["cache_storage"]["storage_seconds"].is_null());
    let mut changed = build_body();
    changed["ttl"] = json!("120s");
    let conflict = status(
        cache_call(&f, Method::POST, "cachedContents", "disconnected-create").json(&changed),
        409,
    )
    .await;
    assert!(!conflict.headers().contains_key("x-request-id"));
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["message"],
        "relay_idempotency_conflict"
    );
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    supplier.release_create.notify_one();
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result = receipt(&f, id).await;
            if result["accounting"] != "held" {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(closed["execution"], "completed");
    assert_eq!(closed["charge_micro_usd"], "13");
    assert_eq!(closed["cache_storage"]["action"], "create");
    let name = closed["cache_storage"]["name"].as_str().unwrap();
    status(cache_call(&f, Method::GET, name, "read"), 200).await;
    let repeat = status(start(&f, "disconnected-create"), 409).await;
    assert_eq!(request_id(&repeat), id);
    assert_eq!(
        repeat.json::<Value>().await.unwrap()["error"]["message"],
        "relay_request_result_unavailable"
    );
    assert_eq!(supplier.mutations.load(SeqCst), 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn lifecycle_is_key_bound_pin_and_paid_independently_from_json_and_sse_reads() {
    let f = Fixture::new().await;
    let a = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    status(start(&f, "unqualified"), 403).await;
    check_sse(&f, &a).await;
    sale(&f, &a, 36).await;
    purchase(&f, &a, true, 1, 18).await;

    let models = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(
        models.status(),
        200,
        "read the model catalog with cache terms"
    );
    let models: Value = models.json().await.unwrap();
    let model = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == GEMINI)
        .unwrap();
    assert_eq!(
        model["cached_contents"]["storage_usd_per_million_token_hours"],
        "36.000000000000"
    );
    assert_eq!(
        model["cached_contents"]["creation_usd_per_million"],
        "2.000000000000"
    );
    assert_eq!(model["cached_contents"]["max_ttl_seconds"], 3600);
    assert_eq!(model["cached_contents"]["sse"], true);

    let response = start(&f, "create-1").send().await.unwrap();
    assert_eq!(response.status(), 200, "create the qualified cache");
    let created_id = request_id(&response);
    let meta: Value = response.json().await.unwrap();
    let name = format!("cachedContents/{created_id}");
    assert_eq!(meta["name"], name);
    assert_eq!(meta["usageMetadata"]["totalTokenCount"], 5);
    assert_eq!(meta["displayName"], "Context fixture");
    assert!(
        meta.get("unexpectedSupplierField").is_none()
            && !meta.to_string().contains("Synthetic stored prefix")
    );
    let created = receipt(&f, created_id).await;
    assert_eq!(
        model["cached_contents"]["tariff_revision"],
        created["tariff_revision"]
    );
    assert_eq!(created["tariff_revision"], "1");
    assert_eq!(created["cache_storage"]["storage_seconds"], "60.000000");
    assert_eq!(created["cache_storage"]["action"], "create");
    assert_eq!(created["charge_micro_usd"], "13");
    assert!(created["input_tokens"].is_null() && created["output_tokens"].is_null());
    assert_eq!(
        request_id(&status(start(&f, "create-1"), 409).await),
        created_id
    );
    let parsed: Value = status(cache_call(&f, Method::GET, &name, "read"), 200)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(parsed, meta);

    let (_, other) = issue(&f.admin, f.scope, f.space).await;
    let foreign = |suffix: &str| {
        f.http
            .get(format!("{}/v1beta/{suffix}", f.server.url))
            .header("x-goog-api-key", &other)
    };
    status(foreign(&name), 404).await;
    let status_url = format!(
        "{}/api/hosted/v1/requests/{created_id}/status",
        f.server.url
    );
    assert_eq!(
        status(
            f.http.get(&status_url).header("x-goog-api-key", &f.bearer),
            401
        )
        .await
        .json::<Value>()
        .await
        .unwrap()["error"]["code"],
        "relay_invalid_key"
    );
    let foreign_status = f.http.get(&status_url).bearer_auth(&other);
    missing_status(foreign_status.send().await.unwrap()).await;
    assert_eq!(
        status(foreign("cachedContents"), 200)
            .await
            .json::<Value>()
            .await
            .unwrap()["cachedContents"],
        json!([])
    );
    status(generate(&f, &name, GEMINI, false, "foreign", &other), 400).await;
    status(
        generate(
            &f,
            "cachedContents/raw-supplier",
            GEMINI,
            false,
            "raw",
            &f.bearer,
        ),
        400,
    )
    .await;
    status(
        generate(
            &f,
            &name,
            "different-model",
            false,
            "wrong-model",
            &f.bearer,
        ),
        400,
    )
    .await;

    // The cheaper alternative is qualified too, but cannot see this cache.
    let b = prepare_native(&f, WireApi::Gemini, GEMINI).await;
    purchase(&f, &b, false, 0, 0).await;
    for stream in [false, true] {
        if stream {
            let writer = StreamWriter::arm(&a, "text/event-stream");
            for frame in gemini_frames() {
                writer.write(frame);
            }
        }
        let response = status(
            generate(
                &f,
                &name,
                GEMINI,
                stream,
                if stream { "sse" } else { "json" },
                &f.bearer,
            ),
            200,
        )
        .await;
        let id = request_id(&response);
        let body = response.text().await.unwrap();
        assert!(
            body.contains("cachedContentTokenCount") && !body.contains("cachedContents/supplier-")
        );
        let r = receipt(&f, id).await;
        assert_usage(&r, "6");
        assert_eq!(r["charge_micro_usd"], "41");
        let item: Uuid = sqlx::query_scalar(
            "SELECT p.item FROM relay_hosted.text_purchase_attempts p
            JOIN relay_hosted.text_requests r USING(attempt_id) WHERE r.id=$1",
        )
        .bind(id)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(item, a.item);
    }
    assert_eq!(b.provider.sends.load(SeqCst), 1);
    assert_eq!(b.provider.gemini_cache.mutations.load(SeqCst), 0);

    let expiry = OffsetDateTime::parse(meta["expireTime"].as_str().unwrap(), &Rfc3339).unwrap();
    status(
        cache_call(
            &f,
            Method::PATCH,
            &format!("{name}?updateMask=ttl"),
            "wrong-mask",
        )
        .json(&json!({"expireTime":timestamp(expiry)})),
        400,
    )
    .await;
    for (op, seconds, cost) in [
        ("extend", 30, "2"),
        ("shorten", 10, "0"),
        ("restore", 30, "0"),
    ] {
        let path = if op == "shorten" {
            name.clone()
        } else {
            format!("{name}?updateMask=expireTime")
        };
        let updated = status(
            cache_call(&f, Method::PATCH, &path, op).json(&json!({
                "name":name, "expireTime":timestamp(expiry+time::Duration::seconds(seconds))
            })),
            200,
        )
        .await;
        let id = request_id(&updated);
        assert_eq!(updated.json::<Value>().await.unwrap()["name"], name);
        assert_eq!(receipt(&f, id).await["charge_micro_usd"], cost);
    }
    let gone = status(cache_call(&f, Method::DELETE, &name, "remove"), 200).await;
    assert_eq!(
        receipt(&f, request_id(&gone)).await["charge_micro_usd"],
        "0"
    );
    status(cache_call(&f, Method::GET, &name, "read-after-delete"), 404).await;
    let repeated = status(generate(&f, &name, GEMINI, false, "json", &f.bearer), 409).await;
    assert_eq!(
        receipt(&f, request_id(&repeated)).await["charge_micro_usd"],
        "41"
    );
    status(generate(&f, &name, GEMINI, false, "gone", &f.bearer), 400).await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 13 - 82 - 2, 15).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn uncertain_mutation_is_not_replayed_and_its_resource_cannot_be_used() {
    let f = Fixture::new().await;
    let s = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    sale(&f, &s, 36).await;
    purchase(&f, &s, false, 1, 18).await;
    let created = status(start(&f, "write"), 200).await;
    let name = format!("cachedContents/{}", request_id(&created));
    s.provider.gemini_cache.lost.store(true, SeqCst);
    let update = || {
        cache_call(&f, Method::PATCH, &name, "may-have-extended")
            .timeout(Duration::from_secs(15))
            .json(&json!({"ttl":"120s"}))
    };
    let pending = status(update(), 503).await;
    let rid = request_id(&pending);
    let r = receipt(&f, rid).await;
    assert_eq!(r["accounting"], "pending");
    assert!(r["charge_micro_usd"].is_null());
    assert_eq!(r["cache_storage"]["action"], "update");
    assert_eq!(request_id(&status(update(), 409).await), rid);
    status(cache_call(&f, Method::GET, &name, "read"), 404).await;
    status(
        generate(&f, &name, GEMINI, false, "quarantined", &f.bearer),
        400,
    )
    .await;
    status(cache_call(&f, Method::DELETE, &name, "dont-repeat"), 404).await;
    assert_eq!(s.provider.gemini_cache.mutations.load(SeqCst), 2);
    assert_eq!(s.provider.sends.load(SeqCst), 1);

    let (offer, attempt, hold): (Uuid, Uuid, i64) = sqlx::query_as(
        "SELECT offer_id,attempt_id,held FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(rid)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(hold > 0);
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 13 - hold, hold, 4).await;
    let inference_evidence: bool = sqlx::query_scalar(
        "SELECT relay_hosted.capture_text_terminal($1,$2,$3,'completed',5,0,0,1,NULL,NULL,NULL)",
    )
    .bind(offer)
    .bind(rid)
    .bind(attempt)
    .fetch_one(&f.worker)
    .await
    .unwrap();
    assert!(!inference_evidence);

    // Use the real database cutoff. A possibly applied update still counts
    // against upstream exposure, even when the customer hold is released.
    wait_for_close_deadline(&f, &[rid]).await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    let closed = receipt(&f, rid).await;
    assert_eq!(closed["basis"], "policy_waiver");
    assert_eq!(closed["charge_micro_usd"], "0");
    assert!(closed["input_tokens"].is_null() && closed["output_tokens"].is_null());
    assert_eq!(request_id(&status(update(), 409).await), rid);
    status(
        cache_call(&f, Method::GET, &name, "read-after-deadline"),
        404,
    )
    .await;
    assert_eq!(s.provider.gemini_cache.mutations.load(SeqCst), 2);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 13, 5).await;
    let purchase_is_held: bool = sqlx::query_scalar(
        "SELECT outstanding_micro_usd>0 FROM relay_hosted.text_purchase_periods WHERE source_id=$1",
    )
    .bind(s.id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(purchase_is_held);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn create_checks_wallet_and_supplier_budget_before_sending() {
    let f = Fixture::new().await;
    let a = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    sale(&f, &a, 10_000).await;
    purchase(&f, &a, false, 1, 18).await;

    let mut body = build_body();
    body["ttl"] = json!("3600s");
    status(
        cache_call(&f, Method::POST, "cachedContents", "not-funded").json(&body),
        402,
    )
    .await;
    limit(&f.admin, a.id, Some(0)).await;
    status(start(&f, "no-purchase-budget"), 403).await;
    assert_eq!(a.provider.gemini_cache.mutations.load(SeqCst), 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;

    let b = prepare_native(&f, WireApi::Gemini, GEMINI).await;
    purchase(&f, &b, false, 2, 36).await;
    sqlx::query("UPDATE relay_hosted.customer_keys SET monthly_limit_micro_usd=1 WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    let blocked = status(start(&f, "other-ready-source"), 402).await;
    assert_eq!(blocked.headers()["x-should-retry"], "false");
    assert_eq!(
        blocked.json::<Value>().await.unwrap()["error"]["message"],
        "relay_key_budget_exceeded"
    );
    assert_eq!(b.provider.gemini_cache.mutations.load(SeqCst), 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;
    sqlx::query("UPDATE relay_hosted.customer_keys SET monthly_limit_micro_usd=NULL WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    let created = status(start(&f, "other-ready-source"), 200).await;
    let id = request_id(&created);
    let row: (Uuid, String) = sqlx::query_as(
        "SELECT p.item,v.valued_micro_usd::text FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts p USING(attempt_id)
         JOIN relay_hosted.text_purchase_results v USING(attempt_id) WHERE r.id=$1",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(row, (b.item, "13".to_owned()));
    assert_eq!(a.provider.gemini_cache.mutations.load(SeqCst), 0);
    assert_eq!(b.provider.gemini_cache.mutations.load(SeqCst), 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_reads_do_not_move_to_a_different_source_after_revocation_or_sse_selection() {
    let f = Fixture::new().await;
    let a = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    let b = prepare_native(&f, WireApi::Gemini, GEMINI).await;
    sale(&f, &a, 36).await;
    purchase(&f, &a, false, 1, 18).await;
    purchase(&f, &b, true, 2, 36).await;
    check_sse(&f, &b).await;

    let mut names = Vec::new();
    for operation in ["first", "second"] {
        let r = status(start(&f, operation), 200).await;
        names.push(format!("cachedContents/{}", request_id(&r)));
    }
    names.sort_unstable();
    let page =
        |query: &str| cache_call(&f, Method::GET, &format!("cachedContents?{query}"), "read");
    for query in ["pageSize=0", "pageSize=1000"] {
        let result: Value = status(page(query), 200).await.json().await.unwrap();
        assert_eq!(result["cachedContents"].as_array().unwrap().len(), 2);
    }
    for query in ["pageSize=1001", "pageSize=-1"] {
        status(page(query), 400).await;
    }
    status(page("pageToken=ABCDEF12-3456-4890-ABCD-EF1234567890"), 400).await;
    let first: Value = status(page("pageSize=1"), 200).await.json().await.unwrap();
    assert_eq!(first["cachedContents"][0]["name"], names[0]);
    let next = first["nextPageToken"].as_str().unwrap();
    let second: Value = status(page(&format!("pageSize=1&pageToken={next}")), 200)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(second["cachedContents"][0]["name"], names[1]);
    assert!(second.get("nextPageToken").is_none());

    status(
        generate(&f, &names[0], GEMINI, true, "no-sse", &f.bearer),
        400,
    )
    .await;
    f.vault
        .put(a.id, Purpose::Provider, 1, b"fixture-replaced")
        .await
        .unwrap();
    status(
        generate(&f, &names[0], GEMINI, false, "rotated", &f.bearer),
        400,
    )
    .await;
    status(
        cache_call(&f, Method::DELETE, &names[0], "rotated-delete"),
        403,
    )
    .await;
    assert_eq!(a.provider.sends.load(SeqCst), 1);
    assert_eq!(b.provider.sends.load(SeqCst), 2);
    assert_eq!(a.provider.gemini_cache.mutations.load(SeqCst), 2);
    assert_eq!(b.provider.gemini_cache.mutations.load(SeqCst), 0);

    // Age metadata without changing any immutable journal entry.
    sqlx::query(
        "UPDATE relay_hosted.gemini_cached_contents
         SET expires_at=clock_timestamp()-interval '1 second',purge_after=clock_timestamp()
         WHERE workspace_id=$1",
    )
    .bind(f.space)
    .execute(&f.admin)
    .await
    .unwrap();
    status(cache_call(&f, Method::GET, &names[1], "expired"), 404).await;
    status(
        generate(&f, &names[1], GEMINI, false, "expired", &f.bearer),
        400,
    )
    .await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM relay_hosted.gemini_cached_contents")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 26, 5).await;
}
