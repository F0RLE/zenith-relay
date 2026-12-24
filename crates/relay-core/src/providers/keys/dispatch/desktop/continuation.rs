use super::*;
use partner::Provider;

#[tokio::test]
async fn kimi_chat_responses_bridges_keep_explicit_cache_keys_on_both_regions() {
    use WireApi::{ChatCompletions, Responses};
    for provider in [Provider::KimiAi, Provider::KimiCom] {
        let route = provider.route().unwrap();
        let url = url::Url::parse(route.base_url).unwrap();
        for (client, native) in [(Responses, ChatCompletions), (ChatCompletions, Responses)] {
            let modes = [(false, false), (false, true), (true, true)];
            let steps = modes.map(|(stream, _)| {
                let answer = metered_reply(route.connector, native);
                let (mime, body) = wire_reply(route.connector, native, &answer, stream);
                (
                    url.host_str().unwrap().to_owned(),
                    expected_target(route.connector, &url, native, stream),
                    200,
                    mime,
                    body,
                )
            });
            let (tls, peer) = auth_fixture::serve_bytes(steps.into(), "").await;
            let upstream = source(route.connector, route.base_url, native);
            let mut gateway = desktop(route.connector, upstream, tls).await;
            let label = format!("{provider:?}: {client:?} -> {native:?}");
            for (stream, keyed) in modes {
                let path = hosted_text_path(client, MODEL, stream).unwrap();
                let mut body = crate::sources::text_probe_body(client, MODEL, "Lookup", 64, stream);
                if keyed {
                    body["prompt_cache_key"] = "synthetic-stable-session".into();
                }
                let response = gateway
                    .client
                    .post(format!("{}{path}", gateway.origin))
                    .bearer_auth(LOCAL)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                let status = response.status();
                let text = response.text().await.unwrap();
                assert_eq!(status, 200, "{label}: {text}");
                if stream {
                    assert_eq!(
                        stream::observed(client, text.as_bytes()),
                        ("OK".into(), 1),
                        "{label}: {text}"
                    );
                    if client == Responses {
                        let completed = text
                            .lines()
                            .filter_map(|line| line.strip_prefix("data:"))
                            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
                            .find(|frame| frame["type"] == "response.completed")
                            .unwrap();
                        assert_eq!(
                            completed["response"]["usage"]["input_tokens_details"]["cached_tokens"],
                            2,
                            "{label}: {text}"
                        );
                    }
                } else {
                    let response: Value = serde_json::from_str(&text).unwrap();
                    let answer = if client == Responses {
                        assert_eq!(
                            response["usage"]["input_tokens_details"]["cached_tokens"], 2,
                            "{label}: {text}"
                        );
                        &response["output"][0]["content"][0]["text"]
                    } else {
                        &response["choices"][0]["message"]["content"]
                    };
                    assert_eq!(answer, "OK", "{label}: {text}");
                }
            }
            let sent = peer.await.unwrap();
            gateway.workers.shutdown().await;
            for (request, (_, keyed)) in sent.iter().zip(modes) {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                assert_eq!(
                    body.get("prompt_cache_key"),
                    keyed.then_some(&json!("synthetic-stable-session")),
                    "{label}"
                );
                assert!(body.get("prompt_cache_options").is_none(), "{label}");
                assert!(!request.headers.contains("unrelated-hint"), "{label}");
            }
        }
    }
}

fn next_turn(wire: WireApi, previous: &Value, call: &Value) -> Value {
    match wire {
        WireApi::Messages => json!({
            "model":MODEL,"max_tokens":64,"stream":false,"cache_control":{"type":"ephemeral"},
            "thread":{"type":"continue","previous_message_id":previous},
            "messages":[{"role":"user","content":[{"type":"tool_result",
                "tool_use_id":call["content"][2]["id"],"content":"found"}]}]
        }),
        WireApi::GeminiInteractions => json!({
            "model":MODEL,"previous_interaction_id":previous,
            "input":[{"type":"function_result","call_id":call["steps"][0]["id"],
                "name":"lookup","result":[{"type":"text","text":"found"}]}]
        }),
        WireApi::Responses => json!({
            "model":MODEL,"previous_response_id":previous,
            "input":[{"type":"function_call_output","call_id":call["output"][0]["call_id"],"output":"found"}]
        }),
        _ => unreachable!(),
    }
}

// Explicit client-side continuation, not automatic history trimming or a claim
// that a private grant includes the provider's optional storage feature.
#[tokio::test]
async fn partner_continuations_distinguish_owner_bound_deltas_from_local_replay() {
    for provider in [Provider::Claude, Provider::GoogleUltra, Provider::GrokBuild] {
        let route = provider.route().unwrap();
        let wire = route.upstream[0];
        let url = url::Url::parse(route.base_url).unwrap();
        let claude = provider == Provider::Claude;
        let first = if claude {
            signed_call()
        } else {
            call_reply(wire)
        };
        let mut final_reply = reply(wire);
        final_reply["id"] = format!("{}_next", first["id"].as_str().unwrap()).into();
        let steps = [&first, &final_reply].map(|body| {
            (
                request_host(route.connector, &url, wire),
                expected_target(route.connector, &url, wire, false),
                200,
                "application/json",
                body.to_string(),
            )
        });
        let (tls, peer) = auth_fixture::serve(steps.into()).await;
        let upstream = source(route.connector, route.base_url, wire);
        let mut gateway = desktop(route.connector, upstream, tls).await;
        let path = hosted_text_path(wire, MODEL, false).unwrap();
        let send = |turn: &Value| {
            let mut request = gateway
                .client
                .post(format!("{}{path}", gateway.origin))
                .bearer_auth(LOCAL)
                .header("x-session-id", "fixture-continuation")
                .json(turn);
            if claude {
                request = request
                    .header("anthropic-version", MESSAGES_VERSION)
                    .header("anthropic-beta", MESSAGES_THREAD_BETA);
            } else if provider == Provider::GrokBuild {
                request = request.header("x-grok-conv-id", "unrelated-hint");
            }
            request.send()
        };
        let history = "synthetic-context/".repeat(1024);
        let mut start = tool_request(wire);
        if claude {
            start["messages"][0]["content"] = history.clone().into();
            start["thread"] = json!({"type":"create"});
            start["cache_control"] = json!({"type":"ephemeral"});
        } else {
            start["input"] = history.clone().into();
            start["store"] = true.into();
        }
        let response = send(&start).await.unwrap();
        let status = response.status();
        let call: Value = response.json().await.unwrap();
        assert_eq!(status, 200, "{provider:?}: {call}");
        assert_eq!(call, first);
        let unknown = next_turn(wire, &json!("unobserved_id"), &call);
        let rejected = send(&unknown).await.unwrap();
        assert!(
            rejected.status().is_client_error(),
            "{provider:?}: {}",
            rejected.status()
        );
        let next = next_turn(wire, &call["id"], &call);
        let response = send(&next).await.unwrap();
        let status = response.status();
        let answer: Value = response.json().await.unwrap();
        assert_eq!(status, 200, "{provider:?}: {answer}");
        assert_eq!(answer, final_reply);
        let sent = peer.await.unwrap();
        gateway.workers.shutdown().await;
        assert_eq!(sent.len(), 2, "{provider:?}");
        let initial = &sent[0].body;
        let delta = &sent[1].body;
        let events = gateway.events.lock().unwrap();
        let successful: Vec<_> = events.iter().filter(|event| event.success).collect();
        assert_eq!(successful.len(), 2, "{provider:?}");
        let gzip = |request: &crate::providers::auth_fixture::Request| {
            request
                .headers
                .to_ascii_lowercase()
                .contains("content-encoding: gzip")
        };
        let decode = |request: &crate::providers::auth_fixture::Request| {
            if !gzip(request) {
                return request.body.clone();
            }
            let mut decoded = Vec::new();
            std::io::Read::read_to_end(
                &mut flate2::read::GzDecoder::new(request.body.as_slice()),
                &mut decoded,
            )
            .unwrap();
            decoded
        };
        let initial_decoded = decode(&sent[0]);
        let delta_decoded = decode(&sent[1]);
        let second_mode = if provider == Provider::GrokBuild {
            crate::usage::RequestPayloadMode::Full
        } else {
            crate::usage::RequestPayloadMode::Continuation
        };
        for (index, (wire_bytes, plain, mode)) in [
            (
                initial,
                &initial_decoded,
                crate::usage::RequestPayloadMode::Full,
            ),
            (delta, &delta_decoded, second_mode),
        ]
        .into_iter()
        .enumerate()
        {
            let transport = successful[index]
                .routing
                .as_ref()
                .unwrap()
                .transport
                .as_ref()
                .unwrap();
            let tag = transport.conversation_tag.as_deref().unwrap();
            assert_eq!(tag.len(), 64);
            assert!(!tag.contains("fixture"));
            let first = successful[0]
                .routing
                .as_ref()
                .unwrap()
                .transport
                .as_ref()
                .unwrap();
            assert_eq!(transport.conversation_tag, first.conversation_tag);
            assert_eq!(transport.process_epoch, first.process_epoch);
            assert!(first.process_epoch.is_some());
            assert_eq!(
                transport
                    .request_preparation
                    .as_ref()
                    .and_then(|p| p.native_replay),
                (provider == Provider::GrokBuild && index == 1).then_some(true)
            );
            let payload = transport.request_payload.as_ref().unwrap();
            assert_eq!(payload.mode, mode, "{provider:?}");
            assert_eq!(payload.json_bytes, plain.len() as u64);
            assert_eq!(payload.body_bytes, wire_bytes.len() as u64);
            assert_eq!(
                payload.content_encoding == crate::usage::RequestContentEncoding::Gzip,
                gzip(&sent[index])
            );
        }
        assert!(
            std::str::from_utf8(&initial_decoded)
                .unwrap()
                .contains(&history)
        );
        let delta: Value = serde_json::from_slice(&delta_decoded).unwrap();
        match provider {
            Provider::Claude => {
                assert_eq!(
                    delta["thread"]["previous_message_id"],
                    next["thread"]["previous_message_id"]
                );
                assert_eq!(
                    delta["diagnostics"]["previous_message_id"],
                    next["thread"]["previous_message_id"]
                );
                assert_eq!(delta["messages"].as_array().unwrap().len(), 1);
                assert_eq!(delta["messages"][0]["content"][0]["type"], "tool_result");
                assert_eq!(
                    delta["messages"][0]["content"][0]["tool_use_id"],
                    next["messages"][0]["content"][0]["tool_use_id"]
                );
                assert_eq!(delta["messages"][0]["content"][0]["content"], "found");
                assert!(
                    delta_decoded.len() < history.len(),
                    "{provider:?}: expected a delta, request bodies {} -> {} bytes",
                    initial_decoded.len(),
                    delta_decoded.len()
                );
            }
            Provider::GoogleUltra => {
                assert_eq!(delta, next, "{provider:?}");
                assert!(
                    delta_decoded.len() < history.len(),
                    "{provider:?}: expected a delta, request bodies {} -> {} bytes",
                    initial_decoded.len(),
                    delta_decoded.len()
                );
            }
            Provider::GrokBuild => {
                assert!(
                    sent.iter()
                        .all(|call| !call.headers.contains("unrelated-hint"))
                );
                assert!(delta.get("previous_response_id").is_none());
                let input = delta["input"].as_array().unwrap();
                assert_eq!(input.len(), 3, "{provider:?}: {delta}");
                assert!(
                    serde_json::to_string(&input[0]).unwrap().contains(&history),
                    "{provider:?}: materialized history is missing"
                );
                assert_eq!(input[1], first["output"][0]);
                assert_eq!(input[2], next["input"][0]);
                assert!(
                    delta_decoded.len() > history.len(),
                    "{provider:?}: expected materialized history, request bodies {} -> {} bytes",
                    initial_decoded.len(),
                    delta_decoded.len()
                );
            }
            _ => unreachable!(),
        }
        if claude {
            for sent in &sent {
                let headers = sent.headers.to_ascii_lowercase();
                assert!(headers.contains(MESSAGES_THREAD_BETA));
                assert!(headers.contains("oauth-2025-04-20"));
            }
        }
    }
}
