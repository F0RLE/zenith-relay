use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, Response, StatusCode};
use axum::{Json, Router, routing::post};
use futures_util::{future::BoxFuture, stream};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use std::time::Duration;
use tokio::sync::Semaphore;
use zenith_relay_core::gateway::hosted::*;
use zenith_relay_core::{ProviderSource, WireApi};

#[cfg(feature = "desktop-transport")]
use rustls::crypto::aws_lc_rs as fixture_crypto;
#[cfg(feature = "desktop-transport")]
#[allow(dead_code)]
#[path = "../src/test_support/oauth_peer.rs"]
mod oauth_peer;

const SOURCE: &str = "fixture-source";
const MODEL: &str = "fixture-model";
const OUTPUT_TOKENS: u32 = 16;

fn body_for(request_id: &str, stream: bool) -> String {
    json!({"model":MODEL,"input":request_id,"max_output_tokens":OUTPUT_TOKENS,"stream":stream})
        .to_string()
}

#[test]
fn admitted_bytes_keep_the_existing_dispatch_commitment() {
    use ring::hmac;
    use sha2::{Digest, Sha256};

    let key = hmac::Key::new(hmac::HMAC_SHA256, &[31; 32]);
    let mut body = body_for(&"x".repeat(2 << 20), true).into_bytes();
    for bytes in [&[][..], &body[..64], &body] {
        let previous = hmac::sign(&key, &Sha256::digest(bytes));
        let binding = HostedBodyBinding::from_bytes(bytes);
        assert_eq!(binding.commitment(&key).as_ref(), previous.as_ref());
    }
    let binding = HostedBodyBinding::from_bytes(&body);
    body[1 << 20] = b'y';
    assert_ne!(HostedBodyBinding::from_bytes(&body), binding);
}

#[test]
#[ignore = "local timing control; run alone with --nocapture"]
fn large_http_preparation_costs_before_and_after_admission() {
    for size in [1 << 20, 2 << 20] {
        let input = (size - 160) / 10 * 10;
        let mut raw = body_for(&"x".repeat(input), true).into_bytes();
        assert!(raw.len() <= size);
        raw.resize(size, b' ');
        measure_preparation("text", &raw, Some(input));
    }
}

#[test]
#[ignore = "local timing control; run alone with --nocapture"]
fn large_http_history_and_tools_preparation() {
    let tools: Vec<_> = (0..315)
        .map(|n| {
            json!({
                "type":"function", "name":format!("lookup_{n}"),
                "description":"Search the synthetic item catalogue. ".repeat(28),
                "parameters":{"type":"object","properties":{
                    "query":{"type":"string"},"limit":{"type":"integer","minimum":1}
                },"required":["query"],"additionalProperties":false}
            })
        })
        .collect();
    for size in [1 << 20, 2 << 20] {
        let history: Vec<_> = (0..65)
            .map(|n| {
                let role = if n % 2 == 0 { "user" } else { "assistant" };
                json!({"role":role,"content":format!("Synthetic message {n}. ")})
            })
            .collect();
        let mut body = json!({"model":MODEL,"input":history,"tools":tools,
            "max_output_tokens":OUTPUT_TOKENS,"stream":true});
        let remaining = size - serde_json::to_vec(&body).unwrap().len();
        for (n, item) in body["input"].as_array_mut().unwrap().iter_mut().enumerate() {
            let extra = remaining / 65 + usize::from(n < remaining % 65);
            item["content"] = json!(format!(
                "{}{}",
                item["content"].as_str().unwrap(),
                "x".repeat(extra)
            ));
        }
        let raw = serde_json::to_vec(&body).unwrap();
        assert_eq!(raw.len(), size);
        measure_preparation("history_65_tools_315", &raw, None);
    }
}

fn measure_preparation(shape: &str, raw: &[u8], plain_input: Option<usize>) {
    use ring::hmac;
    use std::time::Instant;

    let path = "/v1/responses".parse().unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[7; 32]);
    let mut samples = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for n in 0..11 {
        let start = Instant::now();
        let parsed = HostedTextRequest::parse_for_key(&path, raw, &key).unwrap();
        let validated = Instant::now();
        let binding = HostedBodyBinding::from_bytes(parsed.body());
        let bound = Instant::now();
        let checked = HostedTextRequest::parse(&path, parsed.body()).unwrap();
        let rechecked = Instant::now();
        let confirmed = HostedBodyBinding::from_bytes(checked.body());
        let end = Instant::now();
        assert_eq!(
            parsed.input_bytes,
            plain_input.unwrap_or(parsed.body().len())
        );
        assert!(parsed.body() == checked.body(), "normalized body changed");
        assert_eq!(binding, confirmed);
        if n == 0 && plain_input.is_none() {
            let before: Value = serde_json::from_slice(raw).unwrap();
            let after: Value = serde_json::from_slice(parsed.body()).unwrap();
            assert!(before["input"] == after["input"], "history changed");
            assert!(before["tools"] == after["tools"], "tool schemas changed");
        }
        let stamps = [start, validated, bound, rechecked, end];
        for (samples, pair) in samples.iter_mut().zip(stamps.windows(2)) {
            samples.push((pair[1] - pair[0]).as_micros());
        }
    }
    let medians = samples.map(|mut s| {
        s.sort_unstable();
        s[s.len() / 2]
    });
    eprintln!(
        "body_bytes={} shape={shape} median_us [parse, bind, revalidate, rebind]={medians:?}",
        raw.len()
    );
}

fn admission(id: &str) -> HostedAttempt {
    let request_id = format!("request-{id}");
    HostedAttempt {
        workspace_id: format!("workspace-{id}"),
        key_id: format!("key-{id}"),
        body_binding: HostedBodyBinding::from_bytes(body_for(&request_id, false).as_bytes()),
        request_id,
        attempt_id: format!("attempt-{id}"),
        provider_revision: Some(1),
        authority_revision: 1,
        tariff_revision: 4,
        bound_micro_usd: 100,
        max_input_bytes: 128,
        max_output_tokens: OUTPUT_TOKENS,
        gemini_cache: None,
        source_id: SOURCE.into(),
        model_id: MODEL.into(),
        wire_api: WireApi::Responses,
    }
}

// This integration target links Core without cfg(test). Antigravity installs
// a Desktop-only transport marker; Hosted must still use its approved client.
#[cfg(feature = "desktop-transport")]
#[tokio::test]
async fn hosted_partner_dispatch_keeps_the_approved_client_with_desktop_transport() {
    for (wire, base, key, host, path) in [
        (
            WireApi::Gemini,
            "https://cloudcode-pa.googleapis.com/v1internal",
            "relay-grant-v1:google.antigravity_pkce:project-id:synthetic",
            "cloudcode-pa.googleapis.com",
            "POST /v1internal:generateContent",
        ),
        (
            WireApi::Responses,
            "https://api.x.ai/v1",
            "relay-grant-v1:xai.grok_build_device:synthetic",
            "cli-chat-proxy.grok.com",
            "POST /v1/responses",
        ),
    ] {
        let fixture = Fixture::new(Reply::Ok, false).await;
        fixture.open();
        let (client, peer) = oauth_peer::peer(vec![(
            host,
            path,
            403,
            json!({"error":{"message":"denied"}}),
        )])
        .await;
        let source = ProviderSource {
            id: SOURCE.into(),
            name: "Fixture".into(),
            base_url: base.into(),
            api_key: key.into(),
            wire_api: wire,
            models: vec![MODEL.into()],
            // A fallback Desktop client must not reach a public host.
            proxy_url: Some("http://127.0.0.1:1".into()),
        };
        let runtime = HostedTextRuntime::new(source, client).unwrap();
        let body = hosted_probe_body(wire, MODEL, "test", OUTPUT_TOKENS as i32, false).to_string();
        let mut attempt = admission("a");
        attempt.wire_api = wire;
        attempt.max_input_bytes = 1024;
        attempt.body_binding = HostedBodyBinding::from_bytes(body.as_bytes());
        fixture
            .host
            .records
            .lock()
            .unwrap()
            .approved
            .insert(attempt.attempt_id.clone(), attempt.clone());
        let request = Request::post(hosted_text_path(wire, MODEL, false).unwrap())
            .body(body.as_bytes())
            .unwrap();
        let result = runtime
            .execute(&attempt, request, fixture.host.as_ref())
            .await;
        assert!(
            matches!(result, Err(HostedExecutionError::UpstreamStatus(403))),
            "{wire:?}: {:?}",
            result.err()
        );
        assert_eq!(peer.await.unwrap().len(), 1);
        assert_eq!(fixture.host.claims.load(SeqCst), 1);
    }
}

#[derive(Default)]
struct Records {
    approved: HashMap<String, HostedAttempt>,
    consumed: HashMap<String, HostedAttempt>,
    revoked: HashSet<String>,
}

struct Authority {
    records: Mutex<Records>,
    claims: AtomicUsize,
    entered: Semaphore,
    acknowledgements: Semaphore,
    lose_ack: bool,
}

impl HostedDispatchAuthority for Authority {
    fn claim<'a>(&'a self, attempt: &'a HostedAttempt) -> BoxFuture<'a, Result<(), ClaimError>> {
        Box::pin(async move {
            self.claims.fetch_add(1, SeqCst);
            {
                let mut records = self.records.lock().unwrap();
                if records.approved.get(&attempt.attempt_id) != Some(attempt)
                    || records.revoked.contains(&attempt.workspace_id)
                {
                    return Err(ClaimError::Denied);
                }
                if records.consumed.contains_key(&attempt.attempt_id) {
                    return Err(ClaimError::AlreadyClaimed);
                }
                records
                    .consumed
                    .insert(attempt.attempt_id.clone(), attempt.clone());
            }
            self.entered.add_permits(1);
            self.acknowledgements.acquire().await.unwrap().forget();
            if self.lose_ack {
                Err(ClaimError::Unconfirmed)
            } else {
                Ok(())
            }
        })
    }
}

#[derive(Clone, Copy)]
enum Reply {
    Ok,
    Rejected,
    Throttled(&'static str),
    TimedOut,
    EmbeddedError,
    Interrupted,
    WrongModel,
    NotTerminal,
    EventStream(&'static [&'static str]),
}

struct Provider {
    requests: Mutex<Vec<(HeaderMap, Value)>>,
    active: AtomicUsize,
    peak: AtomicUsize,
    received: Semaphore,
    release: Semaphore,
    reply: Reply,
}

async fn upstream(
    State(s): State<Arc<Provider>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response<Body> {
    s.requests.lock().unwrap().push((headers, body.clone()));
    let n = s.active.fetch_add(1, SeqCst) + 1;
    s.peak.fetch_max(n, SeqCst);
    s.received.add_permits(1);
    let (status, reply) = match s.reply {
        Reply::Rejected => (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error":{"code":"insufficient_quota"}}),
        ),
        Reply::Throttled(code) => (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error":{"code":code,"message":"not insufficient balance"}}),
        ),
        Reply::TimedOut => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"type":"error","error":{"type":"timeout_error","message":"overloaded"}}),
        ),
        Reply::EmbeddedError => (
            StatusCode::OK,
            json!({"error":{"code":"credit_balance_exhausted","type":"insufficient_quota"}}),
        ),
        _ => (
            StatusCode::OK,
            json!({
                "id":"resp_fixture","object":"response",
                "model":if matches!(s.reply, Reply::WrongModel) { "unoffered" } else { MODEL },
                "status":if matches!(s.reply, Reply::NotTerminal) { "in_progress" } else { "completed" },
                "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":body["input"]}]}]
            }),
        ),
    };
    let mut response = Response::builder().status(status);
    if matches!(s.reply, Reply::Throttled(_)) {
        response = response.header("retry-after", "17");
    }
    let body = if let Reply::EventStream(types) = s.reply {
        for content_type in types {
            response = response.header("content-type", *content_type);
        }
        let event = json!({
            "type":"response.created",
            "sequence_number":0,
            "response":{"id":"resp_fixture","model":MODEL,"status":"in_progress"}
        });
        format!("data: {event}\n\n")
    } else {
        response = response.header("content-type", "application/json");
        reply.to_string()
    };
    // Headers may arrive immediately; keep the physical request active until the body.
    let data = stream::once(async move {
        s.release.acquire().await.unwrap().forget();
        s.active.fetch_sub(1, SeqCst);
        if matches!(s.reply, Reply::Interrupted) {
            Err(std::io::Error::other("fixture disconnect"))
        } else {
            Ok(axum::body::Bytes::from(body))
        }
    });
    response.body(Body::from_stream(data)).unwrap()
}

struct Fixture {
    runtime: HostedTextRuntime,
    host: Arc<Authority>,
    provider: Arc<Provider>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(reply: Reply, lose_ack: bool) -> Self {
        Self::with_proxy(reply, lose_ack, None).await
    }

    async fn with_proxy(reply: Reply, lose_ack: bool, proxy_url: Option<String>) -> Self {
        let provider = Arc::new(Provider {
            requests: Mutex::default(),
            active: 0.into(),
            peak: 0.into(),
            received: Semaphore::new(0),
            release: Semaphore::new(0),
            reply,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/v1/responses", post(upstream))
            .with_state(provider.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let host = Arc::new(Authority {
            records: Mutex::default(),
            claims: 0.into(),
            entered: Semaphore::new(0),
            acknowledgements: Semaphore::new(0),
            lose_ack,
        });
        for id in ["a", "b"] {
            let a = admission(id);
            host.records
                .lock()
                .unwrap()
                .approved
                .insert(a.attempt_id.clone(), a);
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none());
        let client = match proxy_url.as_deref() {
            Some(proxy) => zenith_relay_core::ProxyConfig::parse(proxy)
                .unwrap()
                .apply(client),
            None => client,
        };
        let runtime = HostedTextRuntime::new(
            ProviderSource {
                id: SOURCE.into(),
                name: "Fixture".into(),
                base_url: url,
                api_key: "fixture-upstream".into(),
                wire_api: WireApi::Responses,
                models: vec![MODEL.into()],
                proxy_url,
            },
            client.build().unwrap(),
        )
        .unwrap();
        Self {
            runtime,
            provider,
            host,
            server,
        }
    }

    async fn run(&self, a: &HostedAttempt) -> Result<Value, HostedExecutionError> {
        let body = body_for(&a.request_id, false);
        let request = Request::post("/v1/responses")
            .header("x-workspace-id", "workspace-b")
            .header("authorization", "Bearer not-an-upstream-key")
            .body(body.as_bytes())
            .unwrap();
        self.runtime
            .execute(a, request, self.host.as_ref())
            .await
            .map(|reply| reply.body)
    }

    fn open(&self) {
        self.host.acknowledgements.add_permits(8);
        self.provider.release.add_permits(8);
    }

    fn count(&self) -> usize {
        self.provider.requests.lock().unwrap().len()
    }
}

async fn reached(gate: &Semaphore) {
    tokio::time::timeout(Duration::from_secs(5), gate.acquire())
        .await
        .expect("barrier")
        .unwrap()
        .forget()
}

#[tokio::test]
async fn hosted_stream_requires_one_exact_event_stream_content_type() {
    for (types, accepted) in [
        (&["Text/Event-Stream; charset=utf-8"][..], true),
        (&["text/event-stream", "text/event-stream"][..], false),
        (&["text/event-stream-other"][..], false),
    ] {
        let f = Fixture::new(Reply::EventStream(types), false).await;
        let mut attempt = admission("a");
        let body = body_for(&attempt.request_id, true);
        attempt.body_binding = HostedBodyBinding::from_bytes(body.as_bytes());
        f.host
            .records
            .lock()
            .unwrap()
            .approved
            .insert(attempt.attempt_id.clone(), attempt.clone());
        f.open();
        let response = f
            .runtime
            .start_stream(
                &attempt,
                Request::post("/v1/responses")
                    .body(body.as_bytes())
                    .unwrap(),
                f.host.as_ref(),
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await;
        if accepted {
            let frame = response.unwrap().next_frame().await.unwrap().unwrap();
            assert_eq!(frame.observation, HostedStreamObservation::None);
        } else {
            assert_eq!(
                response.err(),
                Some(HostedExecutionError::OutcomeUnknown(
                    HostedUnknown::InvalidResponse
                )),
                "{types:?}"
            );
        }
    }
}

#[tokio::test]
async fn one_ack_one_send_bound_to_principal_route_and_price() {
    let f = Fixture::new(Reply::Ok, false).await;
    let a = admission("a");
    let send = f.run(&a);
    tokio::pin!(send);
    tokio::select! { biased; _ = &mut send => panic!("sent without ack"), () = reached(&f.host.entered) => {} }
    assert_eq!(f.count(), 0);
    f.open();
    assert_eq!(
        send.await.unwrap()["output"][0]["content"][0]["text"],
        a.request_id
    );
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
    );
    let mut b = admission("b");
    b.request_id.clone_from(&a.request_id);
    b.body_binding = a.body_binding;
    b.attempt_id.clone_from(&a.attempt_id);
    assert_eq!(
        f.run(&b).await,
        Err(HostedExecutionError::Claim(ClaimError::Denied))
    );
    let mut altered = admission("b");
    altered.bound_micro_usd += 1;
    assert_eq!(
        f.run(&altered).await,
        Err(HostedExecutionError::Claim(ClaimError::Denied))
    );
    let posts = f.provider.requests.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert!(!posts[0].0.contains_key("x-workspace-id"));
    assert_eq!(posts[0].0["authorization"], "Bearer fixture-upstream");
    assert_eq!(posts[0].1["store"], false);
}

#[tokio::test]
async fn refusal_and_unoffered_operations_never_send() {
    let f = Fixture::new(Reply::Ok, false).await;
    f.open();
    let a = admission("a");
    f.host
        .records
        .lock()
        .unwrap()
        .revoked
        .insert(a.workspace_id.clone());
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::Denied))
    );
    let substituted = body_for("different input", false);
    let request = Request::post("/v1/responses")
        .body(substituted.as_bytes())
        .unwrap();
    assert_eq!(
        f.runtime.execute(&a, request, f.host.as_ref()).await.err(),
        Some(HostedExecutionError::InvalidRequest)
    );
    for (path, extra) in [
        ("/v1/images/generations", json!({})),
        ("/v1/responses", json!({"stream":true})),
        ("/v1/responses", json!({"tools":[{"type":"web_search"}]})),
        (
            "/v1/responses",
            json!({"max_output_tokens":OUTPUT_TOKENS + 1}),
        ),
        (
            "/v1/responses",
            json!({"max_output_tokens":OUTPUT_TOKENS - 1}),
        ),
        (
            "/v1/responses",
            json!({"input":"x".repeat(a.max_input_bytes + 1)}),
        ),
        ("/v1/responses", json!({"workspace_id":"workspace-a"})),
    ] {
        let mut body = json!({"model":MODEL,"max_output_tokens":OUTPUT_TOKENS,"input":"fixture"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let bytes = serde_json::to_vec(&body).unwrap();
        let req = Request::post(path).body(bytes.as_slice()).unwrap();
        let mut attempt = a.clone();
        attempt.body_binding = HostedBodyBinding::from_bytes(&bytes);
        assert_eq!(
            f.runtime
                .execute(&attempt, req, f.host.as_ref())
                .await
                .err(),
            Some(HostedExecutionError::InvalidRequest),
            "{path}: {extra}"
        );
    }
    assert_eq!(f.host.claims.load(SeqCst), 1);
    // Empty tools are valid plain text, not an unsupported operation. The
    // revoked workspace must still be denied before any provider request.
    let bytes = serde_json::to_vec(&json!({
        "model":MODEL,"max_output_tokens":OUTPUT_TOKENS,"input":"fixture","tools":[]
    }))
    .unwrap();
    let mut attempt = a.clone();
    attempt.body_binding = HostedBodyBinding::from_bytes(&bytes);
    let req = Request::post("/v1/responses")
        .body(bytes.as_slice())
        .unwrap();
    assert_eq!(
        f.runtime
            .execute(&attempt, req, f.host.as_ref())
            .await
            .err(),
        Some(HostedExecutionError::Claim(ClaimError::Denied))
    );
    assert_eq!(f.host.claims.load(SeqCst), 2);
    assert_eq!(f.count(), 0);
    assert!(f.run(&admission("b")).await.is_ok());
}

#[tokio::test]
async fn two_principals_compete_for_one_physical_slot_and_recheck_after_waiting() {
    for revoke in [false, true] {
        let f = Fixture::new(Reply::Ok, false).await;
        let (a, b) = (admission("a"), admission("b"));
        f.host.acknowledgements.add_permits(2);
        let first = f.run(&a);
        tokio::pin!(first);
        tokio::select! { biased; _ = &mut first => panic!("body not released"), () = reached(&f.provider.received) => {} }
        let second = f.run(&b);
        tokio::pin!(second);
        // Poll B into the actual scheduler while A's upstream body is held.
        assert!(futures_util::poll!(&mut second).is_pending());
        assert_eq!(f.host.claims.load(SeqCst), 1);
        assert_eq!(f.count(), 1);
        if revoke {
            f.host
                .records
                .lock()
                .unwrap()
                .revoked
                .insert(b.workspace_id.clone());
        }
        f.provider.release.add_permits(2);
        assert!(first.await.is_ok());
        let result = tokio::time::timeout(Duration::from_secs(5), second)
            .await
            .unwrap();
        if revoke {
            assert_eq!(result, Err(HostedExecutionError::Claim(ClaimError::Denied)));
        } else {
            assert_eq!(
                result.unwrap()["output"][0]["content"][0]["text"],
                b.request_id
            );
        }
        assert_eq!(f.count(), if revoke { 1 } else { 2 });
        assert_eq!(f.provider.peak.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn lost_ack_and_lost_outcome_never_replay() {
    for (lose_ack, count) in [(true, 0), (false, 1)] {
        let f = Fixture::new(Reply::Interrupted, lose_ack).await;
        f.open();
        let a = admission("a");
        let result = f.run(&a).await;
        if lose_ack {
            assert_eq!(
                result,
                Err(HostedExecutionError::Claim(ClaimError::Unconfirmed))
            );
        } else {
            // The connection may close before the client receives the headers.
            assert!(
                matches!(
                    result,
                    Err(HostedExecutionError::OutcomeUnknown(
                        HostedUnknown::SendUnconfirmed | HostedUnknown::ReadInterrupted
                    ))
                ),
                "{result:?}"
            );
        }
        assert_eq!(
            f.run(&a).await,
            Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
        );
        assert_eq!(f.count(), count);
        assert_eq!(
            f.host.records.lock().unwrap().consumed.get(&a.attempt_id),
            Some(&a)
        );
    }
}

#[tokio::test]
async fn typed_timeout_keeps_the_observed_status_and_does_not_replay() {
    let f = Fixture::new(Reply::TimedOut, false).await;
    f.open();
    let a = admission("a");
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::ServiceStatus {
            status: 500,
            issue: HostedServiceIssue::Timeout,
        })
    );
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
    );
    assert_eq!(f.count(), 1);
}

#[tokio::test]
async fn embedded_billing_error_keeps_the_outcome_unknown_without_replay() {
    let f = Fixture::new(Reply::EmbeddedError, false).await;
    f.open();
    let a = admission("a");
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::OutcomeUnknown(
            HostedUnknown::ServiceIssue(HostedServiceIssue::Billing)
        ))
    );
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
    );
    assert_eq!(f.count(), 1);
}

#[tokio::test]
async fn ambiguous_throttles_keep_the_provider_wait_without_replay_or_a_hard_limit() {
    for code in ["future_quota_hint", "server_is_overloaded"] {
        let f = Fixture::new(Reply::Throttled(code), false).await;
        f.open();
        let a = admission("a");
        assert_eq!(f.run(&a).await, Err(HostedExecutionError::Cooldown(17_000)));
        assert_eq!(
            f.run(&a).await,
            Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
        );
        assert_eq!(f.count(), 1);
    }
}

#[tokio::test]
async fn pre_execution_refusal_does_not_authorize_another_attempt() {
    let f = Fixture::new(Reply::Rejected, false).await;
    f.open();
    let a = admission("a");
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::ProviderLimit {
            issue: HostedServiceIssue::Quota,
            retry_ms: None,
        })
    );
    let mut next = a.clone();
    next.attempt_id.push_str("-2");
    assert_eq!(
        f.run(&next).await,
        Err(HostedExecutionError::Claim(ClaimError::Denied))
    );
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
    );
    assert_eq!(f.count(), 1);
}

#[tokio::test]
async fn cancelling_a_queue_entry_or_unacknowledged_claim_does_not_send() {
    let f = Fixture::new(Reply::Ok, false).await;
    let (a, b) = (admission("a"), admission("b"));
    {
        let first = f.run(&a);
        tokio::pin!(first);
        tokio::select! { biased; _ = &mut first => panic!("unacknowledged"), () = reached(&f.host.entered) => {} }
        {
            let mut queued = Box::pin(f.run(&b));
            assert!(futures_util::poll!(&mut queued).is_pending());
        }
        assert_eq!(f.host.claims.load(SeqCst), 1);
    }
    f.open();
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
    );
    assert_eq!(f.count(), 0);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), f.run(&b))
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(f.count(), 1);
}

#[tokio::test]
async fn an_unavailable_assigned_proxy_never_falls_back_to_the_working_direct_route() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let proxy = Router::new().fallback(move || {
        counted.fetch_add(1, SeqCst);
        async { StatusCode::BAD_GATEWAY }
    });
    let task = tokio::spawn(async move { axum::serve(listener, proxy).await.unwrap() });
    let f = Fixture::with_proxy(Reply::Ok, false, Some(url)).await;
    f.open();
    let a = admission("a");
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::UpstreamStatus(502))
    );
    assert_eq!(
        f.run(&a).await,
        Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
    );
    assert_eq!((calls.load(SeqCst), f.count()), (1, 0));
    task.abort();
}

#[tokio::test]
async fn wrong_model_and_nonterminal_success_are_uncertain_not_retryable() {
    for reply in [Reply::WrongModel, Reply::NotTerminal] {
        let f = Fixture::new(reply, false).await;
        f.open();
        let a = admission("a");
        assert_eq!(
            f.run(&a).await,
            Err(HostedExecutionError::OutcomeUnknown(
                HostedUnknown::InvalidResponse
            ))
        );
        assert_eq!(
            f.run(&a).await,
            Err(HostedExecutionError::Claim(ClaimError::AlreadyClaimed))
        );
        assert_eq!(f.count(), 1);
    }
}
