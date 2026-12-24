//! Test the Desktop gateway, not the narrower public Hosted request schema.
use super::*;
use crate::providers::keys::KeyAccess;
use std::sync::Mutex;

mod antigravity;
mod continuation;
mod kimi;
mod replay;
mod stream;
mod tool_matrix;
mod ultra;

const LOCAL: &str = "synthetic-local-secret";

fn occurrences(body: &[u8], needle: &[u8]) -> usize {
    body.windows(needle.len()).filter(|&w| w == needle).count()
}

pub(super) fn tool_request(wire: WireApi) -> Value {
    let mut body = crate::sources::text_probe_body(wire, MODEL, "Lookup", 64, false);
    match wire {
        WireApi::Responses => body["input"] = json!([{"role":"user","content":"Lookup"}]),
        WireApi::GeminiInteractions => {
            body["input"] =
                json!([{"type":"user_input","content":[{"type":"text","text":"Lookup"}]}]);
        }
        _ => {}
    }
    let schema = json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]});
    body["tools"] = match wire {
        WireApi::Responses | WireApi::GeminiInteractions => {
            json!([{"type":"function","name":"lookup","parameters":schema}])
        }
        WireApi::ChatCompletions => {
            json!([{"type":"function","function":{"name":"lookup","parameters":schema}}])
        }
        WireApi::Messages => json!([{"name":"lookup","input_schema":schema}]),
        WireApi::Gemini => {
            json!([{"functionDeclarations":[{"name":"lookup","parametersJsonSchema":schema}]}])
        }
    };
    body
}

fn call_reply(wire: WireApi) -> Value {
    let mut body = reply(wire);
    match wire {
        WireApi::Responses => {
            body["output"] = json!([{"type":"function_call","id":"fc_first","call_id":"call_1",
                "name":"lookup","arguments":"{\"n\":7}","status":"completed"}]);
        }
        WireApi::ChatCompletions => {
            body["choices"][0] = json!({"index":0,"finish_reason":"tool_calls","message":{
                "role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function",
                "function":{"name":"lookup","arguments":"{\"n\":7}"}}]}});
        }
        WireApi::Messages => {
            body["stop_reason"] = "tool_use".into();
            body["content"] =
                json!([{"type":"tool_use","id":"toolu_1","name":"lookup","input":{"n":7}}]);
        }
        WireApi::Gemini => {
            body["candidates"][0]["content"]["parts"] = json!([{
                "thoughtSignature":"c3ludGhldGlj",
                "functionCall":{"id":"call_1","name":"lookup","args":{"n":7}}}]);
        }
        WireApi::GeminiInteractions => {
            body["status"] = "requires_action".into();
            body["steps"] = json!([{"type":"function_call","id":"call_1","name":"lookup",
                "arguments":{"n":7},"signature":"c3ludGhldGlj"}]);
        }
    }
    body
}

fn parallel_call(wire: WireApi, answer: &mut Value) {
    match wire {
        WireApi::Responses => answer["output"].as_array_mut().unwrap().push(json!({
            "type":"function_call","id":"fc_second","call_id":"call_2",
            "name":"lookup","arguments":"{\"n\":8}","status":"completed"
        })),
        WireApi::ChatCompletions => {
            let message = &mut answer["choices"][0]["message"];
            message["tool_calls"].as_array_mut().unwrap().push(json!({
                "id":"call_2","type":"function","function":{"name":"lookup","arguments":"{\"n\":8}"}
            }));
        }
        WireApi::Messages => answer["content"].as_array_mut().unwrap().push(json!({
            "type":"tool_use","id":"toolu_2","name":"lookup","input":{"n":8}
        })),
        WireApi::Gemini => {
            let parts = &mut answer["candidates"][0]["content"]["parts"];
            parts.as_array_mut().unwrap().push(json!({
                "functionCall":{"id":"call_2","name":"lookup","args":{"n":8}}
            }));
        }
        WireApi::GeminiInteractions => answer["steps"].as_array_mut().unwrap().push(json!({
            "type":"function_call","id":"call_2","name":"lookup","arguments":{"n":8}
        })),
    }
}

pub(super) fn append_result(wire: WireApi, turn: &mut Value, answer: &Value) {
    let results = ["found", "other"];
    match wire {
        WireApi::Responses => {
            let history = turn["input"].as_array_mut().unwrap();
            let items = answer["output"].as_array().unwrap();
            history.extend_from_slice(items);
            let calls: Vec<_> = items
                .iter()
                .filter(|item| item["type"] == "function_call")
                .collect();
            for (item, result) in calls.iter().zip(results).rev() {
                history.push(json!({"type":"function_call_output","call_id":item["call_id"],"output":result}));
            }
        }
        WireApi::ChatCompletions => {
            let msg = &answer["choices"][0]["message"];
            let history = turn["messages"].as_array_mut().unwrap();
            history.push(msg.clone());
            let calls = msg["tool_calls"].as_array().unwrap();
            for (call, result) in calls.iter().zip(results).rev() {
                history.push(json!({"role":"tool","tool_call_id":call["id"],"content":result}));
            }
        }
        WireApi::Messages => {
            let parts = &answer["content"];
            let calls = parts
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "tool_use");
            let mut content: Vec<_> = calls.zip(results).map(|(call, result)| {
                json!({"type":"tool_result","tool_use_id":call["id"],"content":result})
            }).collect();
            content.reverse();
            turn["messages"] = json!([turn["messages"][0],{"role":"assistant","content":parts},
                {"role":"user","content":content}]);
        }
        WireApi::Gemini => {
            let content = &answer["candidates"][0]["content"];
            let parts: Vec<_> = content["parts"].as_array().unwrap().iter().zip(results).rev().map(|(part, result)| {
                let call = &part["functionCall"];
                json!({"functionResponse":{"name":call["name"],"id":call["id"],"response":{"value":result}}})
            }).collect();
            turn["contents"] = json!([turn["contents"][0],content,{"role":"user","parts":parts}]);
        }
        WireApi::GeminiInteractions => {
            let history = turn["input"].as_array_mut().unwrap();
            let calls = answer["steps"].as_array().unwrap();
            history.extend_from_slice(calls);
            for (call, result) in calls.iter().zip(results).rev() {
                history.push(
                    json!({"type":"function_result","call_id":call["id"],"name":call["name"],
                    "result":[{"type":"text","text":result}]}),
                );
            }
        }
    }
}

struct Desktop {
    client: reqwest::Client,
    origin: String,
    workers: tokio::task::JoinSet<()>,
    events: Arc<Mutex<Vec<crate::UsageEvent>>>,
}

async fn desktop(
    connector: KeyConnector,
    upstream: ProviderSource,
    tls: reqwest::Client,
) -> Desktop {
    let revision = matches!(connector, KeyConnector::Partner(_))
        .then_some(partner::AuthorizationRevision([1; 16]));
    desktop_with_keys(connector, upstream, tls, &[("key", LOCAL)], revision).await
}

async fn desktop_with_keys(
    connector: KeyConnector,
    upstream: ProviderSource,
    tls: reqwest::Client,
    keys: &[(&str, &str)],
    revision: Option<partner::AuthorizationRevision>,
) -> Desktop {
    let access = KeyAccess {
        connector,
        grant_expires_at_ms: matches!(
            connector,
            KeyConnector::Vertex | KeyConnector::Huggingface | KeyConnector::Partner(_)
        )
        .then(|| crate::unix_time_ms() + 60_000),
        extra_usage_disabled: connector.subscription(),
        reserve_basis_points: 0,
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let runtime = crate::GatewayRuntime::synthetic_key_gateway(
        upstream,
        access,
        tls,
        keys,
        revision,
        Arc::new(move |event| sink.lock().unwrap().push(event)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut workers = tokio::task::JoinSet::new();
    workers.spawn(async move {
        axum::serve(listener, crate::gateway::router(Arc::new(runtime)))
            .await
            .unwrap();
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    Desktop {
        client,
        origin,
        workers,
        events,
    }
}

pub(super) fn signed_call() -> Value {
    let mut first = call_reply(WireApi::Messages);
    first["content"] = json!([
        {"type":"thinking","thinking":"synthetic","signature":"signed-fixture"},
        {"type":"redacted_thinking","data":"opaque-fixture"},
        first["content"][0]
    ]);
    first
}

fn final_reply(wire: WireApi) -> Value {
    let mut body = reply(wire);
    if let Some(id) = body.get_mut("id") {
        *id = format!("{}_second", id.as_str().unwrap()).into();
    }
    body
}

fn tool_steps(
    connector: KeyConnector,
    url: &url::Url,
    wire: WireApi,
    target: String,
    replies: [&Value; 2],
) -> Vec<auth_fixture::WireStep> {
    let host = request_host(connector, url, wire);
    Vec::from(replies.map(|body| {
        let (mime, bytes) = wire_reply(connector, wire, body, false);
        (host.clone(), target.clone(), 200, mime, bytes)
    }))
}

fn check_turn_usage(events: &[crate::UsageEvent], client: WireApi, label: &str) {
    assert_eq!(events.len(), 2, "{label}");
    assert_ne!(events[0].request_id, events[1].request_id, "{label}");
    for event in events {
        assert!(event.success && event.attempt == 1, "{label}");
        assert_eq!(event.source_id, "source", "{label}");
        assert_eq!(event.wire_api, client, "{label}");
        assert_eq!(event.measured_cache(), Some((8, 2)), "{label}");
        assert_eq!(event.input_tokens, Some(8), "{label}");
        assert_eq!(event.cached_input_tokens, Some(2), "{label}");
        assert_eq!(event.output_tokens, Some(1), "{label}");
    }
}

async fn cycle(connector: KeyConnector, base: &str, wire: WireApi) {
    let url = url::Url::parse(base).unwrap();
    let claude = base == crate::providers::claude::API_ROOT;
    let claude_partner = connector == KeyConnector::Partner(partner::Provider::Claude);
    let muse = connector == KeyConnector::Partner(partner::Provider::MuseCode)
        && wire == WireApi::Responses;
    let mut first = if claude {
        signed_call()
    } else {
        call_reply(wire)
    };
    if let KeyConnector::Partner(provider) = connector {
        parallel_call(wire, &mut first);
        if wire == WireApi::Responses {
            first["output"].as_array_mut().unwrap().insert(
                0,
                json!({"type":"reasoning","id":"rs_test","status":"completed","summary":[],
                    "encrypted_content":"opaque-fixture"}),
            );
        }
        if wire == WireApi::ChatCompletions
            && matches!(
                provider,
                partner::Provider::KimiAi | partner::Provider::KimiCom | partner::Provider::Devin
            )
        {
            first["choices"][0]["message"]["reasoning_content"] = "fixture-thought".into();
        }
    }
    let second = final_reply(wire);
    // This native cycle explicitly sends anthropic-beta. Plain key requests
    // in the cross-protocol matrix do not opt into the beta endpoint.
    let target = if claude {
        "POST /v1/messages?beta=true".into()
    } else {
        expected_target(connector, &url, wire, false)
    };
    let mut steps = tool_steps(connector, &url, wire, target, [&first, &second]);
    if claude {
        steps.push((
            url.host_str().unwrap().to_owned(),
            "POST /v1/messages/count_tokens?beta=true".into(),
            200,
            "application/json",
            br#"{"input_tokens":42}"#.to_vec(),
        ));
    }
    let (tls, peer) = auth_fixture::serve_bytes(steps, "").await;
    let upstream = source(connector, base, wire);
    let secret = partner::bearer(&upstream.api_key)
        .map_or(upstream.api_key.as_str(), |(_, token)| token)
        .to_owned();
    let Desktop {
        client,
        origin,
        mut workers,
        events,
    } = desktop(connector, upstream, tls).await;
    let endpoint = format!("{origin}{}", hosted_text_path(wire, MODEL, false).unwrap());
    let mut turn = tool_request(wire);
    if matches!(
        connector,
        KeyConnector::Partner(
            partner::Provider::KimiAi | partner::Provider::KimiCom | partner::Provider::GrokBuild
        )
    ) && matches!(wire, WireApi::ChatCompletions | WireApi::Responses)
    {
        turn["prompt_cache_key"] = "stable-fixture-key".into();
    }
    if claude {
        turn["tools"][0]["cache_control"] = json!({"type":"ephemeral","ttl":"1h"});
        turn["cache_control"] = json!({"type":"ephemeral","ttl":"5m"});
    }
    let history = match wire {
        WireApi::Gemini => "contents",
        WireApi::ChatCompletions | WireApi::Messages => "messages",
        WireApi::Responses | WireApi::GeminiInteractions => "input",
    };
    let prefix = serde_json::to_vec(&turn[history][0]).unwrap();
    let tools = serde_json::to_vec(&turn["tools"]).unwrap();
    for (index, expected) in [&first, &second].into_iter().enumerate() {
        let send = client.post(&endpoint).json(&turn);
        let send = match wire {
            WireApi::Messages if claude => send
                .header("x-api-key", LOCAL)
                .header("anthropic-version", MESSAGES_VERSION)
                .header("anthropic-beta", "feature-a")
                .header("anthropic-beta", "feature-b, feature-a, oauth-2025-04-20")
                .header("anthropic-auth-token", "do-not-forward"),
            WireApi::Messages => send
                .header("x-api-key", LOCAL)
                .header("anthropic-version", "2023-06-01"),
            WireApi::Gemini | WireApi::GeminiInteractions => send.header("x-goog-api-key", LOCAL),
            _ => send.bearer_auth(LOCAL),
        };
        let response = send.send().await.unwrap();
        let status = response.status();
        let got: Value = response.json().await.unwrap();
        assert_eq!(status, 200, "{connector:?} {wire:?} {index}: {got}");
        if connector == KeyConnector::Partner(partner::Provider::Devin) {
            assert_eq!(
                got["choices"][0]["finish_reason"],
                expected["choices"][0]["finish_reason"]
            );
            assert_eq!(
                got["choices"][0]["message"]["tool_calls"],
                expected["choices"][0]["message"]["tool_calls"]
            );
            if index == 1 {
                assert_eq!(got["choices"][0]["message"]["content"], "OK");
            } else {
                assert_eq!(
                    got["choices"][0]["message"]["reasoning_content"],
                    "fixture-thought"
                );
            }
        } else {
            assert_eq!(&got, expected, "{connector:?} {wire:?} {index}");
        }
        if index == 0 {
            append_result(wire, &mut turn, &got);
            if matches!(connector, KeyConnector::Partner(_)) {
                use crate::protocol::tool_links::{request_result_ids, response_call_ids};
                let calls = response_call_ids(&got, wire).collect::<Vec<_>>();
                assert_eq!(calls.len(), 2, "{connector:?} {wire:?}");
                assert_ne!(calls[0], calls[1]);
                assert_eq!(
                    request_result_ids(&turn, wire).collect::<Vec<_>>(),
                    [calls[1], calls[0]],
                    "{connector:?} {wire:?}"
                );
            }
        }
    }
    if claude {
        let count: Value = client
            .post(format!("{endpoint}/count_tokens"))
            .header("x-api-key", LOCAL)
            .header("anthropic-version", MESSAGES_VERSION)
            .json(&json!({"model":MODEL,"messages":turn["messages"],"tools":turn["tools"]}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(count["input_tokens"], 42);
    }
    let captured = peer.await.unwrap();
    workers.shutdown().await;
    assert_eq!(captured.len(), 2 + usize::from(claude));
    for (index, request) in captured.iter().enumerate() {
        assert!(!request.headers.contains(LOCAL));
        assert!(!request.headers.contains(partner::PREFIX));
        if connector == KeyConnector::Partner(partner::Provider::Devin) {
            assert_eq!(request.headers.matches(&secret).count(), 2);
            assert!(request.body.windows(6).any(|w| w == b"lookup"));
            assert_eq!(
                occurrences(&request.body, b"Lookup"),
                1,
                "Devin full history: {} -> {} bytes",
                captured[0].body.len(),
                request.body.len()
            );
            if index == 1 {
                let ids: Vec<_> = request
                    .body
                    .windows(6)
                    .filter(|w| w.starts_with(b"call_"))
                    .collect();
                assert_eq!(ids, [b"call_1", b"call_2", b"call_2", b"call_1"]);
                let mut rest = request.body.as_slice();
                for token in [
                    "{\"n\":7}",
                    "{\"n\":8}",
                    "fixture-thought",
                    "other",
                    "call_2",
                    "found",
                    "call_1",
                ] {
                    let start = rest
                        .windows(token.len())
                        .position(|w| w == token.as_bytes())
                        .unwrap();
                    rest = &rest[start + token.len()..];
                }
            }
            continue;
        }
        assert_eq!(request.headers.matches(&secret).count(), 1);
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        if claude {
            let headers = request.headers.to_ascii_lowercase();
            assert!(headers.contains("accept: application/json"));
            assert!(headers.contains(&format!("anthropic-version: {MESSAGES_VERSION}")));
            assert_eq!(
                headers.contains("authorization: bearer "),
                connector != KeyConnector::Anthropic
            );
            assert_eq!(
                headers.contains("x-api-key:"),
                connector == KeyConnector::Anthropic
            );
            assert!(!headers.contains("do-not-forward"));
            assert_eq!(headers.matches("anthropic-beta:").count(), 1);
            assert_eq!(
                headers.matches("oauth-2025-04-20").count(),
                usize::from(connector != KeyConnector::Anthropic)
            );
            if index < 2 {
                assert!(headers.contains("feature-a"));
                assert!(headers.contains("feature-b"));
                assert!(headers.contains("extended-cache-ttl-2025-04-11"));
                assert_eq!(headers.matches("feature-a").count(), 1);
                assert!(!headers.contains("token-counting-"));
                assert_eq!(body["cache_control"], turn["cache_control"]);
            } else {
                assert!(headers.contains("token-counting-2024-11-01"));
                assert!(!headers.contains("extended-cache-ttl-"));
            }
        }
        let body = if connector == KeyConnector::Partner(partner::Provider::Antigravity) {
            &body["request"]
        } else {
            &body
        };
        let mut expected_turn = turn.clone();
        if claude_partner {
            crate::providers::claude::mcp::apply(&mut expected_turn, "source", None);
            assert_eq!(
                body["tools"], expected_turn["tools"],
                "{connector:?} {wire:?}"
            );
            let expected_tools = serde_json::to_vec(&expected_turn["tools"]).unwrap();
            assert_eq!(
                occurrences(&request.body, &expected_tools),
                1,
                "{connector:?} {wire:?}"
            );
            assert_eq!(body.get("prompt_cache_key"), turn.get("prompt_cache_key"));
            if index >= 1 {
                assert_eq!(
                    normalize_claude_history(&body[history]),
                    normalize_claude_history(&expected_turn[history]),
                    "{connector:?} {wire:?}"
                );
            }
        } else {
            if muse {
                let sent_tools = body["tools"].as_array().unwrap();
                let original = turn["tools"].as_array().unwrap();
                assert_eq!(
                    sent_tools.len(),
                    original.len() + 1,
                    "{connector:?} {wire:?}"
                );
                assert_eq!(
                    &sent_tools[..original.len()],
                    original.as_slice(),
                    "{connector:?} {wire:?}"
                );
                assert_eq!(sent_tools.last().unwrap()["type"], "namespace");
                assert_eq!(sent_tools.last().unwrap()["name"], "muse");
                let expected_tools = serde_json::to_vec(&body["tools"]).unwrap();
                assert_eq!(
                    occurrences(&request.body, &expected_tools),
                    1,
                    "{connector:?} {wire:?}"
                );
            } else {
                assert_eq!(body["tools"], turn["tools"], "{connector:?} {wire:?}");
                assert_eq!(
                    occurrences(&request.body, &tools),
                    1,
                    "{connector:?} {wire:?}"
                );
            }
            assert_eq!(body.get("prompt_cache_key"), turn.get("prompt_cache_key"));
            assert_eq!(
                occurrences(&request.body, &prefix),
                1,
                "{connector:?} {wire:?}: initial history item changed or repeated ({} -> {} bytes)",
                captured[0].body.len(),
                request.body.len()
            );
            if index >= 1 {
                assert_eq!(body[history], turn[history], "{connector:?} {wire:?}");
            }
        }
    }
    let events = events.lock().unwrap();
    check_turn_usage(&events, wire, &format!("{connector:?} {wire:?}"));
    let mut sample = events[0].clone();
    for (reported, measured) in [(None, None), (Some(0), Some((8, 0))), (Some(9), None)] {
        sample.cached_input_tokens = reported;
        assert_eq!(sample.measured_cache(), measured);
    }
    assert!(
        captured[1].body.len() > captured[0].body.len(),
        "{connector:?} {wire:?}"
    );
    for (event, request) in events.iter().zip(&captured) {
        if connector != KeyConnector::Partner(partner::Provider::Devin) {
            check_payload(event, &request.body, crate::usage::RequestPayloadMode::Full);
        }
        let record = serde_json::to_string(event).unwrap();
        for private in [
            LOCAL,
            &secret,
            "c3ludGhldGlj",
            "Lookup",
            "signed-fixture",
            "opaque-fixture",
            "fixture-thought",
            "stable-fixture-key",
        ] {
            assert!(!record.contains(private), "{connector:?} {wire:?}");
        }
    }
}

fn normalize_claude_history(value: &Value) -> Value {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("cache_control");
                for child in object.values_mut() {
                    strip(child);
                }
            }
            Value::Array(items) => {
                for item in items {
                    strip(item);
                }
            }
            _ => {}
        }
    }
    let mut normalized = value.clone();
    strip(&mut normalized);
    if let Some(messages) = normalized.as_array_mut() {
        for message in messages {
            let Some(content) = message.get_mut("content") else {
                continue;
            };
            if let Some(blocks) = content.as_array_mut() {
                blocks.retain(|block| {
                    !(block.get("type").and_then(Value::as_str) == Some("text")
                        && block
                            .get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|text| {
                                text.starts_with("<system-reminder>")
                                    && text.contains("# currentDate")
                            }))
                });
            }
            let text = content
                .as_array()
                .filter(|blocks| blocks.len() == 1)
                .and_then(|blocks| blocks[0].as_object())
                .filter(|block| {
                    block.len() == 2 && block.get("type").and_then(Value::as_str) == Some("text")
                })
                .and_then(|block| block.get("text").cloned());
            if let Some(text) = text {
                *content = text;
            }
        }
    }
    normalized
}

fn check_payload(event: &crate::UsageEvent, body: &[u8], mode: crate::usage::RequestPayloadMode) {
    let observed = event
        .routing
        .as_ref()
        .and_then(|r| r.transport.as_ref())
        .and_then(|t| t.request_payload.as_ref())
        .expect("physical JSON diagnostics");
    assert_eq!(observed.mode, mode, "{:?}", event.wire_api);
    assert_eq!(observed.body_bytes, body.len() as u64);
    assert_eq!(observed.json_bytes, observed.body_bytes);
}

#[tokio::test]
async fn claude_oauth_responses_bridge_replays_original_thinking_and_paired_result() {
    let provider = partner::Provider::Claude.route().unwrap();
    let upstream = source(provider.connector, provider.base_url, WireApi::Messages);
    let first = signed_call();
    let mut final_reply = reply(WireApi::Messages);
    final_reply["id"] = "msg_done".into();
    let (tls, peer) = auth_fixture::peer(vec![
        (
            "api.anthropic.com",
            "POST /v1/messages?beta=true",
            200,
            first.clone(),
        ),
        (
            "api.anthropic.com",
            "POST /v1/messages?beta=true",
            200,
            final_reply,
        ),
    ])
    .await;
    let mut gateway = desktop(provider.connector, upstream, tls).await;
    let send = |body: Value| {
        gateway
            .client
            .post(format!("{}/v1/responses", gateway.origin))
            .bearer_auth(LOCAL)
            .header("openai-beta", "private-client-feature")
            .header("anthropic-beta", "not-native")
            .header("anthropic-workspace-id", "not-native")
            .json(&body)
            .send()
    };
    let response = send(tool_request(WireApi::Responses)).await.unwrap();
    let status = response.status();
    let call: Value = response.json().await.unwrap();
    assert_eq!(status, 200, "{call}");
    let item = call["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap();
    assert_eq!(item["name"], "lookup");
    let response = send(json!({
        "model":MODEL,"previous_response_id":call["id"],
        "input":[{"type":"function_call_output","call_id":item["call_id"],"output":"found"}]
    }))
    .await
    .unwrap();
    let status = response.status();
    let answer: Value = response.json().await.unwrap();
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["output"][0]["content"][0]["text"], "OK");
    let requests = peer.await.unwrap();
    gateway.workers.shutdown().await;
    assert_eq!(requests.len(), 2);
    for request in &requests {
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer synthetic-upstream"));
        assert!(headers.contains("anthropic-version: 2023-06-01"));
        assert!(headers.contains("anthropic-beta:"));
        assert!(headers.contains("oauth-2025-04-20"));
        for private in ["private-client-feature", "not-native", LOCAL, "x-api-key:"] {
            assert!(!headers.contains(private));
        }
    }
    let first_body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let alias = first_body["tools"][0]["name"].as_str().unwrap();
    assert!(alias.starts_with("mcp__"), "{alias}");
    let mut expected_content = first["content"].clone();
    for block in expected_content.as_array_mut().unwrap() {
        if block["type"] == "tool_use" {
            block["name"] = alias.into();
        }
    }
    let body: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(body["messages"][1]["content"], expected_content);
    let result = &body["messages"][2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert!(body.get("previous_response_id").is_none());
}

#[tokio::test]
async fn partner_routes_roundtrip_native_tool_calls_in_the_desktop_pool() {
    let mut covered = std::collections::BTreeSet::new();
    for (connector, base, wire) in partner_routes() {
        cycle(connector, base, wire).await;
        covered.insert(wire);
    }
    assert_eq!(covered, WireApi::ALL_NATIVE.into_iter().collect());
}

#[tokio::test]
async fn muse_rejection_never_replays_the_prompt_on_a_fresh_credential() {
    use hyper::service::Service;
    use hyper_util::service::TowerToHyperService;
    use tokio::sync::{mpsc, watch};
    let connector = KeyConnector::Partner(partner::Provider::MuseCode);
    for (_, base, wire) in partner_routes().filter(|r| r.0 == connector) {
        let url = url::Url::parse(base).unwrap();
        let host = url.host_str().unwrap().to_owned();
        let target = expected_target(connector, &url, wire, false);
        for status in [401, 403] {
            // One listener and source, two runtime publications as on Desktop.
            // The second mint deliberately has a shorter lifetime.
            let mint = |key, ttl| {
                (
                    "api.meta.ai",
                    "POST /muse-code/key",
                    200,
                    json!({"api_key":key,"expires_in":ttl,"base_url":"https://api.meta.ai/v1",
                        "is_subs_active":true,"require_payment":false}),
                )
            };
            let (issuer, issued) = auth_fixture::peer(vec![
                mint("synthetic-upstream", 3600),
                mint("second-child", 1800),
            ])
            .await;
            let (app, mut grant) = partner::muse_fixture(&issuer).await;
            let (tls, peer) = auth_fixture::serve(vec![
                (
                    host.clone(),
                    target.clone(),
                    status,
                    "application/json",
                    r#"{"error":{"message":"key rejected"}}"#.into(),
                ),
                (
                    host.clone(),
                    target.clone(),
                    200,
                    "application/json",
                    final_reply(wire).to_string(),
                ),
            ])
            .await;
            let (notify, mut rejected) = mpsc::unbounded_channel();
            let publish = |grant: &partner::StoredGrant| {
                let mut upstream = source(connector, base, wire);
                upstream.api_key = grant.token(&upstream.id, &app).unwrap().to_owned();
                let access = KeyAccess {
                    connector,
                    grant_expires_at_ms: Some(grant.expires_at_ms()),
                    extra_usage_disabled: true,
                    reserve_basis_points: 0,
                };
                let runtime = Arc::new(crate::GatewayRuntime::synthetic_key_gateway(
                    upstream,
                    access,
                    tls.clone(),
                    &[("key", LOCAL)],
                    grant.authorization_revision(),
                    Arc::new(|_| {}),
                ));
                let notify = notify.clone();
                runtime.set_muse_rejection_callback(move |id, child, revision| {
                    notify.send((id.to_owned(), child, revision)).unwrap();
                    std::future::ready(())
                });
                runtime
            };
            let first = publish(&grant);
            let (routes, current) = watch::channel(first.clone());
            let gateway = axum::Router::new().fallback(move |request: axum::extract::Request| {
                let router = crate::gateway::router(current.borrow().clone());
                async move {
                    TowerToHyperService::new(router)
                        .call(request)
                        .await
                        .unwrap()
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let worker = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap();
            for (prompt, success) in [("original-turn", false), ("fresh-turn", true)] {
                let path = hosted_text_path(wire, MODEL, false).unwrap();
                let body = crate::sources::text_probe_body(wire, MODEL, prompt, 64, false);
                let response = client
                    .post(format!("{origin}{path}"))
                    .bearer_auth(LOCAL)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status().is_success(), success, "{wire:?} {status}");
                response.bytes().await.unwrap();
                if !success {
                    let (id, rejection, revision) = rejected.try_recv().unwrap();
                    assert_eq!(id, "source");
                    assert!(revision == grant.authorization_revision());
                    assert!(rejection.matches(&grant));
                    grant = rejection.defer(grant).unwrap();
                    let marker = grant.begin_renewal(&app).unwrap();
                    let old = partner::StoredGrant::read(
                        app.provider,
                        &id,
                        grant.expires_at_ms(),
                        &marker,
                    )
                    .unwrap();
                    grant = grant.renew(&app, &issuer).await.unwrap();
                    assert!(grant.completes_renewal(&old));
                    assert!(!rejection.matches(&grant));
                    let next = publish(&grant);
                    first.retire_into_replacement(&next);
                    routes.send_replace(next);
                }
            }
            worker.abort();
            assert!(rejected.try_recv().is_err());
            let mints = issued.await.unwrap();
            assert_eq!(mints.len(), 2);
            assert!(
                mints
                    .iter()
                    .all(|r| r.headers.contains("dca:fixture-parent"))
            );
            let requests = peer.await.unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(occurrences(&requests[0].body, b"original-turn"), 1);
            assert_eq!(occurrences(&requests[1].body, b"original-turn"), 0);
            assert_eq!(occurrences(&requests[1].body, b"fresh-turn"), 1);
            assert!(requests[0].headers.contains("synthetic-upstream"));
            assert!(requests[1].headers.contains("second-child"));
            assert!(
                requests
                    .iter()
                    .all(|r| !r.headers.contains("dca:fixture-parent"))
            );
        }
    }
}

#[tokio::test]
async fn named_sources_roundtrip_native_calls_and_results_through_the_desktop_pool() {
    for (connector, base, wire) in routes() {
        cycle(connector, base, wire).await;
    }
}
