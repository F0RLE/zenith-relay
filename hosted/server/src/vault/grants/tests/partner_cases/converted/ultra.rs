use super::*;

const HOST: &str = "generativelanguage.googleapis.com";
const POST: &str = "POST /v1beta/interactions:createPerUserQuota";
const SIGNATURE: &str = "c2lnbmVkLXVsdHJh";

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn native_ultra_stored_tools_and_checkpoint_survive_worker_change() {
    run_profile(
        GeminiInteractions,
        GeminiInteractions,
        Scenario::Tools,
        Some(true),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn native_ultra_stateless_tools_require_the_exact_warm_history() {
    run_profile(
        GeminiInteractions,
        GeminiInteractions,
        Scenario::Tools,
        Some(false),
    )
    .await;
}

fn reply(tool: bool) -> Value {
    let (status, steps) = if tool {
        (
            "requires_action",
            json!([
                {"type":"thought","signature":SIGNATURE},
                {"type":"function_call","id":"call_1","name":"echo","arguments":{"value":"OK"}}
            ]),
        )
    } else {
        (
            "completed",
            json!([{"type":"model_output","content":[{"type":"text","text":"done"}]}]),
        )
    };
    json!({"id":"fixture-private-interaction","model":"model","object":"interaction",
        "status":status,"steps":steps,"usage":{"total_input_tokens":8,"total_cached_tokens":2,
        "total_output_tokens":1,"total_tokens":9}})
}

fn frames(tool: bool, cut: bool) -> Vec<u8> {
    let full = reply(tool);
    let mut start = full.clone();
    start["steps"] = json!([]);
    start["status"] = json!("in_progress");
    start["usage"]["total_output_tokens"] = json!(0);
    start["usage"]["total_tokens"] = json!(8);
    let mut events = vec![json!({"event_type":"interaction.created","interaction":start})];
    if tool {
        events.extend([
            json!({"event_type":"step.start","index":0,"step":{"type":"thought"}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":SIGNATURE}}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"step.start","index":1,
                "step":{"type":"function_call","id":"call_1","name":"echo"}}),
            json!({"event_type":"step.delta","index":1,
                "delta":{"type":"arguments_delta","arguments":"{\"value\":\"OK\"}"}}),
            json!({"event_type":"step.stop","index":1}),
        ]);
    } else {
        events.extend([
            json!({"event_type":"step.start","index":0,"step":{"type":"model_output","content":[]}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"done"},
                "metadata":{"total_usage":full["usage"]}}),
            json!({"event_type":"step.stop","index":0}),
        ]);
    }
    if !cut {
        events.push(json!({"event_type":"interaction.completed","interaction":full}));
    }
    events
        .into_iter()
        .map(|v| {
            format!(
                "event: {}\ndata: {v}\n\n",
                v["event_type"].as_str().unwrap()
            )
        })
        .collect::<String>()
        .into_bytes()
}

pub(super) fn script(scenario: Scenario) -> Vec<oauth_peer::WireStep> {
    let step = |path: &str, mime, bytes| (HOST.into(), path.into(), 200, mime, bytes);
    let json = |path, body: Value| step(path, "application/json", body.to_string().into_bytes());
    let mut steps = vec![
        json(
            "GET /v1beta/models",
            json!({"models":[{"name":"models/model"}]}),
        ),
        json(POST, reply(true)),
        step(POST, "text/event-stream", frames(true, false)),
    ];
    if matches!(scenario, Scenario::Tools) {
        steps.push(json(POST, reply(true)));
    }
    steps.push(step(
        POST,
        "text/event-stream",
        frames(false, matches!(scenario, Scenario::Eof)),
    ));
    steps
}

pub(super) fn verify(requests: &[oauth_peer::Request]) {
    for req in requests {
        assert!(req.headers.contains("Bearer fixture-private-original"));
        assert!(req.headers.contains("x-goog-api-client: fixture-version"));
        assert!(!req.headers.contains("x-goog-api-key"));
        assert!(!req.headers.contains("idempotency-key"));
        assert!(!req.headers.contains("client-fixture-dialog"));
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(body["store"], false);
        assert_eq!(body["model"], "model");
        assert_eq!(body["generation_config"]["max_output_tokens"], 64);
        assert_eq!(body["tools"][0]["name"], "echo");
        assert!(body.get("continuation_token").is_none());
        assert!(body.get("previous_interaction_id").is_none());
    }
    let last: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
    let input = last["input"].as_array().unwrap();
    assert_eq!(input.len(), 4);
    assert_eq!(input[1]["signature"], SIGNATURE);
    assert_eq!(input[2]["id"], "call_1");
    assert_eq!(input[3]["type"], "function_result");
    assert_eq!(input[3]["call_id"], "call_1");
}

pub(super) fn native_script(store: bool) -> Vec<oauth_peer::WireStep> {
    let mut script = script(Scenario::Tools);
    let mut first = reply(true);
    first["id"] = json!("interaction_first");
    script[3].4 = first.to_string().into_bytes();
    let mut stream = String::from_utf8(frames(false, false))
        .unwrap()
        .replace("fixture-private-interaction", "interaction_second");
    if store {
        stream = stream.replace(
            "\"status\":\"completed\"",
            "\"status\":\"requires_continuation\",\"continuation_token\":\"fixture-checkpoint\"",
        );
        let mut final_reply = reply(false);
        final_reply["id"] = json!("interaction_final");
        script.push((
            HOST.into(),
            POST.into(),
            200,
            "application/json",
            final_reply.to_string().into_bytes(),
        ));
    }
    script[4].4 = stream.into_bytes();
    script
}

pub(super) async fn exercise(
    db: &PgPool,
    space: Uuid,
    app: Router,
    restarted: Router,
    keys: (&str, &str),
    first: Value,
    store: bool,
) {
    let (key, other) = keys;
    let res = app
        .clone()
        .oneshot(request(key, "initial", &first))
        .await
        .unwrap();
    let status = res.status();
    let raw = to_bytes(res.into_body(), 65536).await.unwrap();
    let reply: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["status"], "requires_action");
    let call_step = &reply["steps"][1];
    assert_eq!(call_step["id"], "call_1");
    let result =
        json!({"type":"function_result","call_id":"call_1","name":"echo","result":"ready"});
    let mut next = first.clone();
    next["stream"] = json!(true);
    next["generation_config"]
        .as_object_mut()
        .unwrap()
        .remove("tool_choice");
    if store {
        next["previous_interaction_id"] = reply["id"].clone();
        next["input"] = json!([result]);
    } else {
        next["input"] = json!([{"type":"user_input","content":[{"type":"text","text":"echo?"}]},call_step,result]);
    }
    payment::assert_wallet(db, space, CREDIT - 24, 3).await;
    let mut changed = next.clone();
    if store {
        changed["input"][0]["call_id"] = json!("unrelated");
    } else {
        changed["input"][1]["arguments"]["value"] = json!("unrelated");
    }
    for (caller, op, body) in [(other, "other", &next), (key, "changed", &changed)] {
        assert!(
            call(&app, caller, op, body, 409)
                .await
                .contains("response_continuation_unavailable")
        );
    }
    let mut different = request(key, "other-dialog", &next);
    different
        .headers_mut()
        .insert("x-session-id", "another".parse().unwrap());
    assert_eq!(app.clone().oneshot(different).await.unwrap().status(), 409);
    if !store {
        // A byte-identical transcript and a routing hint are not a dialog.
        let mut anonymous = request(key, "no-dialog", &next);
        anonymous.headers_mut().remove("x-session-id");
        anonymous
            .headers_mut()
            .insert("x-codex-installation-id", "shared".parse().unwrap());
        assert_eq!(app.clone().oneshot(anonymous).await.unwrap().status(), 409);
        call(&restarted, key, "no-memory", &next, 409).await;
    }
    let worker = if store {
        drop(app);
        restarted
    } else {
        app
    };
    let events = call(&worker, key, "second", &next, 200).await;
    assert!(
        events.contains("interaction.completed") && events.contains("interaction_second"),
        "{events}"
    );
    call(&worker, key, "second", &next, 409).await;
    let bindings: Vec<Value> =
        sqlx::query_scalar("SELECT to_jsonb(b) FROM relay_hosted.gemini_continuation_bindings b")
            .fetch_all(db)
            .await
            .unwrap();
    assert_eq!(bindings.len(), if store { 2 } else { 0 });
    for binding in bindings {
        let text = binding.to_string();
        assert!(
            ![
                "echo?",
                "call_1",
                "interaction_",
                "client-fixture-dialog",
                SIGNATURE,
                "fixture-checkpoint"
            ]
            .iter()
            .any(|value| text.contains(value))
        );
    }
    if store {
        assert!(events.contains("fixture-checkpoint"));
        let mut last = json!({"model":"model","store":true,"previous_interaction_id":"interaction_second",
            "continuation_token":"wrong","generation_config":{"max_output_tokens":64}});
        call(&worker, key, "wrong-checkpoint", &last, 409).await;
        last["continuation_token"] = json!("fixture-checkpoint");
        call(&worker, key, "checkpoint", &last, 200).await;
        let after = json!({"model":"model","store":true,"previous_interaction_id":"interaction_final",
            "input":"next","generation_config":{"max_output_tokens":64}});
        sqlx::query("UPDATE relay_hosted.gemini_continuation_bindings SET expires_at=now()-interval '1 second'")
            .execute(db).await.unwrap();
        call(&worker, key, "expired", &after, 409).await;
        payment::assert_wallet(db, space, CREDIT - 72, 7).await;
    } else {
        payment::assert_wallet(db, space, CREDIT - 48, 15).await;
        after_tool_answer(&worker, key, next, &events).await;
        payment::assert_wallet(db, space, CREDIT - 72, 19).await;
    }
}

pub(super) fn verify_native(requests: &[oauth_peer::Request], store: bool) {
    assert_eq!(requests.len(), 6);
    for request in &requests[1..] {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["store"], store);
        assert!(!request.headers.contains("client-fixture-dialog"));
    }
    if store {
        let second: Value = serde_json::from_slice(&requests[4].body).unwrap();
        assert_eq!(second["previous_interaction_id"], "interaction_first");
        assert_eq!(second["input"].as_array().unwrap().len(), 1);
        assert_eq!(second["input"][0]["type"], "function_result");
        let last: Value = serde_json::from_slice(&requests[5].body).unwrap();
        assert_eq!(last["previous_interaction_id"], "interaction_second");
        assert_eq!(last["continuation_token"], "fixture-checkpoint");
        assert!(last.get("input").is_none());
    } else {
        verify(&requests[1..5]);
        let second: Value = serde_json::from_slice(&requests[4].body).unwrap();
        let last: Value = serde_json::from_slice(&requests[5].body).unwrap();
        let input = last["input"].as_array().unwrap();
        assert_eq!(input.len(), 6);
        assert_eq!(&input[..4], second["input"].as_array().unwrap());
        assert_eq!(input[4]["content"][0]["text"], "done");
        assert_eq!(input[5]["content"][0]["text"], "next question");
        assert!(last.get("previous_interaction_id").is_none());
    }
}
