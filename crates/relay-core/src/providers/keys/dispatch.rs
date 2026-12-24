//! Exercise the shared native executor through TLS, without public admission,
//! real credentials, DNS or a provider. Both runtimes use synthetic grants.
use super::{KEY_ENDPOINTS, KeyConnector, VERTEX_ENDPOINT};
use crate::gateway::hosted::*;
use crate::providers::auth_fixture;
use crate::providers::{connectors::AccountConnector, partner};
use crate::{ProviderSource, WireApi};
use axum::http::Request;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::time::{Duration, Instant};

mod antigravity;
mod claude;
mod desktop;
mod kimi;
#[path = "../../test_support/model_reply.rs"]
mod model_reply;

const MODEL: &str = "fixture";
const DEVICE: &str = "b9aa71bb-4bac-4844-9ff3-724da1f2095b";
const VERTEX: &str =
    "https://aiplatform.googleapis.com/v1/projects/fixture/locations/global/publishers/google";

struct SingleSend(AtomicBool);

impl HostedDispatchAuthority for SingleSend {
    fn claim<'a>(&'a self, _: &'a HostedAttempt) -> BoxFuture<'a, Result<(), ClaimError>> {
        Box::pin(async {
            assert!(!self.0.swap(true, Ordering::SeqCst), "duplicate send");
            Ok(())
        })
    }
}

fn reply(wire: WireApi) -> Value {
    model_reply::success(wire, MODEL)
}

fn sse(wire: WireApi, wrapped: bool, mut full: Value) -> String {
    let frames = match wire {
        WireApi::Responses => {
            full["output"][0]["id"] = "msg_test".into();
            full["output"][0]["status"] = "completed".into();
            vec![
                json!({"type":"response.created","sequence_number":0,"response":{
                    "id":"resp_test","model":MODEL,"status":"in_progress","output":[]}}),
                json!({"type":"response.output_item.added","sequence_number":1,"output_index":0,
                    "item":{"id":"msg_test","type":"message","role":"assistant","status":"in_progress","content":[]}}),
                json!({"type":"response.content_part.added","sequence_number":2,"output_index":0,
                    "content_index":0,"item_id":"msg_test","part":{"type":"output_text","text":""}}),
                json!({"type":"response.output_text.delta","sequence_number":3,"output_index":0,
                    "content_index":0,"item_id":"msg_test","delta":"OK"}),
                json!({"type":"response.output_text.done","sequence_number":4,"output_index":0,
                    "content_index":0,"item_id":"msg_test","text":"OK"}),
                json!({"type":"response.content_part.done","sequence_number":5,"output_index":0,
                    "content_index":0,"item_id":"msg_test","part":full["output"][0]["content"][0]}),
                json!({"type":"response.output_item.done","sequence_number":6,"output_index":0,"item":full["output"][0]}),
                json!({"type":"response.completed","sequence_number":7,"response":full}),
            ]
        }
        WireApi::ChatCompletions => vec![
            json!({"object":"chat.completion.chunk","id":"chatcmpl-test","model":MODEL,
                "choices":[{"index":0,"delta":{"role":"assistant","content":"OK"},"finish_reason":null}]}),
            json!({"object":"chat.completion.chunk","id":"chatcmpl-test","model":MODEL,
                "choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            json!({"object":"chat.completion.chunk","id":"chatcmpl-test","model":MODEL,
                "choices":[],"usage":full["usage"]}),
        ],
        WireApi::Messages => vec![
            json!({"type":"message_start","message":{"type":"message","id":"msg_test","model":MODEL,
                "role":"assistant","content":[],"stop_reason":null,"usage":full["usage"]}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"OK"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}),
            json!({"type":"message_stop"}),
        ],
        WireApi::Gemini => {
            let content = full["candidates"][0]
                .as_object_mut()
                .unwrap()
                .shift_remove("content");
            vec![json!({"candidates":[{"index":0,"content":content}]}), full]
        }
        WireApi::GeminiInteractions => vec![
            json!({"event_type":"interaction.created","interaction":{
                "id":"int_test","model":MODEL,"status":"in_progress"}}),
            json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"OK"}}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"interaction.completed","interaction":full}),
        ],
    };
    let mut body: String = frames
        .into_iter()
        .map(|v| {
            let frame = if wrapped { json!({"response":v}) } else { v };
            format!("data: {frame}\n\n")
        })
        .collect();
    if wire == WireApi::ChatCompletions {
        body.push_str("data: [DONE]\n\n");
    }
    body
}

fn routes() -> impl Iterator<Item = (KeyConnector, &'static str, WireApi)> {
    KEY_ENDPOINTS
        .iter()
        .chain([&VERTEX_ENDPOINT])
        .flat_map(|endpoint| {
            let base = match endpoint.connector {
                KeyConnector::Vertex => VERTEX,
                _ => endpoint.base_url,
            };
            endpoint
                .upstream
                .iter()
                .map(move |&wire| (endpoint.connector, base, wire))
        })
}

fn partner_routes() -> impl Iterator<Item = (KeyConnector, &'static str, WireApi)> {
    partner::Provider::ALL
        .into_iter()
        .flat_map(|p| p.routes())
        .flat_map(|route| {
            route
                .upstream
                .iter()
                .map(move |&wire| (route.connector, route.base_url, wire))
        })
}

/// Host the gateway actually contacts for a route. Grok CLI OAuth HTTP chat
/// keeps its configured `api.x.ai` root but is sent to the CLI chat proxy.
fn request_host(connector: KeyConnector, base: &url::Url, wire: WireApi) -> String {
    if connector == KeyConnector::Partner(partner::Provider::GrokBuild)
        && wire == WireApi::Responses
    {
        return url::Url::parse(crate::providers::keys::XAI_CLI_CHAT_ROOT)
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();
    }
    base.host_str().unwrap().to_owned()
}

fn source(connector: KeyConnector, base: &str, wire: WireApi) -> ProviderSource {
    let key = match connector {
        KeyConnector::KimiCode => "sk-kimi-fixture",
        KeyConnector::MinimaxPlan => "sk-cp-fixture",
        _ => "synthetic-upstream",
    };
    ProviderSource {
        name: "Synthetic".into(),
        id: "source".into(),
        base_url: base.into(),
        wire_api: wire,
        models: vec![MODEL.into()],
        api_key: match connector {
            KeyConnector::Partner(p @ partner::Provider::Copilot) => {
                let tag = partner::copilot::tag(base)
                    .unwrap()
                    .map(|v| format!("@{v}"))
                    .unwrap_or_default();
                format!("{}{}{tag}:{key}", partner::PREFIX, p.connector_id())
            }
            KeyConnector::Partner(p @ partner::Provider::Antigravity) => {
                format!("{}{}:project-id:{key}", partner::PREFIX, p.connector_id())
            }
            KeyConnector::Partner(p @ (partner::Provider::KimiCom | partner::Provider::KimiAi)) => {
                format!("{}{}@{DEVICE}:{key}", partner::PREFIX, p.connector_id())
            }
            KeyConnector::Partner(p) => format!("{}{}:{key}", partner::PREFIX, p.connector_id()),
            _ => key.into(),
        },
        proxy_url: None,
    }
}

fn admitted<'a>(
    wire: WireApi,
    stream: bool,
    id: &str,
    body: &'a str,
) -> (HostedAttempt, Request<&'a [u8]>, SingleSend) {
    let request = Request::post(hosted_text_path(wire, MODEL, stream).unwrap())
        .header("authorization", "Bearer synthetic-client")
        .body(body.as_bytes())
        .unwrap();
    let attempt = HostedAttempt {
        workspace_id: "fixture".into(),
        key_id: "key".into(),
        request_id: format!("request-{id}"),
        attempt_id: format!("attempt-{id}"),
        body_binding: HostedBodyBinding::from_bytes(body.as_bytes()),
        provider_revision: Some(1),
        authority_revision: 1,
        tariff_revision: 2,
        bound_micro_usd: 1000,
        max_input_bytes: 4096,
        max_output_tokens: 64,
        gemini_cache: None,
        source_id: "source".into(),
        model_id: MODEL.into(),
        wire_api: wire,
    };
    (attempt, request, SingleSend(AtomicBool::new(false)))
}

fn target(base: &url::Url, wire: WireApi, stream: bool) -> String {
    let path = hosted_text_path(wire, MODEL, stream).unwrap();
    let suffix = path
        .strip_prefix("/v1beta")
        .or_else(|| path.strip_prefix("/v1"))
        .unwrap();
    format!("POST {}{suffix}", base.path().trim_end_matches('/'))
}

fn expected_target(
    connector: KeyConnector,
    base: &url::Url,
    wire: WireApi,
    stream: bool,
) -> String {
    if connector == KeyConnector::Partner(partner::Provider::Claude) {
        return "POST /v1/messages?beta=true".into();
    }
    if connector == KeyConnector::Partner(partner::Provider::Copilot) && wire == WireApi::Messages {
        return "POST /v1/messages".into();
    }
    if connector == KeyConnector::Partner(partner::Provider::Antigravity) {
        return if stream {
            "POST /v1internal:streamGenerateContent?alt=sse".into()
        } else {
            "POST /v1internal:generateContent".into()
        };
    }
    if connector == KeyConnector::Partner(partner::Provider::Devin) {
        return "POST /exa.api_server_pb.ApiServerService/GetChatMessage".into();
    }
    if connector == KeyConnector::Partner(partner::Provider::GoogleUltra) {
        return "POST /v1beta/interactions:createPerUserQuota".into();
    }
    target(base, wire, stream)
}

fn metered_reply(connector: KeyConnector, wire: WireApi) -> Value {
    let mut body = reply(wire);
    if wire == WireApi::ChatCompletions
        && matches!(
            connector,
            KeyConnector::KimiCode
                | KeyConnector::Partner(partner::Provider::KimiAi | partner::Provider::KimiCom)
        )
    {
        let usage = body["usage"].as_object_mut().unwrap();
        let details = usage.remove("prompt_tokens_details").unwrap();
        usage.insert("cached_tokens".into(), details["cached_tokens"].clone());
    }
    body
}

fn wire_reply(
    connector: KeyConnector,
    wire: WireApi,
    body: &Value,
    stream: bool,
) -> (&'static str, Vec<u8>) {
    match connector {
        KeyConnector::Partner(partner::Provider::Devin) => {
            // Independent Connect fixture: message, stop, usage and end-stream.
            let data = if body["choices"][0]["finish_reason"] == "tool_calls" {
                b"\x4a\x0ffixture-thought\
                  \x32\x19\x0a\x06call_1\x12\x06lookup\x1a\x07{\"n\":7}\
                  \x32\x19\x0a\x06call_2\x12\x06lookup\x1a\x07{\"n\":8}"
                    .to_vec()
            } else {
                b"\x1a\x02OK".to_vec()
            };
            let mut reply = vec![0, 0, 0, 0, data.len() as u8];
            reply.extend(data);
            reply.extend_from_slice(b"\0\0\0\0\x0a\x28\x02\x3a\x06\x10\x06\x18\x01\x28\x02");
            reply.extend_from_slice(b"\x02\0\0\0\x02{}");
            ("application/connect+proto", reply)
        }
        _ if stream => {
            let wrapped = connector == KeyConnector::Partner(partner::Provider::Antigravity);
            (
                "text/event-stream",
                sse(wire, wrapped, body.clone()).into_bytes(),
            )
        }
        KeyConnector::Partner(partner::Provider::Antigravity) => {
            let wrapped = json!({"response":body});
            ("application/json", wrapped.to_string().into_bytes())
        }
        _ => ("application/json", body.to_string().into_bytes()),
    }
}

async fn exercise(connector: KeyConnector, base: &str, wire: WireApi) {
    let mut source = source(connector, base, wire);
    if let KeyConnector::Partner(p) = connector {
        source.base_url = if p == partner::Provider::Copilot {
            p.routes()
                .find(|r| r.base_url == base)
                .unwrap()
                .hosted_endpoint(wire)
                .unwrap()
        } else {
            p.hosted_endpoint_for(wire).unwrap()
        };
    }
    let credential = source.api_key.clone();
    let key = partner::bearer(&credential).map_or(credential.as_str(), |(_, key)| key);
    let base = url::Url::parse(base).unwrap();
    let steps = [false, true].map(|stream| {
        let action = expected_target(connector, &base, wire, stream);
        let (mime, body) = wire_reply(connector, wire, &metered_reply(connector, wire), stream);
        (
            request_host(connector, &base, wire),
            action,
            200,
            mime,
            body,
        )
    });
    let headers = concat!(
        "x-ratelimit-limit-requests: 100\r\nx-ratelimit-remaining-requests: 0\r\n",
        "anthropic-ratelimit-requests-limit: 3\r\nanthropic-ratelimit-requests-remaining: 2\r\n",
        "anthropic-ratelimit-unified-5h-utilization: 0.457\r\nanthropic-ratelimit-unified-7d-status: allowed\r\n",
    );
    let (client, server) = auth_fixture::serve_bytes(steps.into(), headers).await;
    let reported_zero = match connector {
        KeyConnector::Openai
        | KeyConnector::Meta
        | KeyConnector::Partner(partner::Provider::MuseCode) => Some(true),
        KeyConnector::Anthropic | KeyConnector::Partner(partner::Provider::Claude) => Some(false),
        _ => None,
    };
    let runtime = HostedTextRuntime::new(source, client).unwrap();
    let direct_claude = base.host_str() == Some("api.anthropic.com");
    for stream in [false, true] {
        let body = hosted_probe_body(wire, MODEL, "synthetic", 64, stream).to_string();
        let (attempt, request, authority) = admitted(wire, stream, &stream.to_string(), &body);
        let (kind, usage) = if stream {
            let deadline = Instant::now() + Duration::from_secs(12);
            let mut stream = runtime
                .start_stream(&attempt, request, &authority, deadline)
                .await
                .map_err(|e| (connector, wire, "SSE", e))
                .unwrap();
            assert_eq!(
                stream.reported_rate_zero(),
                reported_zero,
                "{connector:?} {wire:?}"
            );
            assert_eq!(stream.reported_windows().five_hour, direct_claude);
            assert_eq!(stream.reported_windows().seven_day, direct_claude);
            let mut terminal = None;
            while let Some(frame) = stream
                .next_frame()
                .await
                .map_err(|e| (connector, wire, "frame", e))
                .unwrap()
            {
                if let HostedStreamObservation::Terminal { kind, usage, .. } = frame.observation {
                    assert!(terminal.replace((kind, usage)).is_none());
                }
            }
            terminal.unwrap()
        } else {
            let reply = runtime
                .execute(&attempt, request, &authority)
                .await
                .map_err(|e| (connector, wire, "JSON", e))
                .unwrap();
            assert_eq!(
                reply.reported_rate_zero, reported_zero,
                "{connector:?} {wire:?}"
            );
            assert_eq!(reply.reported_windows.five_hour, direct_claude);
            assert_eq!(reply.reported_windows.seven_day, direct_claude);
            (reply.kind, reply.usage)
        };
        assert!(authority.0.load(Ordering::SeqCst));
        assert_eq!(kind, HostedTerminalKind::Completed);
        assert_eq!(
            usage.measured_cache(),
            Some((8, 2)),
            "{connector:?} {wire:?}"
        );
        assert_eq!(
            usage.billable(),
            [Some(8), Some(2), Some(1)],
            "{connector:?} {wire:?} stream={stream}"
        );
    }
    let sent = server.await.unwrap();
    assert_eq!(sent.len(), 2);
    for (request, stream) in sent.into_iter().zip([false, true]) {
        assert!(!request.headers.contains("synthetic-client"));
        assert!(!request.headers.contains(partner::PREFIX));
        if base.as_str() == crate::providers::claude::API_ROOT {
            let accept = if stream && connector != KeyConnector::Partner(partner::Provider::Claude)
            {
                "text/event-stream"
            } else {
                "application/json"
            };
            let headers = request.headers.to_ascii_lowercase();
            assert!(
                headers
                    .lines()
                    .any(|line| line == format!("accept: {accept}"))
            );
            assert!(
                headers
                    .lines()
                    .any(|line| line == format!("anthropic-version: {MESSAGES_VERSION}"))
            );
            if connector == KeyConnector::Partner(partner::Provider::Claude) {
                assert!(headers.contains("anthropic-beta:"));
                assert!(headers.contains("oauth-2025-04-20"));
            } else {
                assert!(!headers.contains("anthropic-beta:"));
            }
        }
        let bound = matches!(
            connector,
            KeyConnector::Partner(partner::Provider::KimiAi | partner::Provider::KimiCom)
        );
        assert_eq!(request.headers.contains(&DEVICE.replace('-', "")), bound);
        assert_eq!(
            request
                .headers
                .to_ascii_lowercase()
                .matches("x-msh-device-id:")
                .count(),
            usize::from(bound)
        );
        if connector == KeyConnector::Partner(partner::Provider::Devin) {
            assert!(
                request
                    .headers
                    .lines()
                    .any(|h| h.eq_ignore_ascii_case(&format!("Authorization: Basic {key}-{key}")))
            );
            assert_eq!(
                request
                    .body
                    .windows(key.len())
                    .filter(|w| *w == key.as_bytes())
                    .count(),
                1
            );
            assert!(
                !request
                    .body
                    .windows(partner::PREFIX.len())
                    .any(|w| w == partner::PREFIX.as_bytes())
            );
            assert!(request.body.ends_with(b"\xaa\x01\x07fixture"));
            continue;
        }
        if connector == KeyConnector::Partner(partner::Provider::Antigravity) {
            let envelope: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(envelope["project"], "project-id");
            assert_eq!(envelope["model"], MODEL);
            assert!(envelope["request"]["contents"].is_array());
        }
        assert!(
            !request
                .body
                .windows(key.len())
                .any(|bytes| bytes == key.as_bytes())
        );
        let expected = match wire {
            WireApi::Gemini | WireApi::GeminiInteractions if connector == KeyConnector::Gemini => {
                format!("x-goog-api-key: {key}")
            }
            WireApi::Messages
                if matches!(
                    connector,
                    KeyConnector::Anthropic
                        | KeyConnector::KimiCode
                        | KeyConnector::Minimax
                        | KeyConnector::MinimaxPlan
                ) =>
            {
                format!("x-api-key: {key}")
            }
            _ => format!("authorization: Bearer {key}"),
        };
        assert_eq!(request.headers.matches(key).count(), 1);
        assert!(
            request
                .headers
                .lines()
                .any(|h| h.eq_ignore_ascii_case(&expected))
        );
    }
}

#[tokio::test]
async fn rpc_catalogs_use_protected_posts_for_desktop_and_hosted_roots() {
    for (p, path, mime, response) in [
        (partner::Provider::Devin, "/exa.api_server_pb.ApiServerService/GetCliModelConfigs",
            "application/proto", b"\x0a\x0a\xb2\x01\x07fixture".to_vec()),
        (partner::Provider::Antigravity, "/v1internal:fetchAvailableModels",
            "application/json", br#"{"models":{"fixture":{"maxTokens":32768,"quotaInfo":{}},"blocked":{"authorized":false}}}"#.to_vec()),
    ] {
        let route = p.route().unwrap();
        for base in [route.base_url.to_owned(), p.hosted_endpoint().unwrap()] {
            let host = url::Url::parse(&base).unwrap().host_str().unwrap().to_owned();
            let (client, peer) = auth_fixture::serve_bytes(vec![
                (host, format!("POST {path}"), 200, mime, response.clone()),
            ], "").await;
            let mut provider = source(route.connector, &base, route.upstream[0]);
            provider.models.clear();
            let catalog = crate::observed_hosted_catalog_via(&client, &provider, None).await.unwrap();
            assert_eq!(catalog.models, [MODEL]);
            assert!(catalog.detected_model_prices.is_empty());
            let request = &peer.await.unwrap()[0];
            assert!(!request.headers.contains(partner::PREFIX));
            assert!(request.headers.contains("synthetic-upstream"));
            if p == partner::Provider::Devin {
                assert!(catalog.capabilities.is_empty());
                assert!(request.headers.contains("application/proto"));
                assert!(request.body.windows(18).any(|w| w == b"synthetic-upstream"));
            } else {
                assert_eq!(catalog.capabilities.len(), 1);
                assert_eq!(catalog.capabilities[0].token_limits.input, Some(32768));
                assert_eq!(catalog.capabilities[0].model_id, MODEL);
                assert_eq!(request.body, br#"{"project":"project-id"}"#);
            }
        }
    }
}

#[tokio::test]
async fn claude_grant_streams_then_continues_with_the_hosted_thread_contract() {
    let provider = partner::Provider::Claude;
    let wire = WireApi::Messages;
    let upstream = source(
        KeyConnector::Partner(provider),
        &provider.hosted_endpoint().unwrap(),
        wire,
    );
    let mut final_reply = reply(wire);
    final_reply["id"] = "msg_done".into();
    let (client, peer) = auth_fixture::serve(
        [
            ("text/event-stream", sse(wire, false, reply(wire))),
            ("application/json", final_reply.to_string()),
        ]
        .map(|(mime, body)| {
            (
                "api.anthropic.com".into(),
                "POST /v1/messages?beta=true".into(),
                200,
                mime,
                body,
            )
        })
        .into(),
    )
    .await;
    let runtime = HostedTextRuntime::new(upstream, client).unwrap();
    let mut turn = hosted_probe_body(wire, MODEL, "first", 64, true);
    turn["thread"] = json!({"type":"create"});
    turn["cache_control"] = json!({"type":"ephemeral","ttl":"1h"});
    let body = turn.to_string();
    let (attempt, request, authority) = admitted(wire, true, "first", &body);
    let mut stream = runtime
        .start_stream(
            &attempt,
            request,
            &authority,
            Instant::now() + Duration::from_secs(10),
        )
        .await
        .unwrap();
    assert!(authority.0.load(Ordering::SeqCst));
    assert!(stream.message_thread_id().is_none());
    while let Some(frame) = stream.next_frame().await.unwrap() {
        if !matches!(frame.observation, HostedStreamObservation::Terminal { .. }) {
            assert!(stream.message_thread_id().is_none());
        }
    }
    let previous = stream.message_thread_id().unwrap();
    assert_eq!(previous, "msg_test");
    turn["thread"] = json!({"type":"continue","previous_message_id":previous});
    turn["stream"] = false.into();
    turn["messages"] = json!([{"role":"user","content":"next"}]);
    let body = turn.to_string();
    let (attempt, request, authority) = admitted(wire, false, "next", &body);
    let response = runtime
        .execute(&attempt, request, &authority)
        .await
        .unwrap();
    assert!(authority.0.load(Ordering::SeqCst));
    assert_eq!(response.message_thread_id(MODEL), Some("msg_done"));
    let sent = peer.await.unwrap();
    assert_eq!(sent.len(), 2);
    for request in &sent {
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.contains("anthropic-beta:"));
        assert!(headers.contains("oauth-2025-04-20"));
        assert!(headers.contains("extended-cache-ttl-2025-04-11"));
        assert!(headers.contains(MESSAGES_THREAD_BETA));
        assert!(headers.contains(&format!("anthropic-version: {MESSAGES_VERSION}")));
        assert!(headers.contains("authorization: bearer synthetic-upstream"));
        assert!(!headers.contains("x-api-key:"));
        assert!(!headers.contains("synthetic-client"));
    }
    let sent_turn: Value = serde_json::from_slice(&sent[1].body).unwrap();
    assert_eq!(sent_turn["thread"], turn["thread"]);
    assert_eq!(sent_turn["cache_control"], turn["cache_control"]);
    assert!(
        sent_turn["system"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("x-anthropic-billing-header:")
    );
    assert!(sent_turn["metadata"]["user_id"].is_string());
}

#[tokio::test]
async fn unsupported_partner_requests_never_claim_a_send() {
    let route = partner::Provider::Devin.route().unwrap();
    let wire = route.upstream[0];
    let provider = source(route.connector, route.base_url, wire);
    let runtime = HostedTextRuntime::new(provider, reqwest::Client::new())
        .unwrap()
        .with_transport(Arc::new(LostExchange(
            std::io::ErrorKind::ConnectionRefused,
            AtomicBool::new(false),
        )));
    let mut body = hosted_probe_body(wire, MODEL, "synthetic", 64, false);
    body["stop"] = "stop".into();
    let encoded = body.to_string();
    let (attempt, request, authority) = admitted(wire, false, "unsupported", &encoded);
    assert!(matches!(
        runtime.execute(&attempt, request, &authority).await,
        Err(HostedExecutionError::InvalidRequest)
    ));
    assert!(!authority.0.load(Ordering::SeqCst));
}

#[tokio::test]
async fn partner_routes_strip_the_frame_for_json_and_sse() {
    assert_eq!(partner_routes().count(), 25);
    for (connector, base, wire) in partner_routes() {
        exercise(connector, base, wire).await;
    }
}

#[tokio::test]
async fn every_named_native_transport_serves_json_and_sse_with_one_claim_and_the_same_meter() {
    for (connector, base, wire) in routes() {
        exercise(connector, base, wire).await;
    }
}

struct LostExchange(std::io::ErrorKind, AtomicBool);

impl HostedTransport for LostExchange {
    fn exchange(&self, _: reqwest::Request) -> BoxFuture<'_, std::io::Result<reqwest::Response>> {
        assert!(
            !self.1.swap(true, Ordering::SeqCst),
            "replayed uncertain exchange"
        );
        Box::pin(async { Err(self.0.into()) })
    }
}

#[tokio::test]
async fn hosted_never_claims_or_sends_a_different_wire_in_json_or_sse() {
    for upstream in WireApi::ALL_NATIVE {
        let (connector, base, _) = routes().find(|r| r.2 == upstream).unwrap();
        let provider = source(connector, base, upstream);
        let transport = Arc::new(LostExchange(
            std::io::ErrorKind::ConnectionRefused,
            AtomicBool::new(false),
        ));
        let runtime = HostedTextRuntime::new(provider, reqwest::Client::new())
            .unwrap()
            .with_transport(transport.clone());
        for client in WireApi::ALL_NATIVE.into_iter().filter(|w| *w != upstream) {
            for stream in [false, true] {
                let body = hosted_probe_body(client, MODEL, "synthetic", 64, stream).to_string();
                let (attempt, request, authority) = admitted(client, stream, "wrong-wire", &body);
                let error = if stream {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    runtime
                        .start_stream(&attempt, request, &authority, deadline)
                        .await
                        .err()
                } else {
                    runtime.execute(&attempt, request, &authority).await.err()
                };
                assert_eq!(error, Some(HostedExecutionError::InvalidRequest));
                assert!(!authority.0.load(Ordering::SeqCst));
            }
        }
        assert!(!transport.1.load(Ordering::SeqCst));
    }
}

#[tokio::test]
async fn every_native_route_preserves_rejections_and_does_not_retry_uncertain_exchanges() {
    use HostedExecutionError::{Cooldown, OutcomeUnknown, UpstreamStatus};
    use std::io::ErrorKind::{ConnectionRefused, TimedOut};
    for (connector, base, wire) in routes().chain(partner_routes()) {
        let url = url::Url::parse(base).unwrap();
        let steps = [401, 403, 429, 503, 200].map(|status| {
            (
                request_host(connector, &url, wire),
                expected_target(connector, &url, wire, false),
                status,
                "application/json",
                r#"{"error":{"message":"private-provider-error"}}"#.to_owned(),
            )
        });
        let (client, server) =
            auth_fixture::serve_with_headers(steps.into(), "Retry-After: 2\r\n").await;
        let body = hosted_probe_body(wire, MODEL, "synthetic", 64, false).to_string();
        let new = || HostedTextRuntime::new(source(connector, base, wire), client.clone()).unwrap();
        for (id, expected) in [
            ("auth", UpstreamStatus(401)),
            ("permission", UpstreamStatus(403)),
            ("throttle", Cooldown(2000)),
            ("upstream", UpstreamStatus(503)),
            ("invalid", OutcomeUnknown(HostedUnknown::InvalidResponse)),
        ] {
            let (attempt, request, authority) = admitted(wire, false, id, &body);
            let error = new().execute(&attempt, request, &authority).await.err();
            assert_eq!(error, Some(expected), "{connector:?} {wire:?} {id}");
            assert!(authority.0.load(Ordering::SeqCst));
        }
        assert_eq!(server.await.unwrap().len(), 5);
        for kind in [TimedOut, ConnectionRefused] {
            let transport = Arc::new(LostExchange(kind, AtomicBool::new(false)));
            let runtime = new().with_transport(transport.clone());
            let (attempt, request, authority) = admitted(wire, false, "lost", &body);
            let error = runtime.execute(&attempt, request, &authority).await.err();
            assert_eq!(error, Some(OutcomeUnknown(HostedUnknown::SendUnconfirmed)));
            assert!(authority.0.load(Ordering::SeqCst) && transport.1.load(Ordering::SeqCst));
        }
    }
}

#[tokio::test]
async fn native_responses_sources_preserve_tool_identity_and_result_on_the_next_turn() {
    for (connector, base, wire) in routes()
        .chain(partner_routes())
        .filter(|r| r.2 == WireApi::Responses)
    {
        let url = url::Url::parse(base).unwrap();
        let call = json!({"type":"function_call","id":"fc_1","call_id":"call_1",
            "name":"lookup","arguments":"{}","status":"completed"});
        let mut first = reply(wire);
        first["output"] = json!([call]);
        let mut second = reply(wire);
        second["id"] = "resp_second".into();
        let steps = [first, second].map(|value| {
            (
                request_host(connector, &url, wire),
                target(&url, wire, false),
                200,
                "application/json",
                value.to_string(),
            )
        });
        let (client, server) = auth_fixture::serve(steps.into()).await;
        let runtime = HostedTextRuntime::new(source(connector, base, wire), client).unwrap();
        let mut turn = json!({"model":MODEL,"input":"Lookup","max_output_tokens":64,
            "tools":[{"type":"function","name":"lookup","parameters":{"type":"object","properties":{}}}]});
        for id in ["first", "second"] {
            let body = turn.to_string();
            let (attempt, request, authority) = admitted(wire, false, id, &body);
            let got = runtime
                .execute(&attempt, request, &authority)
                .await
                .unwrap();
            assert!(authority.0.load(Ordering::SeqCst));
            assert_eq!(got.kind, HostedTerminalKind::Completed);
            assert_eq!(got.usage.billable(), [Some(8), Some(2), Some(1)]);
            if id == "first" {
                let item = &got.body["output"][0];
                assert_eq!(item, &call);
                turn["input"] = json!([{"role":"user","content":"Lookup"},item,
                    {"type":"function_call_output","call_id":item["call_id"],"output":"synthetic-result"}]);
            } else {
                assert_eq!(got.body["id"], "resp_second");
            }
        }
        let sent = server.await.unwrap();
        let final_turn: Value = serde_json::from_slice(&sent[1].body).unwrap();
        assert_eq!(final_turn["input"], turn["input"]);
        if connector == KeyConnector::Partner(partner::Provider::MuseCode) {
            let tools = final_turn["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 2);
            assert_eq!(tools[0], turn["tools"][0]);
            assert_eq!(tools[1]["type"], "namespace");
            assert_eq!(tools[1]["name"], "muse");
        } else {
            assert_eq!(final_turn["tools"], turn["tools"]);
        }
    }
}
