use super::*;

mod reactivation;
mod suffix;

const SESSION: &str = "synthetic-discovery-replay";

fn physical_payloads(
    events: &[crate::UsageEvent],
) -> impl Iterator<Item = &crate::usage::RequestPayloadDiagnostics> {
    events.iter().rev().filter_map(|event| {
        if event.is_request_completion() {
            return None;
        }
        event
            .routing
            .as_ref()?
            .transport
            .as_ref()?
            .request_payload
            .as_ref()
    })
}

async fn turn(client: &reqwest::Client, base: &str, body: &Value, session: &str) -> Value {
    let response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("x-codex-session-id", session)
        .json(body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    terminal(&text, body["stream"] == true)
}

fn list_catalog(stream: bool) -> Value {
    let mut body = request(stream);
    let mut list = body["tools"][32]["tools"][0].clone();
    list["name"] = json!("list");
    let mut stat = list.clone();
    stat["name"] = json!("stat");
    body["tools"][32]["tools"]
        .as_array_mut()
        .unwrap()
        .extend([list, stat]);
    body
}

fn lookup_tools(id: &str, names: &[&str]) -> Value {
    let mut reply = lookup(id);
    reply["output"][0]["arguments"] = json!(json!({"names":names}).to_string());
    reply
}

fn list_call() -> Value {
    let mut call = calls()["output"][0].clone();
    call["id"] = json!("fc_native_list");
    call["call_id"] = json!("call_native_list");
    call["name"] = json!("list");
    response("resp_native_list", json!([call]))
}

async fn peer_closed(upstream: &AccessServer) {
    tokio::time::timeout(
        Duration::from_secs(3),
        upstream.state.websocket_closed.notified(),
    )
    .await
    .expect("the synthetic upstream closed the old socket");
}

#[tokio::test]
async fn siwc_catalog_reconnect_restores_definitions_and_resumes_with_only_the_new_result() {
    for (stream, grow_namespace) in [(false, false), (true, true)] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state
            .stream_generations
            .store(stream, Ordering::SeqCst);
        *crate::poison::mutex(&siwc.state.websocket_close_after) =
            Some("resp_native_answer".into());
        let mut replies = vec![
            (
                StatusCode::OK,
                lookup_tools("resp_lookup_for_reconnect", &["files.list"]),
            ),
            (StatusCode::OK, answer()),
        ];
        if grow_namespace {
            replies.push((
                StatusCode::OK,
                lookup_tools("resp_lookup_after_reconnect", &["files.stat"]),
            ));
        }
        replies.extend([
            (StatusCode::OK, list_call()),
            (
                StatusCode::OK,
                response("resp_after_list", answer()["output"].clone()),
            ),
        ]);
        crate::poison::mutex(&siwc.state.generation_replies).extend(replies);

        let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
        let client = retry_admission::bounded_client();
        let mut body = list_catalog(stream);
        let mut historical = body["tools"][32].clone();
        historical["tools"].as_array_mut().unwrap().truncate(1);
        body["input"].as_array_mut().unwrap().insert(
            0,
            json!({"type":"additional_tools","role":"developer","tools":[historical]}),
        );
        let first = turn(&client, &base, &body, SESSION).await;
        assert_eq!(first["output"], answer()["output"]);
        peer_closed(&siwc).await;
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(first["output"].as_array().unwrap());
        input.push(json!({"role":"user","content":"List the synthetic files"}));

        let second = turn(&client, &base, &body, SESSION).await;
        assert_eq!(second["output"], list_call()["output"]);
        let result = json!({
            "type":"function_call_output","call_id":"call_native_list","output":"Synthetic list"
        });
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(second["output"].as_array().unwrap());
        input.push(result.clone());
        assert_eq!(
            turn(&client, &base, &body, SESSION).await["id"],
            "resp_after_list"
        );

        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        let last = 3 + usize::from(grow_namespace);
        assert_eq!(frames.len(), last + 1);
        assert_eq!(
            frames[1]["previous_response_id"],
            "resp_lookup_for_reconnect"
        );
        assert!(frames[2].get("previous_response_id").is_none());
        let full = frames[2]["input"].as_array().unwrap();
        assert!(full.contains(&body["input"][0]));
        assert!(full.contains(&body["input"][2]));
        assert!(full.iter().all(|item| item.get("call_id").is_none()));
        let mut restored = body["tools"][32].clone();
        restored["tools"].as_array_mut().unwrap().truncate(2);
        assert_eq!(full.last().unwrap()["tools"], json!([restored]));
        if grow_namespace {
            assert_eq!(
                frames[3]["previous_response_id"],
                "resp_lookup_after_reconnect"
            );
            assert_eq!(frames[3]["input"][1]["tools"], json!([body["tools"][32]]));
        }
        assert_eq!(frames[last]["previous_response_id"], "resp_native_list");
        assert_eq!(frames[last]["input"], json!([result]));
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_reconnect_never_restores_unproven_definitions() {
    for change in [
        "schema",
        "schema_order",
        "namespace",
        "history",
        "lane",
        "grant",
        "rejected",
        "incomplete",
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        let mut first = response("resp_catalog_first", answer()["output"].clone());
        if change == "rejected" {
            let mut call = list_call()["output"][0].clone();
            call["arguments"] = json!("{}");
            first["output"].as_array_mut().unwrap().push(call);
        } else if change == "incomplete" {
            first["status"] = json!("incomplete");
        }
        *crate::poison::mutex(&siwc.state.websocket_close_after) =
            Some("resp_catalog_first".into());
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (
                StatusCode::OK,
                lookup_tools("resp_lookup_private", &["files.list"]),
            ),
            (StatusCode::OK, first),
            (StatusCode::OK, answer()),
        ]);
        let runtime = runtime(&siwc, &native).await;
        // Keep this probe on SIWC after rejected output degrades its route.
        {
            let mut scheduler = runtime.lock_scheduler();
            let mut alternative = scheduler.candidate("synthetic-account-1").unwrap().clone();
            alternative.model_rules.excluded.insert("gpt-test".into());
            scheduler.upsert(alternative);
        }
        let (base, task) = recovery::gateway(runtime.clone()).await;
        let client = retry_admission::bounded_client();
        let mut body = list_catalog(false);
        body["tools"][32]["tools"][1]["parameters"]["properties"] =
            json!({"path":{"type":"string"},"limit":{"type":"integer"}});
        let first = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", SESSION)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = first.status();
        let first: Value = first.json().await.unwrap();
        if change == "rejected" {
            assert_eq!(status, StatusCode::BAD_GATEWAY);
            assert_eq!(first["error"]["code"], "adapter_upstream_response_invalid");
        } else {
            assert_eq!(status, StatusCode::OK, "{change}: {first}");
            if change != "incomplete" {
                body["input"]
                    .as_array_mut()
                    .unwrap()
                    .extend_from_slice(first["output"].as_array().unwrap());
            }
        }
        peer_closed(&siwc).await;
        match change {
            "schema" => body["tools"][32]["tools"][1]["description"] = json!("Updated schema"),
            "schema_order" => {
                body["tools"][32]["tools"][1]["parameters"]["properties"] =
                    json!({"limit":{"type":"integer"},"path":{"type":"string"}});
            }
            "namespace" => body["tools"][32]["description"] = json!("Updated namespace"),
            "history" => {
                let mut declaration = body["tools"][32].clone();
                declaration["tools"] =
                    json!([{"type":"function","name":"legacy","parameters":{"type":"object"}}]);
                body["input"].as_array_mut().unwrap().push(json!({
                    "type":"additional_tools","role":"developer","tools":[declaration]
                }));
            }
            "grant" => {
                let candidate = "synthetic-account-0";
                let authority = &runtime.account_state.executors[candidate].token_authority;
                let tokens = authority.tokens(candidate).await.unwrap();
                authority
                    .register(candidate, tokens, AccountAuthState::Active)
                    .await
                    .unwrap();
            }
            _ => {}
        }
        body["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","content":"Continue"}));
        let lane = if change == "lane" {
            "different-lane"
        } else {
            SESSION
        };
        turn(&client, &base, &body, lane).await;
        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 3, "{change}");
        assert_eq!(
            frames[1]["previous_response_id"], "resp_lookup_private",
            "{change}"
        );
        assert!(frames[2].get("previous_response_id").is_none(), "{change}");
        let full = frames[2]["input"].as_array().unwrap();
        assert!(
            full.iter().all(|item| item.get("call_id").is_none()),
            "{change}"
        );
        assert_eq!(
            full.last(),
            body["input"].as_array().unwrap().last(),
            "{change}"
        );
        assert_eq!(
            siwc.state.websocket_requests.load(Ordering::SeqCst),
            2,
            "{change}"
        );
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_rejected_tool_never_becomes_a_socket_checkpoint() {
    use crate::usage::FullRequestReason;

    for stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let mut message = answer()["output"][0].clone();
        message["id"] = json!("msg_before_rejection");
        let mut call = calls()["output"][0].clone();
        call["arguments"] = json!("{}");
        let rejected = response("resp_rejected_tool", json!([message, call]));
        let recovered = response("resp_recovered", answer()["output"].clone());
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (StatusCode::OK, rejected),
            (StatusCode::OK, recovered),
            (StatusCode::OK, answer()),
        ]);
        let mut runtime = runtime(&siwc, &native).await;
        {
            let mut scheduler = runtime.lock_scheduler();
            let mut alternative = scheduler.candidate("synthetic-account-1").unwrap().clone();
            alternative.model_rules.excluded.insert("gpt-test".into());
            scheduler.upsert(alternative);
        }
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        let declaration = json!({
            "type":"additional_tools","role":"developer","tools":[body["tools"][32]]
        });
        body["input"].as_array_mut().unwrap().push(declaration);
        let failed = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", SESSION)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = failed.status();
        let text = failed.text().await.unwrap();
        assert!(text.contains("adapter_upstream_response_invalid"), "{text}");
        assert!(!text.contains("call_native_read"), "{text}");
        if stream {
            assert_eq!(status, StatusCode::OK);
            assert!(events(&text).any(|event| event["type"] == "response.output_text.delta"));
        } else {
            assert_eq!(status, StatusCode::BAD_GATEWAY);
        }
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);

        // Even a byte-identical replay of the rejected provider call is not
        // evidence that Relay emitted or accepted it.
        body["input"].as_array_mut().unwrap().extend([
            message,
            call,
            json!({"type":"function_call_output","call_id":"call_native_read","output":"synthetic"}),
        ]);
        let recovery = turn(&client, &base, &body, SESSION).await;
        assert_eq!(recovery["id"], "resp_recovered");
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(recovery["output"].as_array().unwrap());
        let followup = json!({"role":"user","content":"Synthetic follow-up"});
        input.push(followup.clone());
        turn(&client, &base, &body, SESSION).await;

        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 3);
        assert_eq!(
            frames[1].get("previous_response_id"),
            None,
            "stream={stream}"
        );
        assert_eq!(frames[2]["previous_response_id"], "resp_recovered");
        assert_eq!(frames[2]["input"], json!([followup]));
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        let events = crate::poison::mutex(&usage);
        let attempts: Vec<_> = events
            .iter()
            .filter(|event| !event.is_request_completion())
            .collect();
        assert_eq!(attempts.len(), 3);
        assert!(!attempts[0].success);
        let transport = attempts[1]
            .routing
            .as_ref()
            .and_then(|routing| routing.transport.as_ref())
            .unwrap();
        assert_eq!(transport.connection_reused, Some(true));
        assert_eq!(
            transport
                .request_payload
                .as_ref()
                .unwrap()
                .full_request_reason,
            Some(FullRequestReason::SocketCheckpointUnavailable)
        );
        task.abort();
    }
}

fn sparse_terminal_stream(reply: &Value) -> Vec<u8> {
    let mut normal = crate::gateway::test_support::basis_points_stream(reply);
    let mut sparse = Vec::new();
    while let Some(frame) = crate::protocol::take_sse_event(&mut normal) {
        let data = crate::protocol::sse_data(&frame);
        if let Ok(mut event) = serde_json::from_slice::<Value>(&data)
            && event["type"] == "response.completed"
        {
            event["response"]["output"] = json!([]);
            sparse.extend_from_slice(format!("data: {event}\n\n").as_bytes());
        } else {
            sparse.extend_from_slice(&frame);
        }
    }
    sparse
}

#[tokio::test]
async fn siwc_catalog_replay_sends_only_new_results_after_private_lookup() {
    use crate::usage::ToolCatalogRepresentation;

    for (stream, already_loaded, repeat) in [
        (false, false, false),
        (true, false, true),
        (true, true, false),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let mut search = lookup("resp_private_lookup");
        if repeat {
            search["output"].as_array_mut().unwrap().insert(0, json!({
                "id":"rs_public","type":"reasoning","summary":[],"encrypted_content":"synthetic-opaque",
                "metadata":{"turn_id":"12345678-1234-1234-1234-123456789abc"},
                "internal_chat_message_metadata_passthrough":{"turn_id":"12345678-1234-1234-1234-123456789abc"}
            }));
        }
        let mut replies = vec![(StatusCode::OK, search)];
        if repeat {
            replies.push((StatusCode::OK, lookup("resp_repeated_lookup")));
        }
        let followup = response("resp_native_followup", answer()["output"].clone());
        replies.extend([
            (StatusCode::OK, calls()),
            (StatusCode::OK, answer()),
            (StatusCode::OK, followup),
        ]);
        // Tool items are complete in the stream, but their terminal only has usage.
        crate::poison::mutex(&siwc.state.stream_bodies).extend(
            replies[..2 + usize::from(repeat)]
                .iter()
                .map(|(_, reply)| sparse_terminal_stream(reply)),
        );
        crate::poison::mutex(&siwc.state.generation_replies).extend(replies);
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let mut runtime = runtime(&siwc, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        body["input"][0]["content"] = json!("Synthetic history. ".repeat(32_000));
        if already_loaded {
            let loaded = json!({"type":"additional_tools","role":"developer","tools":[
                body["tools"][32],body["tools"][33]
            ]});
            body["input"].as_array_mut().unwrap().insert(0, loaded);
        }
        let mut reply = turn(&client, &base, &body, SESSION).await;
        if repeat {
            assert_eq!(reply["output"][0]["id"], "rs_public");
            reply["output"][0]
                .as_object_mut()
                .unwrap()
                .remove("metadata");
        }
        let results = json!([
            {"type":"function_call_output","call_id":"call_native_read","output":"Synthetic read"},
            {"type":"custom_tool_call_output","call_id":"call_native_edit","output":"Synthetic edit"}
        ]);
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(reply["output"].as_array().unwrap());
        input.extend_from_slice(results.as_array().unwrap());
        let next = turn(&client, &base, &body, SESSION).await;
        assert_eq!(next["output"], answer()["output"]);
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(next["output"].as_array().unwrap());
        let last = json!({"role":"user","content":"Synthetic follow-up"});
        input.push(last.clone());
        turn(&client, &base, &body, SESSION).await;

        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        let after = 2 + usize::from(repeat);
        assert_eq!(frames.len(), after + 2);
        assert_eq!(frames[1]["previous_response_id"], "resp_private_lookup");
        let lookup_result = |frame: &Value| -> Value {
            serde_json::from_str(frame["input"][0]["output"].as_str().unwrap()).unwrap()
        };
        let available = json!({"loaded":[],"already_available":["files.read","edit"]});
        if already_loaded {
            assert_eq!(lookup_result(&frames[1]), available);
            assert_eq!(frames[1]["input"].as_array().unwrap().len(), 1);
        } else {
            assert_eq!(
                lookup_result(&frames[1]),
                json!({"loaded":["files.read","edit"]})
            );
            assert_eq!(frames[1]["input"].as_array().unwrap().len(), 2);
        }
        if repeat {
            assert_eq!(frames[2]["previous_response_id"], "resp_repeated_lookup");
            assert_eq!(lookup_result(&frames[2]), available);
            assert_eq!(frames[2]["input"].as_array().unwrap().len(), 1);
        }
        let bytes = |frame: &Value| serde_json::to_vec(frame).unwrap().len();
        let sent = bytes(&frames[after]);
        assert_eq!(
            frames[after]["previous_response_id"], "resp_native_calls",
            "first turn after discovery sent {sent} JSON bytes"
        );
        assert_eq!(frames[after]["input"], results);
        assert!(sent < 2048 && bytes(&frames[0]) > 600_000);
        eprintln!("synthetic SIWC discovery replay: {sent} JSON bytes");
        assert_eq!(
            frames[after + 1]["previous_response_id"],
            "resp_native_answer"
        );
        assert_eq!(frames[after + 1]["input"], json!([last]));
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        let mut expected = bodies[after - 1]["input"].as_array().unwrap().clone();
        expected.extend_from_slice(calls()["output"].as_array().unwrap());
        expected.extend_from_slice(results.as_array().unwrap());
        assert!(bodies[after]["input"].as_array().unwrap() == &expected);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);

        let events = crate::poison::mutex(&usage);
        let sends: Vec<_> = events
            .iter()
            .filter(|event| !event.is_request_completion())
            .collect();
        assert_eq!(sends.len(), after + 2);
        for (i, event) in sends.iter().enumerate() {
            let tools = &event.tool_use;
            let catalog = tools.basis_points_catalog.as_ref().unwrap();
            assert_eq!(
                catalog.representation,
                Some(ToolCatalogRepresentation::NativeAdditionalTools)
            );
            assert_eq!(event.input_tokens, Some(100));
            assert_eq!(event.effective_reasoning_effort.as_deref(), Some("high"));
            let lookup_round = i < after - 1;
            let client_calls = if i == after - 1 { 2 } else { 0 };
            assert_eq!(
                tools.upstream_tool_call_count,
                Some(if lookup_round { 1 } else { client_calls })
            );
            assert_eq!(tools.tool_call_count, client_calls);
            if lookup_round {
                let lookup = catalog.lookup.as_ref().unwrap();
                let newly_loaded = if i == 0 && !already_loaded { 2 } else { 0 };
                assert_eq!(lookup.exact_calls, 1);
                assert_eq!(lookup.newly_loaded_tools, newly_loaded);
                assert_eq!(lookup.already_available_calls, u8::from(newly_loaded == 0));
            } else {
                assert!(catalog.lookup.is_none());
            }
            let transport = event.routing.as_ref().unwrap().transport.as_ref().unwrap();
            if (1..after).contains(&i) {
                let preparation = transport.request_preparation.as_ref().unwrap();
                assert!(preparation.body_ms.is_none());
                let measured = preparation.catalog_ms.unwrap()
                    + preparation.context_accounting_ms.unwrap()
                    + preparation.serialization_ms.unwrap();
                assert!(transport.request_preparation_ms.unwrap() >= measured);
                assert!(transport.websocket_send_to_terminal_ms.is_some());
            }
            if i == after - 1 {
                if stream {
                    assert!(
                        transport.client_first_sse_chunk_ms.unwrap()
                            <= transport.client_first_output_ms.unwrap()
                    );
                } else {
                    assert!(transport.client_first_sse_chunk_ms.is_none());
                }
            }
        }
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_results_keep_only_inert_search_after_public_discovery() {
    for stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (StatusCode::OK, lookup("resp_hidden")),
            (StatusCode::OK, calls()),
            (StatusCode::OK, answer()),
        ]);
        let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        let search = json!({"type":"web_search","external_web_access":false});
        body["tools"].as_array_mut().unwrap().push(search.clone());
        let reply = turn(&client, &base, &body, SESSION).await;
        let results = [
            json!({"type":"function_call_output","call_id":"call_native_read","output":"read"}),
            json!({"type":"custom_tool_call_output","call_id":"call_native_edit","output":"edit"}),
        ];
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(reply["output"].as_array().unwrap());
        input.extend_from_slice(&results);
        body["tools"] = json!([]);
        body["parallel_tool_calls"] = json!(false);
        let text = turn(&client, &base, &body, SESSION).await;
        assert_eq!(text["output"], answer()["output"]);
        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 3);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert_eq!(frames[2]["previous_response_id"], "resp_native_calls");
        assert_eq!(frames[2]["input"], json!(results));
        assert_eq!(frames[2]["tools"], json!([search]));
        assert_eq!(frames[2]["tools"], frames[1]["tools"]);
        assert_eq!(frames[2]["tool_choice"], "none");
        assert_eq!(frames[2]["parallel_tool_calls"], false);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_replay_continues_only_verified_history_with_current_tool_authority() {
    for (stream, edited, traced, keep_catalog) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (true, true, false, false),
        (false, false, true, false),
        (true, false, true, false),
        (false, false, true, true),
        (true, false, true, true),
        (true, true, true, true),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let mut discovery = lookup("resp_hidden");
        let mut completed_calls = calls();
        if traced {
            let trace = json!({"turn_id":"00000000-0000-4000-8000-000000000001"});
            discovery["output"].as_array_mut().unwrap().insert(
                0,
                json!({
                    "id":"rs_public","type":"reasoning","summary":[],
                    "encrypted_content":"synthetic-opaque","metadata":trace,
                    "internal_chat_message_metadata_passthrough":trace
                }),
            );
            for item in completed_calls["output"].as_array_mut().unwrap() {
                item["metadata"] = trace.clone();
                item["internal_chat_message_metadata_passthrough"] = trace.clone();
            }
        }
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (StatusCode::OK, discovery),
            (StatusCode::OK, completed_calls),
            (StatusCode::OK, answer()),
            (
                StatusCode::OK,
                response("resp_text", answer()["output"].clone()),
            ),
        ]);
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let mut runtime = runtime(&siwc, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        if traced {
            body["tools"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"web_search"}));
        }
        body["input"][0]["content"] = json!("Synthetic history. ".repeat(32_000));
        let reply = turn(&client, &base, &body, SESSION).await;
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(reply["output"].as_array().unwrap());
        input.extend([
            json!({"type":"function_call_output","call_id":"call_native_read","output":"read"}),
            json!({"type":"custom_tool_call_output","call_id":"call_native_edit","output":"edit"}),
        ]);
        let next = turn(&client, &base, &body, SESSION).await;
        let suffix = json!({"role":"user","content":"Summarize in text."});
        let input = body["input"].as_array_mut().unwrap();
        if traced {
            assert_eq!(input[1]["id"], "rs_public");
            for item in &mut input[1..4] {
                assert!(item.as_object_mut().unwrap().remove("metadata").is_some());
            }
        }
        if edited {
            let result = input
                .iter_mut()
                .find(|item| item["type"] == "function_call_output")
                .unwrap();
            result["output"] = json!("changed synthetic result");
        }
        input.extend_from_slice(next["output"].as_array().unwrap());
        input.push(suffix.clone());
        if !keep_catalog {
            body["tools"] = json!([]);
            body["parallel_tool_calls"] = json!(false);
        }
        let full_bytes = serde_json::to_vec(&body).unwrap().len();
        let text = turn(&client, &base, &body, SESSION).await;
        assert_eq!(text["output"], answer()["output"]);
        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 4);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        let frame = &frames[3];
        if keep_catalog {
            let events = crate::poison::mutex(&usage);
            let mut sends = physical_payloads(&events);
            let payload = sends.next().unwrap();
            assert_eq!(payload.socket_prior_turn_omissions, Some(3));
            assert_eq!(payload.socket_catalog_disabled, None);
            assert_eq!(frame["tools"], frames[2]["tools"]);
            assert_eq!(frame["tool_choice"], frames[2]["tool_choice"]);
            assert_eq!(frame["parallel_tool_calls"], true);
            if edited {
                assert!(frame.get("previous_response_id").is_none());
                let public = payload
                    .socket_input_comparison
                    .unwrap()
                    .public_input
                    .unwrap();
                assert_eq!(public.content_differences, 1);
                let blocker = public.first_unverified_difference.unwrap();
                assert_eq!(
                    blocker.previous_kind,
                    crate::usage::SocketReplayItemKind::FunctionCallOutput
                );
            } else {
                assert_eq!(frame["previous_response_id"], "resp_native_answer");
                assert_eq!(frame["input"], json!([suffix]));
            }
            task.abort();
            continue;
        }
        assert_eq!(frame["tools"], json!([]));
        assert_eq!(frame["parallel_tool_calls"], false);
        let sent = serde_json::to_vec(frame).unwrap().len();
        let events = crate::poison::mutex(&usage);
        let last = events
            .iter()
            .rev()
            .find(|e| !e.is_request_completion())
            .unwrap();
        assert_eq!(last.tool_use.client_tool_count, 0);
        assert!(last.tool_use.basis_points_catalog.is_none());
        let transport = last.routing.as_ref().unwrap().transport.as_ref().unwrap();
        let payload = transport.request_payload.as_ref().unwrap();
        assert_eq!(payload.json_bytes, sent as u64);
        assert_eq!(payload.socket_previous_web_search_declared, Some(traced));
        assert_eq!(payload.web_search_declared, Some(false));
        assert_eq!(
            payload.socket_prior_turn_omissions,
            Some(if traced { 3 } else { 0 })
        );
        if edited {
            assert!(frame.get("previous_response_id").is_none());
            assert_eq!(frame["input"], body["input"]);
            assert!(payload.socket_catalog_disabled.is_none());
            let comparison = payload.socket_input_comparison.unwrap();
            assert_eq!(
                comparison.history_rejection,
                Some(crate::usage::SocketHistoryRejection::PriorInput)
            );
            let public = comparison.public_input.unwrap();
            assert!(public.previous_generated > 0);
            assert_eq!(public.content_differences, 1);
            assert_eq!(public.first_unverified_difference, public.first_difference);
            assert_eq!(
                public.first_difference.unwrap().previous_kind,
                crate::usage::SocketReplayItemKind::FunctionCallOutput
            );
        } else {
            assert_eq!(frame["previous_response_id"], "resp_native_answer");
            assert_eq!(frame["input"], json!([suffix]));
            assert_eq!(frame["tool_choice"], "none");
            assert!(sent < 2048 && full_bytes > 600_000);
            assert_eq!(payload.socket_catalog_disabled, Some(true));
            assert!(payload.socket_input_comparison.is_none());
            if traced {
                assert_eq!(
                    payload.socket_output_reconciled,
                    Some(crate::usage::SocketOutputReconciliation::OmittedDuplicateTurnMetadata)
                );
            }
        }
        eprintln!(
            "SIWC text-only: edited={edited}, traced={traced}, client JSON {full_bytes} bytes, WS frame JSON {sent} bytes"
        );
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_materialized_public_traces_need_a_fresh_completed_prefix() {
    for (stream, public_delta, client_history, edited) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (true, true, false, false),
        (false, true, true, false),
        (false, false, true, false),
        (true, false, false, true),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let trace = json!({"turn_id":"00000000-0000-4000-8000-000000000003"});
        let mut discovery = lookup("resp_materialized_lookup");
        discovery["output"].as_array_mut().unwrap().insert(
            0,
            json!({"id":"rs_public","type":"reasoning","summary":[],
                "encrypted_content":"opaque","metadata":trace,
                "internal_chat_message_metadata_passthrough":trace}),
        );
        let mut outputs = calls();
        for item in outputs["output"].as_array_mut().unwrap() {
            item["metadata"] = trace.clone();
            item["internal_chat_message_metadata_passthrough"] = trace.clone();
        }
        *crate::poison::mutex(&siwc.state.websocket_close_after) = Some("resp_before_close".into());
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (StatusCode::OK, discovery),
            (StatusCode::OK, outputs),
            (
                StatusCode::OK,
                response("resp_before_close", answer()["output"].clone()),
            ),
            (StatusCode::OK, answer()),
            (
                StatusCode::OK,
                response("resp_no_tools", answer()["output"].clone()),
            ),
        ]);
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let mut runtime = runtime(&siwc, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = if stream { || false } else { || true };
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        body["input"][0]["content"] = json!("Synthetic history. ".repeat(32_000));
        let mut history = body["input"].as_array().unwrap().clone();
        let first = turn(&client, &base, &body, SESSION).await;
        history.extend_from_slice(first["output"].as_array().unwrap());
        assert_eq!(history[1]["metadata"], trace);
        let results = json!([
            {"type":"function_call_output","call_id":"call_native_read","output":"read"},
            {"type":"custom_tool_call_output","call_id":"call_native_edit","output":"edit"}
        ]);
        history.extend_from_slice(results.as_array().unwrap());
        if public_delta {
            // No client predecessor ID. The live socket alone proves this
            // prefix, which can seed the *next* scoped replay after approval.
            body["input"] = json!(history);
        } else {
            body["input"] = results;
            body["previous_response_id"] = first["id"].clone();
        }
        let before_close = turn(&client, &base, &body, SESSION).await;
        peer_closed(&siwc).await;
        history.extend_from_slice(before_close["output"].as_array().unwrap());
        let resume = json!({"role":"user","content":"Continue."});
        history.push(resume.clone());
        if client_history {
            body.as_object_mut().unwrap().remove("previous_response_id");
            body["input"] = json!(history);
        } else {
            body["previous_response_id"] = before_close["id"].clone();
            body["input"] = json!([resume]);
        }
        let resumed = turn(&client, &base, &body, SESSION).await;
        history.extend_from_slice(resumed["output"].as_array().unwrap());
        for item in &mut history[1..4] {
            assert_eq!(
                item.as_object_mut().unwrap().remove("metadata"),
                Some(trace.clone())
            );
        }
        if edited {
            history[1]["encrypted_content"] = json!("different");
        }
        let suffix = json!({"role":"user","content":"Text only."});
        history.push(suffix.clone());
        body.as_object_mut().unwrap().remove("previous_response_id");
        body["input"] = Value::Array(history);
        body["tools"] = json!([]);
        body["parallel_tool_calls"] = json!(false);
        turn(&client, &base, &body, SESSION).await;
        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 5);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
        if public_delta {
            // The public response can carry the lookup ID, not the socket parent.
            assert_eq!(frames[2]["previous_response_id"], "resp_native_calls");
            assert_eq!(frames[2]["input"].as_array().unwrap().len(), 2);
        }
        let fresh = &frames[3];
        assert!(fresh.get("previous_response_id").is_none());
        assert_eq!(fresh["input"][3]["metadata"], trace);
        let text = &frames[4];
        assert_eq!(text["tools"], json!([]));
        let full_bytes = serde_json::to_vec(&body).unwrap().len();
        let sent = serde_json::to_vec(text).unwrap().len();
        if !stream {
            let events = crate::poison::mutex(&usage);
            let mut payloads = physical_payloads(&events);
            let removal = payloads.next().unwrap();
            let fresh = payloads.next().unwrap();
            assert_eq!(
                fresh.socket_materialized_turns,
                (!client_history).then_some(3)
            );
            assert_eq!(removal.socket_materialized_turns, None);
            assert_eq!(
                removal.socket_prior_turn_omissions,
                Some(if client_history { 0 } else { 3 })
            );
            assert_eq!(removal.json_bytes, sent as u64);
        }
        if client_history || edited {
            assert!(text.get("previous_response_id").is_none());
            assert_eq!(text["input"], body["input"]);
        } else {
            assert_eq!(text["previous_response_id"], resumed["id"]);
            assert_eq!(text["input"], json!([suffix]));
            assert_eq!(text["tool_choice"], "none");
            assert!(sent < 2048 && full_bytes > 600_000);
        }
        eprintln!(
            "SIWC after reconnect: stream={stream}, client_history={client_history}, edited={edited}, client JSON {full_bytes} bytes, WS frame JSON {sent} bytes"
        );
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_reuses_unused_tools_after_two_namespaced_lookups() {
    for (stream, grow_namespace) in [(false, false), (true, false), (true, true)] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state
            .stream_generations
            .store(stream, Ordering::SeqCst);
        let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        body["input"][0]["content"] = json!("Synthetic history. ".repeat(32_000));
        let mut stat = body["tools"][32]["tools"][0].clone();
        stat["name"] = json!("stat");
        let mut list = stat.clone();
        list["name"] = json!("list");
        body["tools"][32]["tools"]
            .as_array_mut()
            .unwrap()
            .extend([list, stat]);

        let mut first = lookup("resp_lookup_read");
        first["output"][0]["arguments"] = json!(json!({"names":["files.read"]}).to_string());
        first["output"].as_array_mut().unwrap().insert(
            0,
            json!({
                "id":"rs_before_first_lookup","type":"reasoning","summary":[],
                "encrypted_content":"synthetic-opaque"
            }),
        );
        let mut second = lookup("resp_lookup_more");
        second["output"][0]["arguments"] =
            json!(json!({"names":["files.list","edit"]}).to_string());
        let mut read = calls();
        read["output"].as_array_mut().unwrap().truncate(1);
        let mut list_call = read["output"][0].clone();
        list_call["id"] = json!("fc_native_list");
        list_call["call_id"] = json!("call_native_list");
        list_call["name"] = json!("list");
        let list = response("resp_native_list", json!([list_call]));
        let mut replies = vec![
            (StatusCode::OK, first),
            (StatusCode::OK, second),
            (StatusCode::OK, read.clone()),
        ];
        if grow_namespace {
            let mut grow = lookup("resp_lookup_stat");
            grow["output"][0]["arguments"] = json!("{\"names\":[\"files.stat\"]}");
            replies.push((StatusCode::OK, grow));
        }
        replies.extend([(StatusCode::OK, list.clone()), (StatusCode::OK, answer())]);
        crate::poison::mutex(&siwc.state.generation_replies).extend(replies);

        let reply = turn(&client, &base, &body, SESSION).await;
        assert_eq!(reply["output"][0]["encrypted_content"], "synthetic-opaque");
        assert_eq!(reply["output"][1], read["output"][0]);
        let read_result = json!({
            "type":"function_call_output","call_id":"call_native_read","output":"Synthetic read"
        });
        let list_result = json!({
            "type":"function_call_output","call_id":"call_native_list","output":"Synthetic list"
        });
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(reply["output"].as_array().unwrap());
        input.push(read_result.clone());
        let reply = turn(&client, &base, &body, SESSION).await;
        assert_eq!(reply["output"], list["output"]);
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(reply["output"].as_array().unwrap());
        input.push(list_result.clone());
        assert_eq!(
            turn(&client, &base, &body, SESSION).await["output"],
            answer()["output"]
        );

        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        let last = 4 + usize::from(grow_namespace);
        assert_eq!(frames.len(), last + 1);
        assert_eq!(frames[1]["previous_response_id"], "resp_lookup_read");
        assert_eq!(frames[2]["previous_response_id"], "resp_lookup_more");
        assert_eq!(frames[3]["previous_response_id"], "resp_native_calls");
        assert_eq!(frames[3]["input"], json!([read_result]));
        if grow_namespace {
            assert_eq!(frames[4]["previous_response_id"], "resp_lookup_stat");
            let names = frames[4]["input"][1]["tools"][0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(names, ["read", "list", "stat"]);
        }
        assert_eq!(frames[last]["previous_response_id"], "resp_native_list");
        assert_eq!(frames[last]["input"], json!([list_result]));
        let bytes = |frame: &Value| serde_json::to_vec(frame).unwrap().len();
        assert!(bytes(&frames[3]) < 2048 && bytes(&frames[last]) < 2048);
        assert!(bytes(&frames[0]) > 600_000);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_catalog_replay_keeps_full_history_for_unproven_changes() {
    for change in [
        "prefix",
        "ciphertext",
        "arguments",
        "contract",
        "later_contract",
        "client_declaration",
        "new_declaration",
        "other_session",
        "mixed_final",
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        let mut search = lookup("resp_private");
        search["output"].as_array_mut().unwrap().insert(0, json!({
            "type":"reasoning","id":"rs_visible","summary":[],"encrypted_content":"synthetic-opaque"
        }));
        let mut final_response = calls();
        if change == "mixed_final" {
            final_response["output"]
                .as_array_mut()
                .unwrap()
                .push(lookup("resp_hidden_mixed")["output"][0].clone());
        }
        let mut replies = vec![
            (StatusCode::OK, search),
            (StatusCode::OK, final_response),
            (StatusCode::OK, answer()),
        ];
        if change == "later_contract" {
            replies.push((
                StatusCode::OK,
                response("resp_native_followup", answer()["output"].clone()),
            ));
        }
        crate::poison::mutex(&siwc.state.generation_replies).extend(replies);
        let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
        let client = retry_admission::bounded_client();
        let mut body = request(false);
        let reply = turn(&client, &base, &body, SESSION).await;
        let input = body["input"].as_array_mut().unwrap();
        input.extend_from_slice(reply["output"].as_array().unwrap());
        input.push(json!({"type":"function_call_output","call_id":"call_native_read","output":"Synthetic read"}));
        input.push(json!({"type":"custom_tool_call_output","call_id":"call_native_edit","output":"Synthetic edit"}));
        match change {
            "prefix" => body["input"][0]["content"] = json!("Edited user input"),
            "ciphertext" => body["input"][1]["encrypted_content"] = json!("different"),
            "arguments" => body["input"][2]["arguments"] = json!("{\"path\":\"changed\"}"),
            "contract" | "later_contract" => {
                if change == "later_contract" {
                    let next = turn(&client, &base, &body, SESSION).await;
                    let input = body["input"].as_array_mut().unwrap();
                    input.extend_from_slice(next["output"].as_array().unwrap());
                    input.push(json!({"role":"user","content":"Next turn"}));
                }
                body["tools"][0]["description"] = json!("Changed deferred tool");
            }
            "client_declaration" => {
                let declaration = json!({"type":"additional_tools","role":"developer","tools":[body["tools"][32]]});
                body["input"].as_array_mut().unwrap().insert(2, declaration);
            }
            "new_declaration" => {
                let declaration = json!({"type":"additional_tools","role":"developer","tools":[body["tools"][32]]});
                body["input"].as_array_mut().unwrap().push(declaration);
            }
            "other_session" | "mixed_final" => {}
            _ => unreachable!(),
        }
        let session = if change == "other_session" {
            "synthetic-other"
        } else {
            SESSION
        };
        turn(&client, &base, &body, session).await;
        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 3 + usize::from(change == "later_contract"));
        assert_eq!(frames[1]["previous_response_id"], "resp_private");
        if change == "later_contract" {
            assert_eq!(frames[2]["previous_response_id"], "resp_native_calls");
        }
        let frame = frames.last().unwrap();
        assert!(frame.get("previous_response_id").is_none(), "{change}");
        let full = frame["input"].as_array().unwrap();
        assert!(full.contains(&body["input"][0]));
        assert!(full.contains(&body["input"][1]));
        assert!(full.contains(body["input"].as_array().unwrap().last().unwrap()));
        assert!(
            !full
                .iter()
                .any(|i| i["type"] == "function_call" && i["name"] == "relay_catalog")
        );
        task.abort();
    }
}
