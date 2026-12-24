//! Follow a single conversation through the local HTTP gateway, TLS peer and usage sink.
use super::*;
use crate::protocol::tool_links::{request_result_ids, response_call_ids};

#[tokio::test]
async fn protocol_matrix_parallel_calls_keep_their_results_and_two_usage_records() {
    let mut failed = Vec::new();
    for upstream in WireApi::ALL_NATIVE {
        let (connector, base, _) = routes()
            .find(|(key, _, wire)| {
                *wire == upstream
                    && matches!(
                        key,
                        KeyConnector::Openai | KeyConnector::Anthropic | KeyConnector::Gemini
                    )
            })
            .unwrap();
        for client in WireApi::ALL_NATIVE {
            // Report every failing direction, while keeping only one TLS peer alive.
            if tokio::spawn(conversation(connector, base, upstream, client))
                .await
                .is_err()
            {
                failed.push((client, upstream));
            }
        }
    }
    assert!(
        failed.is_empty(),
        "failed client/provider pairs: {failed:?}"
    );
}

async fn conversation(connector: KeyConnector, base: &str, upstream: WireApi, client: WireApi) {
    let label = format!("{client:?} -> {upstream:?}");
    let url = url::Url::parse(base).unwrap();
    let mut calls = call_reply(upstream);
    parallel_call(upstream, &mut calls);
    let target = expected_target(connector, &url, upstream, false);
    let steps = tool_steps(
        connector,
        &url,
        upstream,
        target,
        [&calls, &final_reply(upstream)],
    );
    let (tls, peer) = auth_fixture::serve_bytes(steps, "").await;
    let mut gateway = desktop(connector, source(connector, base, upstream), tls).await;
    let path = hosted_text_path(client, MODEL, false).unwrap();
    let send = async |body: &Value| {
        let mut request = gateway
            .client
            .post(format!("{}{path}", gateway.origin))
            .bearer_auth(LOCAL)
            .json(body);
        if client == WireApi::Messages {
            request = request.header("anthropic-version", MESSAGES_VERSION);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let data: Value = response.json().await.unwrap();
        assert_eq!(status, 200, "{label}: {data}");
        data
    };
    let mut turn = tool_request(client);
    if client == WireApi::GeminiInteractions && upstream != client {
        // A stateless probe opts out of the bridge checkpoint needed on turn two.
        turn.as_object_mut().unwrap().shift_remove("store");
    }
    let first = send(&turn).await;
    let ids: Vec<_> = response_call_ids(&first, client).collect();
    assert_eq!(ids.len(), 2, "{label}: {first}");
    assert_ne!(ids[0], ids[1], "{label}");
    append_result(client, &mut turn, &first);
    if client != upstream && matches!(client, WireApi::Responses | WireApi::GeminiInteractions) {
        // The bridge owns the prior native turn. Continue with its client-facing ID,
        // not a reconstruction of the provider's private state from visible calls.
        let (parent, result) = match client {
            WireApi::Responses => ("previous_response_id", "function_call_output"),
            _ => ("previous_interaction_id", "function_result"),
        };
        turn[parent] = first["id"].clone();
        turn["input"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| entry["type"] == result);
    }
    assert_eq!(
        request_result_ids(&turn, client).collect::<Vec<_>>(),
        [ids[1], ids[0]],
        "{label}"
    );
    let final_reply = send(&turn).await;
    let text = match client {
        WireApi::Responses => &final_reply["output"][0]["content"][0]["text"],
        WireApi::ChatCompletions => &final_reply["choices"][0]["message"]["content"],
        WireApi::Messages => &final_reply["content"][0]["text"],
        WireApi::Gemini => &final_reply["candidates"][0]["content"]["parts"][0]["text"],
        WireApi::GeminiInteractions => &final_reply["steps"][0]["content"][0]["text"],
    };
    assert_eq!(text, "OK", "{label}: {final_reply}");
    let sent = peer.await.unwrap();
    gateway.workers.shutdown().await;
    assert_eq!(sent.len(), 2, "{label}");
    if connector == KeyConnector::Anthropic {
        for request in &sent {
            let headers = request.headers.to_ascii_lowercase();
            assert!(headers.contains("x-api-key:"), "{label}");
            assert!(!headers.contains("anthropic-beta:"), "{label}");
        }
    }
    let replay: Value = serde_json::from_slice(&sent[1].body).unwrap();
    let mut expected = response_call_ids(&calls, upstream).collect::<Vec<_>>();
    expected.reverse();
    assert_eq!(
        request_result_ids(&replay, upstream).collect::<Vec<_>>(),
        expected,
        "{label}"
    );
    check_turn_usage(&gateway.events.lock().unwrap(), client, &label);
}
