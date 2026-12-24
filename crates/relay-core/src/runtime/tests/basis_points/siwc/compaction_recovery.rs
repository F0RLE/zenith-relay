use super::*;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, Upgrade, WebSocket};

pub(super) fn siwc_only(runtime: &GatewayRuntime) {
    assert!(runtime.update_key_scope(
        "key-1",
        crate::CandidateScope {
            account_ids: Some(BTreeSet::from(["synthetic-account-0".into()])),
            ..Default::default()
        }
    ));
}

fn foreign_history() -> Value {
    json!([
        {"role":"user","content":"Old task before the checkpoint"},
        {"type":"compaction","encrypted_content":"foreign-ciphertext"},
        {"role":"assistant","content":"Old text retained after the checkpoint"},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Continue with the next step."}]}
    ])
}

fn readable_history() -> Vec<Value> {
    let input = foreign_history();
    vec![input[0].clone(), input[2].clone(), input[3].clone()]
}

#[tokio::test]
async fn siwc_http_foreign_compaction_recovery_keeps_the_same_chat_working() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let runtime = runtime(&siwc, &native).await;
    siwc_only(&runtime);
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    let request = |chat: &str, input: Value| {
        client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", chat)
            .json(&json!({"model":"gpt-test","input":input}))
            .send()
    };

    let mut reply = super::json::completed_response();
    *crate::poison::mutex(&siwc.state.generation_body) = reply.clone();
    let first: Value = request("recovery-test", foreign_history())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["id"], reply["id"]);

    let mut replay = foreign_history();
    replay.as_array_mut().unwrap().extend([
        first["output"][0].clone(),
        json!({"role":"user","content":"Next turn in the same chat"}),
    ]);
    reply["id"] = json!("resp_recovered_next");
    *crate::poison::mutex(&siwc.state.generation_body) = reply;
    let next = request("recovery-test", replay).await.unwrap();
    assert_eq!(
        next.status(),
        StatusCode::OK,
        "{}",
        next.text().await.unwrap()
    );

    let healthy = json!([{"role":"user","content":"An unaffected chat"}]);
    let other = request("different-test-chat", healthy.clone())
        .await
        .unwrap();
    assert_eq!(other.status(), StatusCode::OK);
    let sent = crate::poison::mutex(&siwc.state.generation_bodies);
    let mut recovered = readable_history();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["input"], json!(recovered));
    recovered.extend([
        first["output"][0].clone(),
        json!({"role":"user","content":"Next turn in the same chat"}),
    ]);
    assert_eq!(sent[1]["input"], json!(recovered));
    assert_eq!(sent[2]["input"], healthy);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn automatic_compaction_recovery_refuses_opaque_references_and_generic_api_requests() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    let runtime = runtime(&siwc, &native).await;
    siwc_only(&runtime);
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    let history = foreign_history();
    let cases = [
        (false, history.clone(), StatusCode::BAD_REQUEST),
        (true, json!([history[1]]), StatusCode::BAD_REQUEST),
        (
            true,
            json!([history[1], history[3], {"type":"item_reference","id":"msg_old"}]),
            StatusCode::BAD_REQUEST,
        ),
        (
            true,
            json!([history[1], history[3], {"type":"mcp_approval_response","approval_request_id":"mcpr_old","approve":true}]),
            StatusCode::BAD_REQUEST,
        ),
        (
            true,
            json!([history[1], history[3], {"type":"function_call_output",
            "call_id":"call_unknown","output":"Synthetic result"}]),
            StatusCode::CONFLICT,
        ),
    ];
    for (codex, input, expected_status) in cases {
        let request = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":input}));
        let request = if codex {
            request.header("x-codex-session-id", "unsafe-compaction")
        } else {
            request
        };
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), expected_status, "{input}");
        if expected_status == StatusCode::BAD_REQUEST {
            assert_eq!(
                response.json::<Value>().await.unwrap()["error"]["code"],
                "adapter_compaction_unsupported",
                "{input}"
            );
        }
    }
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

pub(super) async fn send_frame(socket: &mut WebSocket, mut frame: Value) -> Value {
    frame["type"] = json!("response.create");
    frame["model"] = json!("gpt-test");
    socket.send(Message::Text(frame.to_string())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(message) = socket.next().await {
            if let Message::Text(text) = message.unwrap() {
                let event: Value = serde_json::from_str(&text).unwrap();
                if matches!(
                    event["type"].as_str(),
                    Some("response.completed" | "response.failed" | "error")
                ) {
                    return event;
                }
            }
        }
        panic!("missing recovery terminal event");
    })
    .await
    .unwrap()
}

pub(super) async fn connect(base: &str) -> WebSocket {
    retry_admission::bounded_client()
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("x-codex-session-id", "recovery-test-ws")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap()
}

fn codex_text_compaction(input: Value) -> Value {
    json!({"input":input,"tools":[],"tool_choice":"auto","parallel_tool_calls":false,
        "client_metadata":{"x-codex-turn-metadata":json!({
            "request_kind":"compaction","compaction":{"implementation":"responses",
                "trigger":"auto","phase":"mid_turn","reason":"context_limit"}
        }).to_string()}})
}

#[tokio::test]
async fn siwc_codex_text_compaction_keeps_the_verified_tool_turn_on_its_socket() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let runtime = runtime(&siwc, &native).await;
    siwc_only(&runtime);
    let (base, task) = recovery::gateway(runtime).await;
    let mut socket = connect(&base).await;
    let developer = json!({"type":"message","role":"developer","content":"Keep the context"});
    let user = json!({"type":"message","role":"user","content":"Look it up"});
    let call = json!({"type":"function_call","id":"fc_lookup","call_id":"call_lookup",
        "name":"lookup","arguments":"{}","status":"completed"});
    let result = json!({"type":"function_call_output","call_id":"call_lookup","output":"Found"});
    let instruction = json!({"type":"message","role":"user",
        "content":[{"type":"input_text","text":"Summarize this turn"}]});
    *crate::poison::mutex(&siwc.state.generation_body) = json!({
        "id":"resp_lookup","status":"completed","model":"gpt-test","output":[call]
    });
    let first = send_frame(
        &mut socket,
        json!({"input":[developer,user],"tool_choice":"auto","parallel_tool_calls":true,
            "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}},
                     {"type":"web_search"}]}),
    )
    .await;
    assert_eq!(first["response"]["output"][0], call, "{first}");

    // Codex opens a second client socket for the same chat and replays the
    // public history, not a trigger or a predecessor ID.
    let mut compact_socket = connect(&base).await;
    let reply = super::json::completed_response();
    *crate::poison::mutex(&siwc.state.generation_body) = reply.clone();
    let compact = send_frame(
        &mut compact_socket,
        codex_text_compaction(json!([developer, user, call, result, instruction])),
    )
    .await;
    assert_eq!(compact["response"]["output"], reply["output"], "{compact}");
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    let wire = crate::poison::mutex(&siwc.state.websocket_bodies);
    assert_eq!(wire.len(), 2);
    assert_eq!(wire[0]["input"][0]["type"], "additional_tools");
    assert_eq!(wire[1]["previous_response_id"], "resp_lookup");
    assert_eq!(wire[1]["input"], json!([result, instruction]));
    assert_eq!(wire[1]["tools"], json!([]));
    assert_eq!(wire[1]["tool_choice"], "none");
    assert_eq!(wire[1]["parallel_tool_calls"], false);
    let sent = crate::poison::mutex(&siwc.state.generation_bodies);
    let declaration = &wire[0]["input"][0];
    assert_eq!(
        sent[1]["input"],
        json!([declaration, developer, user, call, result, instruction])
    );
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_codex_text_compaction_does_not_retry_or_complete_a_rejected_stream() {
    let siwc = AccessServer::start(json!([]), false).await;
    let backup = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let runtime = runtime(&siwc, &backup).await;
    runtime.set_route_recovery_enabled(true);
    let (base, task) = recovery::gateway(runtime).await;
    let mut socket = connect(&base).await;
    let user = json!({"type":"message","role":"user","content":"Initial task"});
    let reply = super::json::completed_response();
    *crate::poison::mutex(&siwc.state.generation_body) = reply.clone();
    let first = send_frame(
        &mut socket,
        json!({"input":[user],"tools":[{"type":"function","name":"lookup",
            "parameters":{"type":"object"}}],"parallel_tool_calls":true}),
    )
    .await;
    assert_eq!(first["response"]["id"], reply["id"], "{first}");
    let delta = json!({"type":"response.output_text.delta","delta":"Partial summary"});
    let failure = json!({"type":"error","status":400,"error":{
        "type":"invalid_request_error","code":"invalid_prompt","message":"Invalid prompt"
    }});
    crate::poison::mutex(&siwc.state.stream_bodies)
        .push_back(format!("data: {delta}\n\ndata: {failure}\n\n").into_bytes());
    let instruction = json!({"type":"message","role":"user","content":"Summarize"});
    let rejected = send_frame(
        &mut socket,
        codex_text_compaction(json!([user, reply["output"][0], instruction])),
    )
    .await;
    assert_eq!(rejected["error"]["code"], "invalid_prompt", "{rejected}");
    let wire = crate::poison::mutex(&siwc.state.websocket_bodies);
    assert_eq!(wire.len(), 2);
    assert_eq!(wire[1]["previous_response_id"], reply["id"]);
    assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_websocket_foreign_compaction_recovery_preserves_owned_tool_continuation() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let runtime = runtime(&siwc, &native).await;
    siwc_only(&runtime);
    let (base, task) = recovery::gateway(runtime).await;
    let mut socket = connect(&base).await;
    let tools = json!([{"type":"function","name":"lookup","parameters":{"type":"object"}}]);
    *crate::poison::mutex(&siwc.state.generation_body) = json!({
        "id":"resp_compressed_chat_warmup","status":"completed","model":"gpt-test","output":[],
        "usage":{"input_tokens":3,"output_tokens":0}
    });
    let warmup = send_frame(
        &mut socket,
        json!({"input":[],"tools":tools,"generate":false}),
    )
    .await;
    assert_eq!(warmup["type"], "response.completed", "{warmup}");
    let history = foreign_history();
    let refused = send_frame(
        &mut socket,
        json!({"input":[history[1], history[3]],"tools":tools,
            "previous_response_id":warmup["response"]["id"]}),
    )
    .await;
    assert_eq!(
        refused["error"]["code"], "previous_response_not_found",
        "{refused}"
    );
    assert_eq!(refused["error"]["param"], "previous_response_id");
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);

    let call = json!({"type":"function_call","id":"fc_recovered","call_id":"call_recovered",
        "name":"lookup","arguments":"{}","status":"completed"});
    *crate::poison::mutex(&siwc.state.generation_body) = json!({
        "id":"resp_recovered_call","status":"completed","model":"gpt-test","output":[call]
    });
    let first = send_frame(&mut socket, json!({"input":history,"tools":tools})).await;
    assert_eq!(first["response"]["output"][0], call, "{first}");

    *crate::poison::mutex(&siwc.state.generation_body) = super::json::completed_response();
    let result =
        json!({"type":"function_call_output","call_id":"call_recovered","output":"New result"});
    let next = send_frame(
        &mut socket,
        json!({"input":[result],"tools":tools,
        "previous_response_id":first["response"]["id"]}),
    )
    .await;
    assert_eq!(next["type"], "response.completed", "{next}");
    let sent = crate::poison::mutex(&siwc.state.generation_bodies);
    let [warmup, reissued, continued] = sent.as_slice() else {
        panic!("expected a warmup, full replay and tool result");
    };
    assert_eq!(warmup["prompt_cache_options"]["prewarm"], true);
    let mut expected = readable_history();
    expected.insert(0, reissued["input"][0].clone());
    assert_eq!(expected[0]["type"], "additional_tools");
    assert_eq!(reissued["input"], json!(expected));
    expected.extend([call, result]);
    assert_eq!(continued["input"], json!(expected));
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}
