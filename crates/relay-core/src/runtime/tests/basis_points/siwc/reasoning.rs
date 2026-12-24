use super::*;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, Upgrade, WebSocket};

pub(super) fn reasoning_stream(response: &Value) -> Vec<u8> {
    let mut pending = crate::gateway::test_support::basis_points_stream(response);
    let mut wire = Vec::new();
    while let Some(frame) = crate::protocol::take_sse_event(&mut pending) {
        let Ok(mut event) = serde_json::from_slice::<Value>(&crate::protocol::sse_data(&frame))
        else {
            wire.extend(frame);
            continue;
        };
        if event["type"] == "response.output_item.added" && event["item"]["type"] == "reasoning" {
            event["item"]["encrypted_content"] = json!("synthetic-added-cipher");
        } else if event["type"] == "response.completed" {
            event["response"]["output"][0]["encrypted_content"] =
                json!("synthetic-terminal-cipher");
        }
        wire.extend(format!("data: {event}\n\n").as_bytes());
    }
    wire
}

fn first_response() -> Value {
    json!({"id":"resp_siwc_reasoning","status":"completed","model":"gpt-test","output":[
        {"type":"reasoning","id":"rs_siwc","status":"completed","summary":[],
            "encrypted_content":"synthetic-done-cipher"},
        {"type":"function_call","id":"fc_siwc","call_id":"call_siwc","name":"lookup",
            "arguments":"{}","status":"completed"}
    ]})
}

fn request() -> Value {
    json!({"model":"gpt-test","input":[{"role":"user","content":"Synthetic first turn"}],
        "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}],
        "reasoning":{"effort":"high"}})
}

fn result() -> Value {
    json!({"type":"function_call_output","call_id":"call_siwc","output":"Synthetic tool result"})
}

fn answer() -> Value {
    json!({"id":"resp_siwc_answer","status":"completed","model":"gpt-test","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Synthetic next answer"}]}
    ]})
}

fn assert_replayed(body: &Value) {
    assert_eq!(body["input"][1], request()["input"][0]);
    assert_eq!(body["input"][2], first_response()["output"][0]);
    assert_eq!(body["input"][3], first_response()["output"][1]);
    assert_eq!(body["input"][4], result());
    assert_eq!(body["reasoning"], request()["reasoning"]);
    assert!(body.get("previous_response_id").is_none());
    assert!(!body.to_string().contains("synthetic-terminal-cipher"));
    assert!(!body.to_string().contains("synthetic-added-cipher"));
}

#[tokio::test]
async fn siwc_preserves_hosted_image_and_function_history_on_the_account_wire() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.generation_body) = answer();
    let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
    let mut payload = request();
    payload["max_output_tokens"] = json!(128);
    payload["include"] = json!(["reasoning.encrypted_content"]);
    payload["input"][0]["content"] = json!([{"type":"input_text","text":"Describe."},
        {"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}]);
    let history = payload["input"].as_array_mut().unwrap();
    history.extend(
        first_response()["output"]
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    history.push(result());
    let turn = crate::gateway::hosted::HostedTextRequest::parse(
        &"/v1/responses".parse().unwrap(),
        &serde_json::to_vec(&payload).unwrap(),
    )
    .unwrap();
    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("content-type", "application/json")
        .body(turn.body().to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
    assert_eq!(bodies.len(), 1);
    let sent = &bodies[0];
    assert_eq!(sent["input"][0]["tools"], payload["tools"]);
    assert_eq!(
        &sent["input"].as_array().unwrap()[1..],
        payload["input"].as_array().unwrap()
    );
    assert_eq!(sent["reasoning"], payload["reasoning"]);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_reasoning_http_tool_roundtrip_retains_completed_state() {
    reasoning_http_tool_roundtrip(true).await;
}

#[tokio::test]
async fn siwc_reasoning_http_json_tool_roundtrip_retains_completed_state() {
    reasoning_http_tool_roundtrip(false).await;
}

async fn reasoning_http_tool_roundtrip(upstream_stream: bool) {
    for stream in [false, true] {
        for previous_id in [false, true] {
            let siwc = AccessServer::start(json!([]), false).await;
            let native = AccessServer::start(json!([]), false).await;
            siwc.state
                .stream_generations
                .store(upstream_stream, Ordering::SeqCst);
            if upstream_stream {
                crate::poison::mutex(&siwc.state.stream_bodies)
                    .push_back(reasoning_stream(&first_response()));
            } else {
                crate::poison::mutex(&siwc.state.generation_replies)
                    .push_back((StatusCode::OK, first_response()));
            }
            *crate::poison::mutex(&siwc.state.generation_body) = answer();
            let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
            let client = retry_admission::bounded_client();
            let mut payload = request();
            payload["stream"] = json!(stream);
            let first = client
                .post(format!("{base}/v1/responses"))
                .bearer_auth("local-secret")
                .json(&payload)
                .send()
                .await
                .unwrap();
            let status = first.status();
            assert_eq!(
                first.headers()["content-type"],
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                }
            );
            let text = first.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            assert!(text.contains("synthetic-done-cipher"), "{text}");
            if !stream {
                let response: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(response["output"], first_response()["output"]);
            }
            if previous_id {
                payload["previous_response_id"] = first_response()["id"].clone();
                payload["input"] = json!([result()]);
            } else {
                payload["input"].as_array_mut().unwrap().extend(
                    first_response()["output"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .cloned(),
                );
                payload["input"].as_array_mut().unwrap().push(result());
            }
            let next = client
                .post(format!("{base}/v1/responses"))
                .bearer_auth("local-secret")
                .json(&payload)
                .send()
                .await
                .unwrap();
            let status = next.status();
            let text = next.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            assert!(text.contains("Synthetic next answer"), "{text}");
            let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
            assert_eq!(bodies.len(), 2);
            assert_replayed(&bodies[1]);
            assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
            task.abort();
        }
    }
}

#[tokio::test]
async fn siwc_reasoning_websocket_tool_roundtrip_retains_completed_state() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    crate::poison::mutex(&siwc.state.stream_bodies).push_back(reasoning_stream(&first_response()));
    *crate::poison::mutex(&siwc.state.generation_body) = answer();
    let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
    let mut socket = retry_admission::bounded_client()
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    let mut payload = request();
    payload["type"] = json!("response.create");
    for turn in 0..2 {
        if turn == 1 {
            payload["previous_response_id"] = first_response()["id"].clone();
            payload["input"] = json!([result()]);
        }
        complete_turn(&mut socket, &payload).await;
    }
    let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
    assert_eq!(bodies.len(), 2);
    assert_replayed(&bodies[1]);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

async fn complete_turn(socket: &mut WebSocket, payload: &Value) {
    socket
        .send(Message::Text(payload.to_string()))
        .await
        .unwrap();
    let terminal = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(message) = socket.next().await {
            if let Message::Text(text) = message.unwrap() {
                let event: Value = serde_json::from_str(&text).unwrap();
                if matches!(
                    event["type"].as_str(),
                    Some(
                        "response.completed" | "response.failed" | "response.incomplete" | "error"
                    )
                ) {
                    return event;
                }
            }
        }
        panic!("Synthetic SIWC socket closed before completion");
    })
    .await
    .unwrap();
    assert_eq!(terminal["type"], "response.completed", "{terminal}");
}

#[tokio::test]
async fn siwc_codex_persistent_picker_and_turns_respect_mode_and_policy() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use std::collections::BTreeMap;

    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let model = "gpt-123-future";
    siwc.reply_with(StatusCode::OK, json!({"models":[{
        "slug":model,"display_name":"Future Test","visibility":"list","multi_agent_version":"v2",
        "supported_reasoning_levels":[{"effort":"max"},{"effort":"ultra"},{"effort":"persistent"}]
    }]}));
    let mut reply = answer();
    reply["model"] = json!(model);
    *crate::poison::mutex(&siwc.state.generation_body) = reply;
    let mut runtime = runtime(&siwc, &native).await;
    let catalog = ModelMetadataCatalog::from_models_dev_json(
        r#"{"gpt-123-future":{"reasoning":true,"tool_call":true,"reasoning_effort_levels":["low","medium","high","xhigh","max"]}}"#,
    )
    .unwrap();
    Arc::get_mut(&mut runtime)
        .unwrap()
        .provider_metadata
        .reference_catalog = Some(ModelMetadataCatalogHandle::new(catalog));
    assert!(runtime.update_account_models("synthetic-account-0", &[model.into()]));
    compaction_recovery::siwc_only(&runtime);
    let set_allowed = |levels: &[&str]| {
        runtime
            .set_model_reasoning_allowed_levels(BTreeMap::from([(
                "group:openai".into(),
                levels.iter().copied().map(str::to_owned).collect(),
            )]))
            .unwrap();
    };
    set_allowed(&["low", "medium", "high", "xhigh", "max"]);
    let (base, task) = recovery::gateway(runtime.clone()).await;
    let client = retry_admission::bounded_client();
    let refresh = || async {
        client
            .get(format!("{base}/v1/models?client_version=0.177.1"))
            .bearer_auth("local-secret")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let catalog = refresh().await;
    let row = &catalog["models"][0];
    assert_eq!(row["slug"], model, "{catalog}");
    assert_eq!(row["display_name"], "Future Test");
    assert_eq!(row["supported_reasoning_levels"][5]["effort"], "ultra");
    assert_eq!(row["supported_reasoning_levels"][6]["effort"], "persistent");
    let mut payload = json!({
        "model":model, "stream":true, "input":[{"role":"user","content":"Synthetic task"}],
        "tools":[{"type":"namespace","name":"clock","tools":[
            {"type":"function","name":"curr_time","parameters":{"type":"object"}},
            {"type":"function","name":"sleep","parameters":{"type":"object"}}
        ]}],
        "tool_choice":"auto","reasoning":{"effort":"disabled","summary":"auto"},
        "client_metadata":{"x-codex-turn-metadata":json!({"reasoning_effort":"persistent"}).to_string()}
    });
    let post = || {
        client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("originator", "codex_cli_rs")
    };
    for effort in ["ultra", "persistent", "disabled"] {
        let mut invalid = payload.clone();
        invalid.as_object_mut().unwrap().remove("client_metadata");
        invalid["reasoning"]["effort"] = json!(effort);
        let denied = post().json(&invalid).send().await.unwrap();
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST, "{effort}");
    }
    let response = post().json(&payload).send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("response.completed"), "{text}");
    // A listed account can supply just the model identity. Codex can still
    // send a Persistent turn even when its open picker predates the refresh.
    runtime.set_official_codex_modes(crate::catalog::official_codex_mode_rows(&json!({
        "models":[{"slug":model,"multi_agent_version":"v2","supported_reasoning_levels":[
            {"effort":"max"},{"effort":"ultra"},{"effort":"persistent"}
        ]}]
    })));
    siwc.reply_with(
        StatusCode::OK,
        json!({"models":[{"slug":model,"visibility":"list"}]}),
    );
    let sparse = refresh().await;
    let mut socket = client
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("originator", "codex_cli_rs")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    payload.as_object_mut().unwrap().remove("stream");
    payload["type"] = json!("response.create");
    let deadline = json!({"type":"reasoning_deadline","id":"rd_synthetic",
        "deadline":"2026-12-13T14:00:00Z","reason":"activated"});
    let mut timed = answer();
    timed["id"] = json!("resp_persistent_ws");
    timed["model"] = json!(model);
    timed["output"]
        .as_array_mut()
        .unwrap()
        .insert(0, deadline.clone());
    *crate::poison::mutex(&siwc.state.generation_body) = timed;
    complete_turn(&mut socket, &payload).await;
    assert_eq!(
        sparse["models"][0]["supported_reasoning_levels"],
        row["supported_reasoning_levels"]
    );
    let mut next_reply = answer();
    next_reply["id"] = json!("resp_fixed_ws");
    next_reply["model"] = json!(model);
    *crate::poison::mutex(&siwc.state.generation_body) = next_reply;
    let fixed = json!({"type":"response.create","model":model,
        "input":[{"role":"user","content":"Synthetic follow-up"}],
        "previous_response_id":"resp_persistent_ws",
        "reasoning":{"effort":"max"}});
    complete_turn(&mut socket, &fixed).await;
    let ultra = json!({
        "model":model, "stream":true, "input":[{"role":"user","content":"Synthetic task"}],
        "tools":[{"type":"namespace","name":"collaboration","tools":[
            {"type":"function","name":"spawn_agent","parameters":{"type":"object"}},
            {"type":"function","name":"wait_agent","parameters":{"type":"object"}}
        ]}],
        "reasoning":{"effort":"max"},
        "client_metadata":{"x-codex-turn-metadata":json!({"reasoning_effort":"ultra"}).to_string()}
    });
    let response = post().json(&ultra).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let text = response.text().await.unwrap();
    assert!(text.contains("response.completed"), "{text}");
    payload.as_object_mut().unwrap().remove("type");
    payload["stream"] = json!(true);
    for allowed in [&["medium"][..], &[][..], &["ultra", "persistent"][..]] {
        set_allowed(allowed);
        for request in [&payload, &ultra] {
            let denied = post().json(request).send().await.unwrap();
            assert_eq!(denied.status(), StatusCode::BAD_REQUEST, "{allowed:?}");
        }
    }
    // The account withdraws both modes while Max and tools remain available.
    set_allowed(&["low", "medium", "high", "xhigh", "max"]);
    siwc.reply_with(
        StatusCode::OK,
        json!({"models":[{
            "slug":model,"visibility":"list","multi_agent_version":"v2",
            "supported_reasoning_levels":[{"effort":"max"}]
        }]}),
    );
    let refreshed = refresh().await;
    let levels = refreshed["models"][0]["supported_reasoning_levels"]
        .as_array()
        .unwrap();
    assert_eq!(levels.len(), 5);
    assert_eq!(levels[4]["effort"], "max");
    for stale in [&payload, &ultra] {
        let denied = post().json(stale).send().await.unwrap();
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    }
    let bodies = crate::poison::mutex(&siwc.state.generation_bodies).clone();
    assert_eq!(bodies.len(), 4);
    for body in &bodies[..2] {
        assert_eq!(body["model"], model);
        assert_eq!(
            body["reasoning"],
            json!({"summary":"auto","experimental":{"persistent":{"deadline":"24h"}}})
        );
        let tools = body["tools"].as_array().unwrap();
        assert!(tools.contains(&json!({"type":"clock"})), "{tools:?}");
        assert!(tools.contains(&payload["tools"][0]), "{tools:?}");
        assert_eq!(body["store"], false);
    }
    assert_eq!(bodies[2]["reasoning"], fixed["reasoning"]);
    assert!(bodies[2]["input"].as_array().unwrap().contains(&deadline));
    assert_eq!(bodies[3]["reasoning"], ultra["reasoning"]);
    let tools = bodies[3]["tools"].as_array().unwrap();
    assert!(tools.contains(&ultra["tools"][0]), "{tools:?}");

    // A listed model can reject just the hosted clock, even though the
    // installed picker advertises Persistent. Do not silently retry as Max.
    siwc.reply_with(
        StatusCode::OK,
        json!({"models":[{"slug":model,"visibility":"list"}]}),
    );
    assert_eq!(
        refresh().await["models"][0]["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    crate::poison::mutex(&siwc.state.generation_replies).push_back((
        StatusCode::BAD_REQUEST,
        json!({"error":{"type":"invalid_request_error","message":"Unsupported tool type: clock"}}),
    ));
    let refusal = post().json(&payload).send().await.unwrap();
    assert_eq!(
        refusal.status(),
        StatusCode::BAD_REQUEST,
        "{:?}",
        refusal.text().await
    );
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 5);
    let refreshed = refresh().await;
    let efforts = &refreshed["models"][0]["supported_reasoning_levels"];
    assert_eq!(efforts.as_array().unwrap().len(), 6, "{refreshed}");
    assert_eq!(efforts[5]["effort"], "ultra");
    let stale = post().json(&payload).send().await.unwrap();
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
    let message = stale.text().await.unwrap();
    assert!(
        message.contains("Persistent") && message.contains("Select Max"),
        "{message}"
    );
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 5);
    let max =
        json!({"model":model,"stream":true,"input":"Synthetic task","reasoning":{"effort":"max"}});
    for request in [&max, &ultra] {
        let reply = post().json(request).send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        assert!(reply.text().await.unwrap().contains("response.completed"));
    }
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 7);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}
