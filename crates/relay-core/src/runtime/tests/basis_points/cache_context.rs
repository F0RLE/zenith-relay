use super::*;
use crate::usage::{
    CacheContextBaseline, CacheContextSection, CacheHistoryComparison, CacheInputKind,
};

fn completed_response(text: &str, stream: bool) -> Value {
    if !stream {
        return serde_json::from_str(text).unwrap();
    }
    let mut pending = text.as_bytes().to_vec();
    while let Some(frame) = crate::protocol::take_sse_event(&mut pending) {
        if let Ok(event) = serde_json::from_slice::<Value>(&crate::protocol::sse_data(&frame))
            && event["type"] == "response.completed"
        {
            return event["response"].clone();
        }
    }
    panic!("synthetic BPS stream must complete: {text}");
}

#[tokio::test]
async fn bps_text_only_preserves_provider_cache_remainder() {
    let server = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    server
        .state
        .stream_generations
        .store(true, Ordering::SeqCst);
    server
        .state
        .strict_request_schema
        .store(true, Ordering::SeqCst);
    let mut runtime = retry_admission::pool_runtime(&server, 1, false).await;
    runtime.diagnostics_enabled = || false;
    let events = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
    let captured = events.clone();
    runtime.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
    let (base, task) = recovery::gateway(Arc::new(runtime)).await;
    let client = retry_admission::bounded_client();
    let body = json!({"model":"gpt-test","stream":true,
        "input":[{"role":"user","content":"Reply with OK."}]});
    let cache_samples = [(0_u64, 9_000_u64), (9_000, 0)];

    for (turn, (read, write)) in cache_samples.into_iter().enumerate() {
        let usage = json!({"input_tokens":21_000,"output_tokens":2,"total_tokens":21_002,
            "input_tokens_details":{"cached_tokens":read,"cache_write_tokens":write}});
        *crate::poison::mutex(&server.state.generation_body) = json!({
            "id":format!("synthetic-text-{turn}"),"status":"completed","model":"gpt-test",
            "output":[{"type":"message","id":"msg_synthetic","role":"assistant",
                "status":"completed","content":[{"type":"output_text","text":"OK"}]}],
            "usage":usage
        });
        let response = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "synthetic-text-only")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = completed_response(&response.text().await.unwrap(), true);
        assert_eq!(response["usage"], usage);
    }

    let sent = crate::poison::mutex(&server.state.generation_bodies);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert!(serde_json::to_vec(&sent[0]).unwrap().len() < 1024);
    assert!(sent[0].get("tools").is_none());
    assert!(sent[0].get("instructions").is_none());
    assert_eq!(sent[0]["input"].as_array().unwrap().len(), 2);
    assert_eq!(sent[0]["input"][1]["content"][0]["text"], "Reply with OK.");

    let recorded = crate::poison::mutex(&events);
    assert_eq!(recorded.len(), 2);
    for (event, (read, write)) in recorded.iter().zip(cache_samples) {
        assert!(event.success);
        assert_eq!(event.input_tokens, Some(21_000));
        assert_eq!(event.cached_input_tokens, Some(read));
        assert_eq!(event.cache_write_input_tokens, Some(write));
    }
    task.abort();
}

#[tokio::test]
async fn bps_cache_context_observes_actual_tool_history_without_changing_requests() {
    let mut wire_baselines = std::collections::HashMap::new();
    for debug in [false, true] {
        for stream in [false, true] {
            let server = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
            server
                .state
                .stream_generations
                .store(true, Ordering::SeqCst);
            server
                .state
                .strict_request_schema
                .store(true, Ordering::SeqCst);
            let mut runtime = retry_admission::pool_runtime(&server, 1, false).await;
            let events = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
            let captured = events.clone();
            runtime.diagnostics_enabled = if debug { || true } else { || false };
            runtime.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
            let (base, task) = recovery::gateway(Arc::new(runtime)).await;
            let client = retry_admission::bounded_client();
            let tools = json!([{"type":"function","name":"lookup","parameters":{"type":"object"}}]);
            let mut input = vec![json!({"role":"user","content":"Synthetic question"})];
            let cache_samples = [(0_u64, Some(4_500_u64)), (4_500, Some(0)), (800, None)];
            for (turn, (read, write)) in cache_samples.into_iter().enumerate() {
                let output = if turn == 0 {
                    json!([{"id":"fc_synthetic_lookup","status":"completed",
                        "type":"function_call","name":"run_officejs","call_id":"synthetic-lookup",
                        "arguments":json!({"references":["lookup"],"code":"{}"}).to_string()}])
                } else {
                    json!([{"id":format!("msg_synthetic_reply_{turn}"),"status":"completed",
                        "type":"message","role":"assistant","content":[{
                        "type":"output_text","text":"Synthetic answer"}]}])
                };
                let mut usage = json!({"input_tokens":12_000,"input_tokens_details":{"cached_tokens":read},
                    "output_tokens":30,"total_tokens":12_030});
                if let Some(write) = write {
                    usage["input_tokens_details"]["cache_write_tokens"] = json!(write);
                }
                *crate::poison::mutex(&server.state.generation_body) = json!({
                    "id":format!("synthetic-response-{turn}"),"status":"completed","model":"gpt-test",
                    "output":output,"usage":usage
                });
                let instructions = if turn == 2 {
                    "Synthetic changed instructions"
                } else {
                    "Synthetic stable instructions"
                };
                let response = client
                    .post(format!("{base}/v1/responses"))
                    .bearer_auth("local-secret")
                    .header("x-codex-session-id", "synthetic-cache-session")
                    .json(
                        &json!({"model":"gpt-test","input":input,"instructions":instructions,
                        "tools":tools,"stream":stream,"prompt_cache_key":"synthetic-client-key"}),
                    )
                    .send()
                    .await
                    .unwrap();
                let status = response.status();
                let text = response.text().await.unwrap();
                assert_eq!(status, StatusCode::OK, "{text}");
                let response = completed_response(&text, stream);
                assert_eq!(response["usage"], usage);
                let output = response["output"].as_array().unwrap();
                input.extend(output.iter().cloned());
                if turn == 0 {
                    let call = output
                        .iter()
                        .find(|item| item["type"] == "function_call")
                        .unwrap();
                    assert_eq!(call["name"], "lookup");
                    input.push(
                        json!({"type":"function_call_output","call_id":call["call_id"],
                        "output":"Synthetic tool result"}),
                    );
                } else {
                    input.push(json!({"role":"user","content":"Synthetic follow-up"}));
                }
            }
            let sent = crate::poison::mutex(&server.state.generation_bodies).clone();
            assert_eq!(sent.len(), 3);
            for body in &sent {
                assert_eq!(body["prompt_cache_key"], "synthetic-client-key");
                assert!(body.get("prompt_cache_options").is_none());
                assert!(body.get("prompt_cache_retention").is_none());
            }
            if let Some(baseline) = wire_baselines.get(&stream) {
                assert_eq!(&sent, baseline, "debug must not change BPS wire requests");
            } else {
                wire_baselines.insert(stream, sent);
            }
            let recorded = crate::poison::mutex(&events);
            assert_eq!(recorded.len(), 3);
            for (turn, event) in recorded.iter().enumerate() {
                assert!(event.success);
                let (read, write) = cache_samples[turn];
                assert_eq!(event.input_tokens, Some(12_000));
                assert_eq!(event.cached_input_tokens, Some(read));
                assert_eq!(event.cache_write_input_tokens, write);
                if debug {
                    let transport = event.routing.as_ref().unwrap().transport.as_ref().unwrap();
                    let payload = transport.request_payload.as_ref().unwrap();
                    let authorization = payload.authorization_ms.unwrap();
                    let preparation = payload.http_dispatch_preparation_ms.unwrap();
                    let send = payload.http_send_to_headers_ms.unwrap();
                    assert!(
                        authorization + preparation + send
                            <= transport.response_headers_ms.unwrap()
                    );
                }
                let context = event.routing.as_ref().unwrap().cache_context.as_ref();
                assert_eq!(context.is_some(), debug);
                if let Some(context) = context {
                    assert_eq!(
                        context.baseline,
                        if turn == 0 {
                            CacheContextBaseline::FirstObservation
                        } else {
                            CacheContextBaseline::CompletedRequest
                        }
                    );
                    assert!(context.provider.is_none());
                    assert_eq!(
                        context
                            .relay_history
                            .leading_context_alignment
                            .as_ref()
                            .unwrap()
                            .skipped_upstream_relay_items,
                        Some(1)
                    );
                    if turn > 0 {
                        assert_eq!(context.candidate_changed, Some(false));
                        assert!(context.previous_completed_age_ms.is_some());
                    }
                    if turn == 1 {
                        assert!(context.client_changes.is_empty());
                        assert!(context.upstream_changes.is_empty());
                        assert_eq!(
                            context.upstream_history.comparison,
                            CacheHistoryComparison::Appended
                        );
                    }
                    if turn == 2 {
                        assert_eq!(
                            context.client_changes,
                            vec![CacheContextSection::Instructions]
                        );
                        assert_eq!(
                            context.upstream_history.comparison,
                            CacheHistoryComparison::Rewritten
                        );
                        assert_eq!(
                            context.upstream_history.first_changed_item_kind,
                            Some(CacheInputKind::Developer)
                        );
                    }
                    let encoded = serde_json::to_string(context).unwrap();
                    for secret in ["Synthetic", "synthetic-", "lookup", "local-secret"] {
                        assert!(!encoded.contains(secret));
                    }
                }
            }
            assert_eq!(server.state.generation_requests.load(Ordering::SeqCst), 3);
            task.abort();
        }
    }
}
