use super::*;
use axum::http::Uri;
use zenith_relay_core::{
    ProtocolFeature, ResponseAffinityBinding, ResponseAffinityStore, RuntimeContinuationStores,
    UpstreamProtocolPolicy,
};

const MODEL: &str = "claude-thread-test";
const BETA: &str = "message-threads-2026-08-12";
const VERSION: &str = "2026-10-21";
const OTHER_KEY: &str = "another-synthetic-local-key";
const THINKING: &str = "synthetic-signed-thinking";

struct Sent {
    query: Option<String>,
    headers: HeaderMap,
    body: Bytes,
}

#[derive(Default)]
struct AffinityWrites(Mutex<Vec<ResponseAffinityBinding>>);

impl ResponseAffinityStore for AffinityWrites {
    fn load(&self, now: u64) -> Result<Vec<ResponseAffinityBinding>, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|row| row.expires_at_ms > now)
            .cloned()
            .collect())
    }

    fn find(&self, key: &str, now: u64) -> Result<Option<ResponseAffinityBinding>, String> {
        Ok(self.load(now)?.into_iter().rev().find(|row| row.key == key))
    }

    fn upsert(&self, row: &ResponseAffinityBinding) -> Result<(), String> {
        self.0.lock().unwrap().push(row.clone());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.lock().unwrap().retain(|row| row.key != key);
        Ok(())
    }

    fn delete_candidate(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Reply {
    ToolCycle,
    Reject(u16, &'static str),
    Pause,
    Interrupted,
    Refused,
    Fallback,
    Truncated { tool_call: bool },
    Disconnect { continuation: bool },
}

async fn upstream(reply: Reply) -> (TestServer, Arc<Mutex<Vec<Sent>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let app = Router::new().route(
        "/v1/messages",
        post(move |uri: Uri, headers: HeaderMap, body: Bytes| {
            let request = parse_fixture_request(&body).unwrap();
            captured.lock().unwrap().push(Sent {
                query: uri.query().map(str::to_owned),
                headers,
                body,
            });
            async move { response(reply, &request) }
        }),
    );
    (spawn(app).await, requests)
}

fn response(reply: Reply, request: &Value) -> Response<Body> {
    let previous = request
        .pointer("/thread/previous_message_id")
        .and_then(Value::as_str);
    if let Reply::Disconnect { continuation } = reply
        && previous.is_some() == continuation
    {
        return Response::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from_stream(stream::iter([
                Ok(Bytes::from_static(b"{\"type\":\"message\",")),
                Err(std::io::Error::other("synthetic connection loss")),
            ])))
            .unwrap();
    }
    if let (Reply::Reject(status, code), Some(_)) = (reply, previous) {
        let kind = if status == 404 {
            "not_found_error"
        } else {
            "invalid_request_error"
        };
        return (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({"type":"error","error":{
                "type":kind,"message":"Synthetic request rejection","details":{"error_code":code}
            }})),
        )
            .into_response();
    }
    let (id, reason, blocks) = match (reply, previous) {
        (Reply::Pause, None) => ("msg_start", "pause_turn", json!([])),
        (Reply::Refused, None) => ("msg_start", "refusal", json!([])),
        (Reply::Truncated { tool_call: true }, None) => (
            "msg_start",
            "max_tokens",
            json!([{"type":"tool_use","id":"toolu_partial","name":"lookup","input":{}}]),
        ),
        (Reply::Truncated { tool_call: false }, None) => (
            "msg_start",
            "max_tokens",
            json!([{"type":"text","text":"Truncated text"}]),
        ),
        (Reply::ToolCycle, Some("msg_start")) => (
            "msg_lookup",
            "tool_use",
            json!([
                {"type":"thinking","thinking":"synthetic","signature":THINKING},
                {"type":"tool_use","id":"toolu_lookup","name":"lookup","input":{"q":"status"}}
            ]),
        ),
        (_, Some(_)) => (
            "msg_done",
            "end_turn",
            json!([{"type":"text","text":"Synthetic final answer"}]),
        ),
        (_, None) => (
            "msg_start",
            "end_turn",
            json!([{"type":"text","text":"Synthetic first answer"}]),
        ),
    };
    let mut usage = json!({"input_tokens":7,"cache_read_input_tokens":4000,
        "cache_creation_input_tokens":29,"output_tokens":3,
        "cache_creation":{"ephemeral_5m_input_tokens":19,"ephemeral_1h_input_tokens":10}});
    if matches!(reply, Reply::Fallback) {
        usage["iterations"] = json!([{"type":"fallback_message","model":"fallback-test"}]);
    }
    let mut message = json!({"type":"message","role":"assistant","id":id,
        "model":MODEL,"content":blocks,"stop_reason":reason,"usage":usage});
    if request["stream"] != true {
        return Json(message).into_response();
    }
    message["content"] = json!([]);
    message["usage"]["output_tokens"] = 0.into();
    message["usage"]
        .as_object_mut()
        .unwrap()
        .shift_remove("iterations");
    message["stop_reason"] = Value::Null;
    let mut events = vec![json!({"type":"message_start","message":message})];
    for (i, block) in blocks.as_array().unwrap().iter().enumerate() {
        let mut initial = block.clone();
        let deltas = match block["type"].as_str() {
            Some("text") => {
                initial["text"] = "".into();
                vec![json!({"type":"text_delta","text":block["text"]})]
            }
            Some("thinking") => {
                initial["thinking"] = "".into();
                initial["signature"] = "".into();
                vec![
                    json!({"type":"thinking_delta","thinking":block["thinking"]}),
                    json!({"type":"signature_delta","signature":block["signature"]}),
                ]
            }
            Some("tool_use") if block["id"] == "toolu_lookup" => {
                initial["input"] = json!({});
                vec![
                    json!({"type":"input_json_delta","partial_json":"{\"q\":"}),
                    json!({"type":"input_json_delta","partial_json":"\"status\"}"}),
                ]
            }
            Some("tool_use") => {
                vec![json!({"type":"input_json_delta","partial_json":"{\"q\":"})]
            }
            _ => Vec::new(),
        };
        events.push(json!({"type":"content_block_start","index":i,"content_block":initial}));
        for delta in deltas {
            events.push(json!({"type":"content_block_delta","index":i,"delta":delta}));
        }
        events.push(json!({"type":"content_block_stop","index":i}));
    }
    events.push(json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":usage}));
    if !matches!(reply, Reply::Interrupted) {
        events.push(json!({"type":"message_stop"}));
    }
    let wire = events
        .iter()
        .map(|event| {
            format!(
                "event: {}\r\ndata: {event}\r\n\r\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect::<String>();
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from(wire))
        .unwrap()
}

fn source(id: &str, upstream: &TestServer, credential: &str, qualified: bool) -> RuntimeSource {
    let models = vec![MODEL.into(), "other-thread-test".into()];
    let mut source = RuntimeSource::unrestricted(ProviderSource {
        id: id.into(),
        name: "Synthetic Claude endpoint".into(),
        base_url: format!("{}/v1/messages", upstream.base_url),
        api_key: credential.into(),
        proxy_url: None,
        wire_api: WireApi::Messages,
        models,
    });
    if qualified {
        source.protocol_config.capabilities = source
            .source
            .models
            .iter()
            .map(|model| ModelEndpointCapability {
                model_id: model.clone(),
                upstream_wire_api: WireApi::Messages,
                status: CapabilityStatus::Confirmed,
                origin: CapabilityOrigin::Manual,
                checked_at_ms: 1,
                features: [(ProtocolFeature::MessageThreads, CapabilityStatus::Confirmed)].into(),
                reasoning_efforts: Vec::new(),
                token_limits: Default::default(),
                service_tiers: None,
            })
            .collect();
    }
    source
}

async fn relay(
    sources: Vec<RuntimeSource>,
    stores: &RuntimeContinuationStores,
) -> (TestServer, Arc<Mutex<Vec<UsageEvent>>>) {
    relay_with_preference(sources, stores, UpstreamProtocolPolicy::Auto).await
}

async fn relay_with_preference(
    sources: Vec<RuntimeSource>,
    stores: &RuntimeContinuationStores,
    preference: UpstreamProtocolPolicy,
) -> (TestServer, Arc<Mutex<Vec<UsageEvent>>>) {
    relay_with_options(
        sources,
        GatewayRuntimeOptions {
            continuation_state: Some(stores.clone()),
            ..Default::default()
        },
        preference,
    )
    .await
}

async fn relay_with_options(
    sources: Vec<RuntimeSource>,
    options: GatewayRuntimeOptions,
    preference: UpstreamProtocolPolicy,
) -> (TestServer, Arc<Mutex<Vec<UsageEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let runtime = GatewayRuntime::from_pool(
        sources,
        [("key-a", LOCAL_KEY), ("key-b", OTHER_KEY)]
            .map(|(id, secret)| {
                RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: id.into(),
                    secret: secret.into(),
                })
            })
            .to_vec(),
        options,
        Arc::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    assert!(runtime.set_key_upstream_protocol("key-a", preference));
    (spawn(gateway::router(Arc::new(runtime))).await, events)
}

fn client_request(
    client: &reqwest::Client,
    relay: &TestServer,
    key: &str,
    workspace: &str,
    body: &Value,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{}/v1/messages?beta=true", relay.base_url))
        .bearer_auth(key)
        .header("anthropic-version", VERSION)
        .header("anthropic-beta", BETA)
        .header("anthropic-workspace-id", workspace)
        .json(body)
}

fn create(stream: bool) -> Value {
    json!({"model":MODEL,"max_tokens":1024,"stream":stream,
        "thread":{"type":"create"},
        "cache_control":{"type":"ephemeral"},
        "system":"Use the supplied context.",
        "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}],
        "messages":[{"role":"user","content":"Start"}]})
}

fn resume(id: &str, stream: bool, messages: Value) -> Value {
    json!({"model":MODEL,"max_tokens":1024,"stream":stream,
        "thread":{"type":"continue","previous_message_id":id},
        "cache_control":{"type":"ephemeral"},"messages":messages})
}

async fn expect_error(request: reqwest::RequestBuilder, status: u16, code: Option<&str>) {
    let response = request.send().await.unwrap();
    let actual = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(actual.as_u16(), status, "{body}");
    assert_eq!(body["type"], "error");
    assert_eq!(
        body.pointer("/error/details/error_code")
            .and_then(Value::as_str),
        code
    );
}

#[tokio::test]
async fn thread_settings_are_fixed_but_header_and_cache_field_order_are_not() {
    let (fixture, observed) = upstream(Reply::ToolCycle).await;
    let (relay, _) = relay(
        vec![source("thread", &fixture, SOURCE_KEY, true)],
        &RuntimeContinuationStores::default(),
    )
    .await;
    let client = reqwest::Client::new();
    let mut first = create(false);
    first["cache_control"] = json!({"type":"ephemeral","ttl":"1h"});
    let response = client_request(&client, &relay, LOCAL_KEY, "wrk", &first)
        .header("anthropic-beta", "feature-a, feature-b")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut next = resume("msg_start", true, json!([{"role":"user","content":"Next"}]));
    next["cache_control"] = json!({"ttl":"1h","type":"ephemeral"});
    for flags in ["feature-a", "feature-a,feature-b,feature-c"] {
        expect_error(
            client_request(&client, &relay, LOCAL_KEY, "wrk", &next)
                .header("anthropic-beta", flags),
            400,
            Some("thread_fingerprint_mismatch"),
        )
        .await;
    }
    let mut changed = next.clone();
    changed["cache_control"]["ttl"] = json!("5m");
    for (workspace, status, code) in [
        ("wrk", 400, "thread_fingerprint_mismatch"),
        ("other", 404, "thread_not_found"),
    ] {
        expect_error(
            client_request(&client, &relay, LOCAL_KEY, workspace, &changed)
                .header("anthropic-beta", "feature-a,feature-b"),
            status,
            Some(code),
        )
        .await;
    }
    assert_eq!(observed.lock().unwrap().len(), 1);
    let response = client_request(&client, &relay, LOCAL_KEY, "wrk", &next)
        .header("anthropic-beta", "feature-b")
        .header("anthropic-beta", "feature-a, feature-b")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains(THINKING));
    let calls = observed.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].headers.get_all("anthropic-beta").iter().count(), 3);
    assert_eq!(calls[1].body.as_ref(), serde_json::to_vec(&next).unwrap());
}

#[tokio::test]
async fn thread_tool_cycle_preserves_deltas_and_cache_usage_in_json_and_sse() {
    for modes in [
        [false; 3],
        [true; 3],
        [true, false, true],
        [false, true, false],
    ] {
        let (fixture, observed) = upstream(Reply::ToolCycle).await;
        let affinity = Arc::new(AffinityWrites::default());
        let (relay, events) = relay_with_options(
            vec![source("thread", &fixture, SOURCE_KEY, true)],
            GatewayRuntimeOptions {
                response_affinity_store: Some(affinity.clone()),
                ..Default::default()
            },
            UpstreamProtocolPolicy::Auto,
        )
        .await;
        let client = reqwest::Client::new();
        let mut first = create(modes[0]);
        first["messages"][0]["content"] = "x".repeat(160 * 1024).into();
        let second = resume(
            "msg_start",
            modes[1],
            json!([{"role":"user","content":"Check the status for this synthetic order."}]),
        );
        let third = resume(
            "msg_lookup",
            modes[2],
            json!([{"role":"user","content":[{"type":"tool_result",
                "tool_use_id":"toolu_lookup","content":"Ready"}]}]),
        );
        for (body, expected, continuing) in [
            (&first, "Synthetic first answer", false),
            (&second, THINKING, true),
            (&third, "Synthetic final answer", true),
        ] {
            let writes_before = affinity.0.lock().unwrap().len();
            let response = client_request(&client, &relay, LOCAL_KEY, "wrk_test", body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            assert!(text.contains(expected), "{text}");
            if continuing {
                let writes = affinity.0.lock().unwrap();
                let [thread] = &writes[writes_before..] else {
                    panic!("only the next thread owner should be persisted");
                };
                assert!(thread.key.starts_with("messages-thread:"));
                assert_eq!(thread.candidate_id.len(), 129);
                assert!(!format!("{thread:?}").contains("msg_"));
            }
        }
        let received = observed.lock().unwrap();
        assert_eq!(received.len(), 3);
        for (sent, expected) in received.iter().zip([&first, &second, &third]) {
            assert_eq!(sent.query.as_deref(), Some("beta=true"));
            assert_eq!(sent.headers["anthropic-version"], VERSION);
            assert_eq!(sent.headers["anthropic-beta"], BETA);
            assert_eq!(sent.headers["anthropic-workspace-id"], "wrk_test");
            assert_eq!(sent.headers["x-api-key"], SOURCE_KEY);
            assert!(!sent.headers.contains_key(AUTHORIZATION));
            assert_eq!(sent.body.as_ref(), serde_json::to_vec(expected).unwrap());
        }
        // Compare the exact JSON on each leg with a stateless replay of the same turn.
        let mut full_replay = first.clone();
        full_replay.as_object_mut().unwrap().shift_remove("thread");
        full_replay["stream"] = modes[2].into();
        full_replay["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":"Synthetic first answer"}),
            second["messages"][0].clone(),
            json!({"role":"assistant","content":[
                {"type":"thinking","thinking":"synthetic","signature":THINKING},
                {"type":"tool_use","id":"toolu_lookup","name":"lookup","input":{"q":"status"}}
            ]}),
            third["messages"][0].clone(),
        ]);
        let baseline = serde_json::to_vec(&full_replay).unwrap().len();
        let client_delta = serde_json::to_vec(&third).unwrap().len();
        let upstream_delta = received[2].body.len();
        assert!(baseline > 160 * 1024 && client_delta < 350 && upstream_delta == client_delta);
        eprintln!(
            "stream={modes:?}; JSON bytes per hop: replay={baseline}, client delta={client_delta}, upstream delta={upstream_delta}"
        );
        let ledger = events.lock().unwrap();
        assert_eq!(ledger.len(), 3, "{ledger:?}");
        assert!(ledger.iter().all(|event| event.success
            && event.input_tokens == Some(4036)
            && event.cached_input_tokens == Some(4000)
            && event.cache_write_input_tokens == Some(29)
            && event.tool_use.provider_usage.as_ref().is_some_and(|usage| {
                usage.cache_write_tokens_by_ttl.get("5m") == Some(&19)
                    && usage.cache_write_tokens_by_ttl.get("1h") == Some(&10)
            })
            && event.output_tokens == Some(3)));
    }
}

#[tokio::test]
async fn thread_restart_recovers_only_the_exact_key_grant_and_route() {
    let (fixture, observed) = upstream(Reply::ToolCycle).await;
    let store = Arc::new(AffinityWrites::default());
    let start = async |credential: &'static str| {
        relay_with_options(
            vec![source("thread", &fixture, credential, true)],
            GatewayRuntimeOptions {
                response_affinity_store: Some(store.clone()),
                ..Default::default()
            },
            UpstreamProtocolPolicy::Auto,
        )
        .await
        .0
    };
    let client = reqwest::Client::new();
    let first = start(SOURCE_KEY).await;
    let reply = client_request(&client, &first, LOCAL_KEY, "wrk", &create(false))
        .send()
        .await
        .unwrap();
    assert!(reply.text().await.unwrap().contains("msg_start"));
    drop(first);
    let next = resume("msg_start", true, json!([{"role":"user","content":"next"}]));
    let replaced = start("other-fixture-grant").await;
    let reopened = start(SOURCE_KEY).await;
    for (server, key) in [(&replaced, LOCAL_KEY), (&reopened, OTHER_KEY)] {
        expect_error(
            client_request(&client, server, key, "wrk", &next),
            404,
            Some("thread_not_found"),
        )
        .await;
    }
    let reply = client_request(&client, &reopened, LOCAL_KEY, "wrk", &next)
        .send()
        .await
        .unwrap();
    assert!(reply.text().await.unwrap().contains(THINKING));
    assert_eq!(observed.lock().unwrap().len(), 2);
    assert!(!format!("{:?}", store.0.lock().unwrap()).contains("msg_start"));
}

#[tokio::test]
async fn thread_never_sends_foreign_state_or_uses_an_unqualified_route() {
    let (first_fixture, first_) = upstream(Reply::ToolCycle).await;
    let (second_fixture, second_) = upstream(Reply::ToolCycle).await;
    let stores = RuntimeContinuationStores::default();
    let first = source("trusted", &first_fixture, SOURCE_KEY, true);
    let second = source("alternative", &second_fixture, SOURCE_KEY, true);
    let (original, _) = relay(vec![first.clone()], &stores).await;
    let client = reqwest::Client::new();
    let baseline = client_request(
        &client,
        &original,
        LOCAL_KEY,
        "wrk_original",
        &create(false),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(baseline.status(), 200);
    let delta = resume(
        "msg_start",
        false,
        json!([{"role":"user","content":"continue"}]),
    );
    for (key, workspace) in [(OTHER_KEY, "wrk_original"), (LOCAL_KEY, "wrk_other")] {
        expect_error(
            client_request(&client, &original, key, workspace, &delta),
            404,
            Some("thread_not_found"),
        )
        .await;
    }
    let mut different_model = delta.clone();
    different_model["model"] = "other-thread-test".into();
    expect_error(
        client_request(
            &client,
            &original,
            LOCAL_KEY,
            "wrk_original",
            &different_model,
        ),
        404,
        Some("thread_not_found"),
    )
    .await;
    expect_error(
        client_request(&client, &original, LOCAL_KEY, "wrk_original", &delta)
            .header("anthropic-user-profile-id", "profile_other"),
        404,
        Some("thread_not_found"),
    )
    .await;
    let (both, _) = relay_with_preference(
        vec![first.clone(), second.clone()],
        &stores,
        UpstreamProtocolPolicy::Responses,
    )
    .await;
    expect_error(
        client_request(&client, &both, LOCAL_KEY, "wrk_original", &create(false)),
        400,
        Some("thread_unsupported_request"),
    )
    .await;
    let response = client_request(&client, &both, LOCAL_KEY, "wrk_original", &delta)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("toolu_lookup"));
    let moved = source("trusted", &second_fixture, SOURCE_KEY, true);
    let mut model_removed = moved.clone();
    model_removed.source.models.retain(|model| model != MODEL);
    model_removed
        .protocol_config
        .capabilities
        .retain(|row| row.model_id != MODEL);
    let mut rotated = first;
    rotated.source.api_key = "replacement-synthetic-source-key".into();
    for sources in [
        vec![second.clone()],
        vec![rotated, second.clone()],
        vec![moved],
        vec![model_removed],
    ] {
        let (changed, _) = relay(sources, &stores).await;
        expect_error(
            client_request(&client, &changed, LOCAL_KEY, "wrk_original", &delta),
            404,
            Some("thread_not_found"),
        )
        .await;
    }
    let (unknown, _) = relay(
        vec![source("unqualified", &second_fixture, SOURCE_KEY, false)],
        &stores,
    )
    .await;
    expect_error(
        client_request(&client, &unknown, LOCAL_KEY, "wrk_original", &create(false)),
        400,
        Some("thread_unsupported_request"),
    )
    .await;
    let mut repeats_tools = delta.clone();
    repeats_tools["tools"] = Value::Null;
    let mut repeats_system = delta.clone();
    repeats_system["system"] = Value::Null;
    for bad in [
        client_request(&client, &original, LOCAL_KEY, "wrk_original", &delta)
            .header("Connection", "anthropic-beta"),
        client_request(&client, &original, LOCAL_KEY, "wrk_original", &delta)
            .header("anthropic-version", VERSION),
        client_request(&client, &original, LOCAL_KEY, "wrk_original", &delta)
            .header("anthropic-workspace-id", "wrk_second"),
        client_request(
            &client,
            &original,
            LOCAL_KEY,
            "wrk_original",
            &repeats_tools,
        ),
        client_request(
            &client,
            &original,
            LOCAL_KEY,
            "wrk_original",
            &repeats_system,
        ),
    ] {
        expect_error(bad, 400, None).await;
    }
    assert_eq!(first_.lock().unwrap().len(), 2);
    assert!(second_.lock().unwrap().is_empty());
    // A normal Messages request on the same unqualified route keeps its old contract.
    let mut normal = create(false);
    normal.as_object_mut().unwrap().shift_remove("thread");
    let reply = client
        .post(format!("{}/v1/messages", unknown.base_url))
        .header("x-api-key", LOCAL_KEY)
        .json(&normal)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let requests = second_.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].query.is_none());
    assert_eq!(requests[0].headers["anthropic-version"], "2023-06-01");
    assert_eq!(
        requests[0].body.as_ref(),
        serde_json::to_vec(&normal).unwrap()
    );
}

#[tokio::test]
async fn thread_errors_reach_the_client_without_replay_or_model_penalty() {
    for (status, code) in [
        (404, "thread_not_found"),
        (400, "thread_already_continued"),
        (400, "thread_continue_in_flight"),
        (400, "thread_fingerprint_mismatch"),
        (400, "thread_unsupported_request"),
    ] {
        let (fixture, seen) = upstream(Reply::Reject(status, code)).await;
        let (relay, events) = relay(
            vec![source("thread", &fixture, SOURCE_KEY, true)],
            &RuntimeContinuationStores::default(),
        )
        .await;
        let client = reqwest::Client::new();
        let reply = client_request(&client, &relay, LOCAL_KEY, "wrk_test", &create(false))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        expect_error(
            client_request(
                &client,
                &relay,
                LOCAL_KEY,
                "wrk_test",
                &resume(
                    "msg_start",
                    true,
                    json!([{"role":"user","content":"New turn"}]),
                ),
            ),
            status,
            Some(code),
        )
        .await;
        assert_eq!(seen.lock().unwrap().len(), 2);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[1].error_category.as_deref(), Some(code));
        assert!(events[1].cooldown_scope.is_none());
    }
}

#[tokio::test]
async fn thread_requires_a_valid_terminal_and_resumes_a_paused_turn() {
    for (fixture_reply, stream, resumable) in [
        (Reply::Interrupted, true, false),
        (Reply::Refused, false, false),
        (Reply::Refused, true, false),
        (Reply::Fallback, false, false),
        (Reply::Fallback, true, false),
        (Reply::Truncated { tool_call: true }, false, false),
        (Reply::Truncated { tool_call: true }, true, false),
        (Reply::Truncated { tool_call: false }, false, true),
        (Reply::Truncated { tool_call: false }, true, true),
        (Reply::Pause, false, true),
        (Reply::Pause, true, true),
    ] {
        let (fixture, observed) = upstream(fixture_reply).await;
        let (relay, events) = relay(
            vec![source("thread", &fixture, SOURCE_KEY, true)],
            &RuntimeContinuationStores::default(),
        )
        .await;
        let client = reqwest::Client::new();
        let request = create(stream);
        let reply = client_request(&client, &relay, LOCAL_KEY, "wrk_test", &request)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{fixture_reply:?}, stream={stream}");
        let body = reply.text().await;
        if matches!(fixture_reply, Reply::Interrupted) {
            let usage = events.lock().unwrap();
            assert_eq!(usage.len(), 1);
            assert_eq!(
                usage[0].error_category.as_deref(),
                Some("stream_incomplete")
            );
            assert_eq!(usage[0].output_tokens, Some(3));
        } else if stream {
            assert!(body.unwrap().contains("event: message_stop"));
        }
        let messages = if matches!(fixture_reply, Reply::Pause) {
            json!([])
        } else {
            json!([{"role":"user","content":"Next turn"}])
        };
        let delta = resume("msg_start", stream, messages);
        let next = client_request(&client, &relay, LOCAL_KEY, "wrk_test", &delta);
        if resumable {
            let reply = next.send().await.unwrap();
            assert_eq!(reply.status(), 200, "{fixture_reply:?}, stream={stream}");
            assert!(
                reply
                    .text()
                    .await
                    .unwrap()
                    .contains("Synthetic final answer")
            );
        } else {
            expect_error(next, 404, Some("thread_not_found")).await;
        }
        assert_eq!(
            observed.lock().unwrap().len(),
            if resumable { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn thread_does_not_replay_after_an_ambiguous_disconnect() {
    for continuation in [false, true] {
        let (fixture, primary) = upstream(Reply::Disconnect { continuation }).await;
        let (alternate, secondary) = upstream(Reply::Disconnect { continuation }).await;
        let stores = RuntimeContinuationStores::default();
        let first = source("thread", &fixture, SOURCE_KEY, true);
        let mut body = create(false);
        if continuation {
            let (original, _) = relay(vec![first.clone()], &stores).await;
            let status = client_request(
                &reqwest::Client::new(),
                &original,
                LOCAL_KEY,
                "wrk_test",
                &body,
            )
            .send()
            .await
            .unwrap()
            .status();
            assert_eq!(status, 200);
            body = resume(
                "msg_start",
                false,
                json!([{"role":"user","content":"next"}]),
            );
        }
        let (relay, events) = relay(
            vec![first, source("other", &alternate, SOURCE_KEY, true)],
            &stores,
        )
        .await;
        let response = client_request(
            &reqwest::Client::new(),
            &relay,
            LOCAL_KEY,
            "wrk_test",
            &body,
        )
        .send()
        .await
        .unwrap();
        assert!(response.status().is_server_error());
        let _ = response.bytes().await.unwrap();
        let first_count = primary.lock().unwrap().len();
        let alternate_count = secondary.lock().unwrap().len();
        if continuation {
            assert_eq!((first_count, alternate_count), (2, 0));
        } else {
            assert_eq!(first_count + alternate_count, 1);
        }
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].attempt, 1);
        assert!(!events[0].success);
    }
}

#[tokio::test]
async fn thread_cannot_be_converted_or_used_for_token_counting() {
    let (fixture, observed) = upstream(Reply::ToolCycle).await;
    let mut converted = source("converted", &fixture, SOURCE_KEY, false);
    converted.source.wire_api = WireApi::Responses;
    converted.source.base_url = format!("{}/v1/responses", fixture.base_url);
    let stores = RuntimeContinuationStores::default();
    let (bridge, _) = relay(vec![converted], &stores).await;
    let client = reqwest::Client::new();
    expect_error(
        client_request(&client, &bridge, LOCAL_KEY, "wrk_test", &create(false)),
        400,
        Some("thread_unsupported_request"),
    )
    .await;
    let (native, _) = relay(vec![source("thread", &fixture, SOURCE_KEY, true)], &stores).await;
    let response = client
        .post(format!("{}/v1/messages/count_tokens", native.base_url))
        .header("x-api-key", LOCAL_KEY)
        .header("anthropic-version", VERSION)
        .header("anthropic-beta", BETA)
        .json(&resume("msg_start", false, json!([])))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("full conversation without thread")
    );
    assert!(observed.lock().unwrap().is_empty());
}
