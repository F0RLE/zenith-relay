use super::{
    text_late_cases::at_status,
    text_stream_fixture::{StreamWriter, qualifier, qualify, read_prefix, response_event, usage},
    *,
};
use zenith_relay_core::gateway::hosted::HostedTextRequest;

pub(super) async fn sale(db: &PgPool, item: Uuid, implicit: bool) {
    let mut tx = db.begin().await.unwrap();
    let next: Uuid = sqlx::query_scalar(
        "INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
           max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s)
         SELECT gen_random_uuid(),o.inventory_id,o.scope_id,o.source_id,o.provider_revision,o.base_url,o.model,o.revision+1,
           o.max_input_bytes,o.max_output_tokens,o.tokens_per_byte,o.overhead_tokens,o.input_rate,o.cached_rate,o.output_rate,o.close_after_s
         FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer WHERE r.id=$1
         RETURNING id",
    )
    .bind(item)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate,long_rate,default_responses_write)
         VALUES($1,4,8,$2)",
    )
    .bind(next)
    .bind(implicit)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.text_model_rules SET last_offer=$1 WHERE id=$2")
        .bind(next)
        .bind(item)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

pub(super) async fn purchase(db: &PgPool, item: Uuid) {
    sqlx::query("INSERT INTO relay_hosted.text_cache_purchase_rates VALUES($1,1,3,6)")
        .bind(item)
        .execute(db)
        .await
        .unwrap();
}

pub(super) async fn qualify_cache(db: &PgPool, item: Uuid, space: Uuid, stream: bool, past: bool) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_cache_checks(item,revision,workspace_id,streaming,checked_at,valid_until,lifetimes,explicit_without_breakpoints)
         SELECT $1,1,$2,$3,stamp,stamp+interval '10 minutes',3,true
         FROM (SELECT now()-CASE WHEN $4 THEN interval '20 minutes' ELSE interval '0' END AS stamp) s",
    )
    .bind(item)
    .bind(space)
    .bind(stream)
    .bind(past)
    .execute(db)
    .await
    .unwrap();
}

pub(super) async fn qualify_prewarm(db: &PgPool, item: Uuid, space: Uuid, lifetimes: i16) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_cache_checks(item,revision,workspace_id,streaming,checked_at,valid_until,lifetimes,prewarm)
         VALUES($1,1,$2,false,now(),now()+interval '10 minutes',$3,true)",
    )
    .bind(item)
    .bind(space)
    .bind(lifetimes)
    .execute(db)
    .await
    .unwrap();
}

async fn cache_terms(f: &Fixture, model: &str) -> Value {
    let catalog: Value = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    catalog["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == model)
        .unwrap()["cache_write"]
        .clone()
}

fn submit(f: &Fixture, op: &str, body: &Value) -> reqwest::RequestBuilder {
    f.http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(&f.bearer)
        .header("idempotency-key", op)
        .json(body)
}

fn sized(body: &Value) -> i64 {
    let request = HostedTextRequest::parse(
        &"/v1/responses".parse().unwrap(),
        &serde_json::to_vec(body).unwrap(),
    )
    .unwrap();
    request.input_bytes as i64
}

fn mixed_counts() -> Value {
    let mut counters = usage(120, 40, 2);
    counters["input_tokens_details"] = json!({
        "cached_tokens":40,"cache_write_tokens":70,
        "cache_write_tokens_details":{"ttl_30m_tokens":30,"ttl_12h_tokens":40}
    });
    counters
}

async fn unavailable(f: &Fixture, op: &str, body: &Value) {
    let reply = submit(f, op, body).send().await.unwrap();
    assert_eq!(reply.status(), 400);
    assert_eq!(
        reply.json::<Value>().await.unwrap()["error"]["code"],
        "relay_cache_unavailable"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_prewarm_responses_needs_its_own_evidence_and_reuses_the_namespace() {
    let f = Fixture::new().await;
    sale(&f.admin, f.a.item, false).await;
    purchase(&f.admin, f.a.item).await;
    qualify_cache(&f.admin, f.a.item, f.space, false, false).await;
    let body = json!({
        "model":MODEL,"input":"Stable cache prefix.","prompt_cache_options":{"prewarm":true,"ttl":"12h"},
        "prompt_cache_key":"my-integration"
    });
    let wire_size = |value: &Value| {
        let mut scoped = value.clone();
        scoped["prompt_cache_key"] = json!("0".repeat(64));
        sized(&scoped)
    };
    assert!(cache_terms(&f, MODEL).await.get("prewarm_json").is_none());
    unavailable(&f, "ordinary-cache-is-not-prewarm", &body).await;

    qualify_prewarm(&f.admin, f.a.item, f.space, 2).await;
    assert_eq!(
        cache_terms(&f, MODEL).await["prewarm_json"],
        json!([["12h"]])
    );
    let mut wrong = body.clone();
    wrong["prompt_cache_options"]["ttl"] = json!("30m");
    unavailable(&f, "unqualified-prewarm-ttl", &wrong).await;
    assert_eq!(f.sends(), (0, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;

    let call = || submit(&f, "prewarm-openai", &body);
    let result = call().send().await.unwrap().error_for_status().unwrap();
    let id = request_id(&result);
    assert_eq!(result.json::<Value>().await.unwrap()["output"], json!([]));
    let receipt = at_status(&f, id).await;
    assert_eq!(receipt["execution"], "completed");
    assert_eq!(receipt["basis"], "provider_final");
    assert_eq!(receipt["output_tokens"], "0");
    assert_eq!(
        receipt["hold_micro_usd"],
        (wire_size(&body) * 8).to_string()
    );
    assert_eq!(receipt["cache_write_usage"]["state"], "priced");
    verify_receipt(&f.admin, id, f.a.item, 88, wire_size(&body) * 6, "66").await;
    let cap: i32 =
        sqlx::query_scalar("SELECT output_bound FROM relay_hosted.text_requests WHERE id=$1")
            .bind(id)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(cap, 0);

    let repeat = call().send().await.unwrap();
    assert_eq!((repeat.status().as_u16(), request_id(&repeat)), (409, id));
    assert_eq!(f.sends(), (1, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 88, 3).await;

    let mut generation = body;
    generation["prompt_cache_options"] = json!({"ttl":"12h"});
    generation["max_output_tokens"] = json!(2);
    let reply = submit(&f, "read-the-primed-prefix", &generation)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&reply);
    assert_eq!(
        reply.json::<Value>().await.unwrap()["usage"]["input_tokens_details"]["cached_tokens"],
        14
    );
    let receipt = at_status(&f, id).await;
    assert_eq!(receipt["cached_tokens"], "14");
    assert_eq!(receipt["basis"], "provider_final");
    verify_receipt(
        &f.admin,
        id,
        f.a.item,
        22,
        wire_size(&generation) * 6 + 6,
        "17",
    )
    .await;
    assert_eq!(f.sends(), (2, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 110, 5).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_responses_qualifies_before_hold_and_settles_native_writes_once() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    qualify(&f, &q, &f.a).await;
    qualify(&f, &q, &f.b).await;
    let baseline = f.sends();
    let body = json!({
        "model":MODEL,"input":[
            {"role":"developer","content":[{"type":"input_text","text":"Stable prefix.",
                "prompt_cache_breakpoint":{"mode":"explicit","ttl":"12h"}}]},
            {"role":"user","content":"Hello."}
        ],
        "max_output_tokens":100,"stream":true,"store":false,
        "prompt_cache_options":{"mode":"implicit","ttl":"30m"}
    });
    unavailable(&f, "no-sale-terms", &body).await;
    let rejected = sqlx::query(
        "INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate) VALUES($1,4)",
    )
    .bind(f.offer)
    .execute(&f.admin)
    .await
    .unwrap_err();
    assert!(rejected.as_database_error().unwrap().is_check_violation());
    sale(&f.admin, f.a.item, false).await;
    unavailable(&f, "no-purchase-terms", &body).await;
    purchase(&f.admin, f.a.item).await;
    qualify_cache(&f.admin, f.a.item, f.space, false, false).await;
    qualify_cache(&f.admin, f.a.item, f.space, true, true).await;
    let other: Uuid = sqlx::query_scalar(
        "WITH u AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id)
         INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM u RETURNING id",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    qualify_cache(&f.admin, f.a.item, other, true, false).await;
    unavailable(&f, "no-fresh-sse-check", &body).await;
    let listing = || cache_terms(&f, MODEL);
    let terms = listing().await;
    assert_eq!(terms["json"], json!([["30m"], ["12h"], ["30m", "12h"], []]));
    assert_eq!(terms["sse"], json!([]));
    assert_eq!(
        terms["usd_per_million"],
        json!({"30m":"4.000000000000","12h":"8.000000000000"})
    );
    assert_eq!(f.sends(), baseline);
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(before, 0, "failed qualifications never reserve");

    qualify_cache(&f.admin, f.a.item, f.space, true, false).await;
    assert_eq!(listing().await["sse"], terms["json"]);
    let input_bound = sized(&body);
    let purchase_bound = input_bound * 6 + 300;
    // Enough headroom under the old two-input tariff, not the new write maximum.
    limit(&f.admin, f.a.id, Some(purchase_bound - 1)).await;
    let blocked = submit(&f, "cap-too-low", &body).send().await.unwrap();
    assert_eq!(blocked.status(), 503);
    assert_eq!(
        at_status(&f, request_id(&blocked)).await["basis"],
        "not_sent"
    );
    assert_eq!(f.sends(), baseline);

    limit(&f.admin, f.a.id, Some(purchase_bound)).await;
    let writer = StreamWriter::arm_for(&f.a, "text/event-stream", Some(body.clone()));
    let first = response_event("in_progress", 0, Value::Null);
    let end = response_event("completed", 1, mixed_counts());
    writer.write(first.clone());
    let mut reply = submit(&f, "mixed-writes", &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&reply);
    read_prefix(&mut reply, &first).await;
    sqlx::query(
        "WITH costs AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,50,10,50) RETURNING item
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM costs WHERE id=costs.item",
    )
    .bind(f.a.item)
    .execute(&f.admin)
    .await
    .unwrap();
    publish(&f.admin, f.a.item, 3, Some("43")).await;
    writer.write(end.clone());
    drop(writer);
    assert_eq!(reply.bytes().await.unwrap(), end);
    let receipt = at_status(&f, id).await;
    assert_eq!(
        receipt["hold_micro_usd"],
        (input_bound * 8 + 500).to_string()
    );
    assert_eq!(receipt["basis"], "provider_final");
    assert_eq!(receipt["input_tokens"], "120");
    assert_eq!(receipt["cached_tokens"], "40");
    assert_eq!(receipt["output_tokens"], "2");
    assert_eq!(
        receipt["cache_write_usage"],
        json!({
            "state":"priced","input_tokens":"120","cached_tokens":"40","ordinary_tokens":"10",
            "write_tokens":"70","by_ttl":{"30m":"30","12h":"40"}
        })
    );
    verify_receipt(&f.admin, id, f.a.item, 496, purchase_bound, "376").await;
    let cache_writes: Value = sqlx::query_scalar(
        "SELECT relay_hosted.platform_usage_overview(24,NULL,clock_timestamp())->'totals'->'activity'->'cache_write_tokens'",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(cache_writes, "70");
    let duplicate = submit(&f, "mixed-writes", &body).send().await.unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), id);
    assert_eq!(f.sends(), (baseline.0 + 1, baseline.1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 496, 5).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_responses_implicit_tariff_honors_a_zero_even_after_an_omitted_counter() {
    let f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    sale(&f.admin, f.a.item, true).await;
    purchase(&f.admin, f.a.item).await;
    qualify_cache(&f.admin, f.a.item, f.space, true, false).await;
    let body = json!({
        "model":MODEL,"input":"x".repeat(150),"max_output_tokens":100,"stream":true,"store":false
    });
    let writer = StreamWriter::arm_for(&f.a, "text/event-stream", Some(body.clone()));
    let missing = response_event("in_progress", 0, usage(120, 40, 2));
    writer.write(missing.clone());
    let mut reply = submit(&f, "zero-after-omitted", &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&reply);
    read_prefix(&mut reply, &missing).await;
    let pending = at_status(&f, id).await;
    assert_eq!(pending["cache_write_usage"], json!({"state":"invalid"}));
    assert!(pending["input_tokens"].is_null() && pending["charge_micro_usd"].is_null());

    let mut zero = usage(120, 40, 2);
    zero["input_tokens_details"]["cache_write_tokens"] = json!(0);
    let complete = response_event("completed", 1, zero);
    writer.write(complete.clone());
    drop(writer);
    assert_eq!(reply.bytes().await.unwrap(), complete);
    let paid = at_status(&f, id).await;
    assert_eq!(paid["basis"], "provider_final");
    assert_eq!(paid["charge_micro_usd"], "266");
    assert!(paid.get("cache_write_usage").is_none());
    verify_receipt(&f.admin, id, f.a.item, 266, 750, "186").await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_responses_bad_terminal_evidence_cannot_reprice_progress_or_double_debit() {
    let f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    sale(&f.admin, f.a.item, false).await;
    purchase(&f.admin, f.a.item).await;
    qualify_cache(&f.admin, f.a.item, f.space, true, false).await;
    let body = json!({
        "model":MODEL,"input":"x".repeat(150),"max_output_tokens":100,"stream":true,
        "prompt_cache_options":{"ttl":"12h"}
    });
    let mut written = usage(120, 40, 2);
    written["input_tokens_details"] = json!({
        "cached_tokens":40,"cache_write_tokens":70,
        "cache_write_tokens_details":{"ttl_30m_tokens":0,"ttl_12h_tokens":70}
    });
    let writer = StreamWriter::arm(&f.a, "text/event-stream");
    let first = response_event("in_progress", 0, written);
    writer.write(first.clone());
    let mut reply = submit(&f, "contradicting-zero", &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&reply);
    read_prefix(&mut reply, &first).await;
    assert_eq!(
        at_status(&f, id).await["cache_write_usage"]["state"],
        "unpriced"
    );

    let mut zero = usage(120, 40, 5);
    zero["input_tokens_details"]["cache_write_tokens"] = json!(0);
    let end = response_event("completed", 1, zero);
    writer.write(end.clone());
    drop(writer);
    assert_eq!(reply.bytes().await.unwrap(), end);
    let pending = at_status(&f, id).await;
    assert_eq!(pending["cache_write_usage"], json!({"state":"invalid"}));
    assert!(pending["input_tokens"].is_null() && pending["charge_micro_usd"].is_null());
    let remaining: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM close_by-clock_timestamp())::double precision
         FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_secs_f64(remaining.max(0.0) + 0.1)).await;
    inference::reconcile_due(&f.worker).await.unwrap();
    inference::reconcile_due(&f.worker).await.unwrap();
    let paid = at_status(&f, id).await;
    assert_eq!(paid["basis"], "provider_partial");
    assert_eq!(paid["charge_micro_usd"], "25");
    assert_eq!(paid["cache_write_usage"], json!({"state":"invalid"}));
    assert!(paid["input_tokens"].is_null());
    payment::assert_wallet(&f.admin, f.space, CREDIT - 25, 3).await;
}
