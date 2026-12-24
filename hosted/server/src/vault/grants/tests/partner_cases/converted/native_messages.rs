//! The native qualifier shares the same isolated TLS and accounting fixture
//! as the converted Claude routes, but must prove its own profile.
use super::*;

fn parallel() -> Value {
    let mut reply = message(true);
    reply["content"] = json!([
        {"type":"redacted_thinking","data":"opaque"},
        reply["content"][0],
        {"type":"tool_use","id":"toolu_two","name":"echo","input":{"value":"SECOND"}}
    ]);
    reply
}

fn parallel_stream() -> String {
    let mut start = parallel();
    let blocks = start["content"].take();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    start["usage"]["output_tokens"] = json!(0);
    let mut events = vec![json!({"type":"message_start","message":start})];
    for (index, block) in blocks.as_array().unwrap().iter().enumerate() {
        let mut part = block.clone();
        if block["type"] == "tool_use" {
            part["input"] = json!({});
        }
        events.push(json!({"type":"content_block_start","index":index,"content_block":part}));
        if block["type"] == "tool_use" {
            events.push(json!({"type":"content_block_delta","index":index,
                "delta":{"type":"input_json_delta","partial_json":block["input"].to_string()}}));
        }
        events.push(json!({"type":"content_block_stop","index":index}));
    }
    events.extend([
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":1}}),
        json!({"type":"message_stop"}),
    ]);
    events.iter().map(|v| format!("data: {v}\n\n")).collect()
}

async fn exercise(complete: bool) {
    let (cluster, admin, disabled) = fixture().await;
    let (vault, source) = claude::converted_source(&admin, disabled).await;
    let endpoint = Claude.hosted_endpoint().unwrap();
    text_store::install_roles(&cluster, &admin).await;
    let cfg = Config::parse(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/config.example.toml"
    )))
    .unwrap();
    let pool = async |role: &str| db::connect(&cfg, &cluster.dsn(role)).await.unwrap();
    let qualifier = pool("route_qualifier").await;
    let (scope, space) = workspace(&admin).await;
    let bearer = key(&admin, scope, space).await;
    let item = Uuid::new_v4();
    let mut steps = script(Scenario::Tools);
    steps.truncate(3);
    steps[1].4 = parallel().to_string().into_bytes();
    if complete {
        steps[2].4 = parallel_stream().into_bytes();
        steps.push(steps[2].clone());
    } else {
        steps[2].4 = frames(false).into_bytes();
    }
    let (http, peer) = oauth_peer::serve_bytes(steps, "").await;
    let (_, mut policy) = device_intake::saved_binding(source, &endpoint, true);
    policy.fixture_client = Some(http);
    let features = json!([
        "function_tools",
        "tool_choice",
        "parallel_tool_calls",
        "reasoning"
    ]);
    let spec = json!({
        "id":item,"scope":scope,"source":source,"source_label":"Fixture","endpoint":endpoint,
        "model":"model","provider_revision":1,"proxy_revision":0,"uses_proxy":false,
        "max_input_bytes":8192,"max_output_tokens":2048,"tokens_per_byte":1,"overhead_tokens":0,
        "close_after_s":65,"valid_for_s":3600,"message_features":features
    });
    let check = async |p: &Value| qualify(&cluster, &qualifier, &vault, &policy, p).await;
    check(&spec).await.unwrap();
    publish_included(&admin, item).await;
    let app = controlled_worker(&pool("route_worker").await, &vault, &policy).await;
    let listing = async || {
        let models = call(&app, &bearer, "models", &Value::Null, 200).await;
        let v = serde_json::from_str::<Value>(&models).unwrap();
        v["data"][0].clone()
    };
    let before = listing().await;
    assert_eq!(before["relay_http_features"], features);
    assert_eq!(before["relay_http_stream_features"], json!([]));
    let mut body = initial(Messages);
    body["stream"] = json!(true);
    body["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":false});
    body["thinking"] = json!({"type":"adaptive"});
    body["max_tokens"] = json!(2048);
    call(&app, &bearer, "before-check", &body, 400).await;
    let op = Uuid::new_v4();
    let step = |phase| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.text_stream_check($1,$2,$3,$4,$5)",
        )
        .bind(ORIGIN)
        .bind(scope)
        .bind(op)
        .bind(item)
        .bind(phase)
        .fetch_one(&qualifier)
    };
    let prepared = step("prepare").await.unwrap().unwrap();
    assert_eq!(prepared["message_features"], features);
    assert!(step("claim").await.unwrap().is_none());
    let stream = json!({"id":op,"scope":scope,"stream_inventory":item});
    let result = check(&stream).await;
    if complete {
        result.unwrap();
        check(&stream).await.unwrap();
        assert_eq!(listing().await["relay_http_stream_features"], features);
        fund(&admin, space, &pool("route_payment").await).await;
        let events = call(&app, &bearer, "parallel", &body, 200).await;
        assert!(events.contains("toolu_two") && events.contains("message_stop"));
        call(&app, &bearer, "parallel", &body, 409).await;
        payment::assert_wallet(&admin, space, CREDIT - 24, 3).await;
    } else {
        assert!(result.unwrap_err().contains("requested output"));
        assert!(step("record").await.unwrap().is_none());
        assert!(check(&stream).await.is_err());
        assert_eq!(listing().await["relay_http_stream_features"], json!([]));
        call(&app, &bearer, "after-rejection", &body, 400).await;
    }
    let sends = peer.await.unwrap();
    assert_eq!(sends.len(), if complete { 4 } else { 3 });
    for (i, request) in sends[1..].iter().enumerate() {
        let sent: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(sent["thinking"]["type"], "adaptive");
        assert_eq!(sent["tool_choice"]["disable_parallel_tool_use"], false);
        assert_eq!(sent["stream"].as_bool().unwrap_or_default(), i > 0);
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn native_claude_parallel_stream_checks_the_same_profile_before_billing() {
    exercise(true).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn native_claude_text_stream_cannot_confirm_reasoning_or_parallel_calls() {
    exercise(false).await;
}
