use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn messages_reuse_one_settled_hint_across_json_and_stream_but_not_across_keys() {
    let f = Fixture::new().await;
    let wire = WireApi::Messages;
    // At equal prices a fresh worker would select the smaller item ID.
    // Only the other source can start the conversation over SSE.
    let one = prepare_native(&f, wire, CLAUDE).await;
    let two = prepare_native(&f, wire, CLAUDE).await;
    let (source, cold) = if one.item > two.item {
        (one, two)
    } else {
        (two, one)
    };
    publish(&f.admin, source.item, 1, None).await;
    let arm = || {
        let writer = StreamWriter::arm(&source, "text/event-stream");
        for frame in message_frames() {
            writer.write(frame);
        }
    };
    arm();
    text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
        .await
        .unwrap();
    let (_, other) = issue(&f.admin, f.scope, f.space).await;
    let config = include_str!("../../../config.example.toml");
    let mut first = None;
    for (op, key, stream, expected) in [
        ("start", &f.bearer, true, source.item),
        ("child", &f.bearer, false, source.item),
        ("different", &other, false, cold.item),
    ] {
        let (_worker, url) = workspace_dispatch_cases::start_text_worker(&f, config).await;
        let mut body = hosted_probe_body(wire, CLAUDE, "OK", 64, stream);
        if stream {
            arm();
        } else {
            body["metadata"] =
                json!({"user_id":r#"{"session_id":"sub","parent_session_id":"parent"}"#});
        }
        let mut req = f
            .http
            .post(url.replace("/v1/responses", "/v1/messages"))
            .header("idempotency-key", op)
            .json(&body);
        if stream {
            req = req.header("x-claude-code-session-id", "parent");
        }
        let response = authorized(req, wire, key)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let rid = request_id(&response);
        let _ = response.bytes().await.unwrap();
        let (fingerprint, item): (Vec<u8>, Uuid) = sqlx::query_as(
            "SELECT h.fingerprint,a.item FROM relay_hosted.text_route_hints h
             JOIN relay_hosted.text_requests r ON r.id=h.preferred
             JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
             WHERE r.id=$1 AND r.execution='completed' AND r.accounting='settled'",
        )
        .bind(rid)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(item, expected, "selected source for {op}");
        assert_eq!(fingerprint.len(), 32);
        if let Some(start) = first.as_ref() {
            assert_eq!(&fingerprint == start, key == &f.bearer);
        } else {
            first = Some(fingerprint);
        }
    }
    assert_eq!(source.provider.sends.load(SeqCst), 4);
    assert_eq!(cold.provider.sends.load(SeqCst), 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn compatible_text_and_count_routes_do_not_inherit_native_tools() {
    let f = Fixture::new().await;
    let source = qualify_native(&f, WireApi::Messages, CLAUDE).await;
    token_count::check(&f, source.item, f.space, 1, "verified").await;
    let initial = source.provider.sends.load(SeqCst);
    let mut body = json!({"model":CLAUDE,"messages":[{"role":"user","content":"OK"}],
        "tools":[{"name":"example","input_schema":{"type":"object"}}]});
    for (path, status) in [("/v1/messages/count_tokens", 403), ("/v1/messages", 400)] {
        if status == 400 {
            body["max_tokens"] = json!(64);
        }
        let reply = f
            .http
            .post(format!("{}{path}", f.server.url))
            .header("x-api-key", &f.bearer)
            .header("anthropic-version", "2023-06-01")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), status);
        assert!(!reply.headers().contains_key("x-request-id"));
    }
    assert_eq!(source.provider.sends.load(SeqCst), initial);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

async fn checked_source(f: &Fixture, features: &Value) -> Uuid {
    // Exercise the real SQL contracts without contacting a provider. No
    // route for this endpoint is installed in the fixture worker.
    let qualifier = qualifier(f).await;
    let source = Uuid::new_v4();
    let item = Uuid::new_v4();
    let endpoint = "https://api.anthropic.com/v1/messages";
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    let profile = json!({
        "id":item,"scope":f.scope,"source":source,"provider_revision":1,
        "proxy_revision":0,"uses_proxy":false,"endpoint":endpoint,
        "model":CLAUDE,"source_label":"Native check","max_input_bytes":100000,"max_output_tokens":2048,
        "tokens_per_byte":1,"overhead_tokens":0,"close_after_s":65,"valid_for_s":1800,
        "direct_ipv4":"1.1.1.1","message_features":features
    });
    let step = |body: &Value, action| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.text_check_step($1,$2,$3,$4,1,0,false,$5,$6)",
        )
        .bind(&f.origin)
        .bind(f.scope)
        .bind(item)
        .bind(source)
        .bind(body.clone())
        .bind(action)
        .fetch_one(&qualifier)
    };
    let mut wrong = profile.clone();
    wrong["message_features"] = json!(["tool_choice"]);
    assert_eq!(step(&wrong, "prepare").await.unwrap(), "denied");
    wrong["message_features"] = json!(["function_tools", "parallel_tool_calls"]);
    assert_eq!(step(&wrong, "prepare").await.unwrap(), "denied");
    wrong["message_features"] = json!(["reasoning", "reasoning"]);
    assert_eq!(step(&wrong, "prepare").await.unwrap(), "denied");
    wrong["message_features"] = json!(["images", "unknown"]);
    assert_eq!(step(&wrong, "prepare").await.unwrap(), "denied");
    wrong["message_features"] = json!(["function_tools"]);
    assert_eq!(step(&profile, "prepare").await.unwrap(), "prepared");
    assert_eq!(step(&wrong, "claim").await.unwrap(), "conflict");
    assert_eq!(step(&profile, "claim").await.unwrap(), "claimed");
    let recorded: bool = sqlx::query_scalar(
        "SELECT relay_hosted.record_text_check($1,$2,$3,$4,1,0,false,$5,$6,
           'Native check',100000,2048,1,0,65,1800,'1.1.1.1'::inet,NULL::inet)",
    )
    .bind(&f.origin)
    .bind(f.scope)
    .bind(item)
    .bind(source)
    .bind(endpoint)
    .bind(CLAUDE)
    .fetch_one(&qualifier)
    .await
    .unwrap();
    assert!(recorded);
    assert_eq!(step(&wrong, "prepare").await.unwrap(), "conflict");
    assert_eq!(step(&profile, "prepare").await.unwrap(), "done");
    sqlx::query(
        "WITH price AS (INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
         VALUES($1,1,1,0.20,3) RETURNING item)
         UPDATE relay_hosted.text_model_rules r SET admitted=true,purchase_revision=1 FROM price p WHERE r.id=p.item",
    )
    .bind(item)
    .execute(&f.admin)
    .await
    .unwrap();
    token_count::check(f, item, f.space, 1, "verified").await;
    item
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn message_features_are_bound_to_one_qualified_item_before_dispatch() {
    let f = Fixture::new().await;
    let features = json!([
        "images",
        "function_tools",
        "tool_choice",
        "parallel_tool_calls",
        "structured_output"
    ]);
    let item = checked_source(&f, &features).await;
    let other = checked_source(&f, &json!(["reasoning"])).await;
    publish(&f.admin, item, 1, None).await;
    let listed = token_count::listed(&f, &f.bearer, CLAUDE).await;
    assert_eq!(listed["relay_http_features"], features);
    assert_eq!(listed["relay_http_stream_features"], json!([]));
    assert_eq!(listed["formats"]["input"], json!(["text", "image"]));
    assert_eq!(listed["count_tokens"], true);
    let check = |required: Value| f.features_allowed(&f.worker, CLAUDE, required);
    for (required, allowed) in [
        (features.clone(), true),
        (json!(["reasoning"]), true),
        (json!(["function_tools", "reasoning"]), false),
        (json!(["images"]), true),
        (json!(["images", "reasoning"]), false),
        (json!(["structured_output", "reasoning"]), false),
    ] {
        let accepted = check(json!({"wire":"messages","features":required})).await;
        assert_eq!(accepted, allowed);
        assert!(!check(json!({"wire":"messages","features":required,"stream":true})).await);
    }
    assert!(!check(json!(["function_tools"])).await);
    let proof = digest(&SHA256, f.bearer.as_bytes());
    let count = |required: Value, claim: Option<Uuid>| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.key_text_count_route($1,$2,$3,'messages',$4,128,$5,1,$6)",
        )
        .bind(&f.origin)
        .bind(f.key)
        .bind(proof.as_ref())
        .bind(CLAUDE)
        .bind(claim)
        .bind(required)
        .fetch_one(&f.worker)
    };
    for (required, expected) in [(features.clone(), item), (json!(["reasoning"]), other)] {
        let gate = count(required.clone(), None).await.unwrap();
        assert_eq!(gate["item"], json!(expected));
        assert_eq!(gate["message_features"], required);
    }
    let rejected = count(features.clone(), Some(other)).await.unwrap();
    assert_eq!(rejected["result"], "unoffered");
    let claimed = count(features.clone(), Some(item)).await.unwrap();
    assert_eq!(claimed["result"], "claimed");
    let (state, request, attempt): (String, Uuid, Uuid) = sqlx::query_as(
        "SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,NULL,$4,$4,$5,512,64,false,'messages',NULL,0::smallint)",
    )
    .bind(&f.origin)
    .bind(f.key)
    .bind(proof.as_ref())
    .bind(SEAL)
    .bind(CLAUDE)
    .fetch_one(&f.worker)
    .await
    .unwrap();
    assert_eq!(state, "new");
    let quote: Value =
        sqlx::query_scalar("SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5)")
            .bind(&f.origin)
            .bind(request)
            .bind(attempt)
            .bind(f.key)
            .bind(SEAL)
            .fetch_one(&f.worker)
            .await
            .unwrap();
    let routes = quote["items"].as_array().unwrap();
    for required in [features, json!(["reasoning"])] {
        assert!(routes.iter().any(|r| r["message_features"] == required));
    }
}
