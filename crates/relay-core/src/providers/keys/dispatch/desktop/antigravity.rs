use super::*;
use axum::http::HeaderMap;
use ring::hmac;

const WIRE: WireApi = WireApi::Gemini;
const OTHER: &str = "other-synthetic-client";
const TOKEN: &str = "c3ludGhldGlj";

fn upstream() -> ProviderSource {
    let route = partner::Provider::Antigravity.route().unwrap();
    source(route.connector, route.base_url, WIRE)
}

fn step(stream: bool, response: &Value) -> auth_fixture::WireStep {
    let route = partner::Provider::Antigravity.route().unwrap();
    let base = url::Url::parse(route.base_url).unwrap();
    let (mime, bytes) = wire_reply(route.connector, WIRE, response, stream);
    (
        request_host(route.connector, &base, WIRE),
        expected_target(route.connector, &base, WIRE, stream),
        200,
        mime,
        bytes,
    )
}

fn headers(session: Option<&'static str>, thread: Option<&'static str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for name in [
        "x-codex-installation-id",
        "x-codex-window-id",
        "x-codex-parent-thread-id",
    ] {
        headers.insert(name, "shared-hint".parse().unwrap());
    }
    for (name, value) in [("x-session-id", session), ("thread-id", thread)] {
        if let Some(value) = value {
            headers.insert(name, value.parse().unwrap());
        }
    }
    headers
}

fn partial() -> Value {
    let mut first = reply(WIRE);
    first["candidates"][0]["finishReason"] = json!("CONTINUATION");
    first["candidates"][0]["continuationToken"] = json!(TOKEN);
    first
}

fn payload(call: &auth_fixture::Request, gzip: bool) -> Value {
    assert_eq!(
        call.headers
            .to_ascii_lowercase()
            .contains("content-encoding: gzip"),
        gzip
    );
    if gzip {
        serde_json::from_reader(flate2::read::GzDecoder::new(call.body.as_slice())).unwrap()
    } else {
        serde_json::from_slice(&call.body).unwrap()
    }
}

#[tokio::test]
async fn antigravity_continuation_is_owner_bound_and_metered_per_rpc() {
    let connector = KeyConnector::Partner(partner::Provider::Antigravity);
    for (stream, gzip) in [(false, false), (true, true), (true, false), (false, true)] {
        let (tls, peer) = auth_fixture::serve_bytes(
            vec![step(stream, &partial()), step(!stream, &reply(WIRE))],
            "",
        )
        .await;
        let mut gateway = desktop_with_keys(
            connector,
            upstream(),
            tls,
            &[("key", LOCAL), ("other", OTHER)],
            None,
        )
        .await;
        let send = |secret: &str, body: &Value, streaming: bool| {
            let path = hosted_text_path(WIRE, MODEL, streaming).unwrap();
            gateway
                .client
                .post(format!("{}{path}", gateway.origin))
                .bearer_auth(secret)
                .headers(headers(Some("rpc-session"), None))
                .json(body)
                .send()
        };
        let prompt = "user input".repeat(if gzip { 700 } else { 1 });
        let mut body = hosted_probe_body(WIRE, MODEL, &prompt, 64, stream);
        let first = send(LOCAL, &body, stream).await.unwrap();
        let status = first.status();
        let text = first.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        assert!(
            text.contains("CONTINUATION") && text.contains(TOKEN),
            "{text}"
        );
        let after_first = gateway.events.lock().unwrap().len();
        body["continuationToken"] = json!(TOKEN);
        body["generationConfig"]["maxOutputTokens"] = json!(32);
        let mut changed = body.clone();
        changed["contents"][0]["parts"][0]["text"] = json!("not the same context");
        for (secret, request) in [(OTHER, &body), (LOCAL, &changed)] {
            let rejected = send(secret, request, !stream).await.unwrap();
            assert!(rejected.status().is_client_error());
            assert!(!rejected.text().await.unwrap().contains(TOKEN));
        }
        let before_next = gateway.events.lock().unwrap().len();
        let next = send(LOCAL, &body, !stream).await.unwrap();
        let status = next.status();
        let text = next.text().await.unwrap();
        assert_eq!(status, 200, "{stream} {gzip}: {text}");
        assert!(text.contains("STOP"), "{text}");
        let sent = peer.await.unwrap();
        gateway.workers.shutdown().await;
        assert_eq!(sent.len(), 2);
        let first = payload(&sent[0], gzip);
        let next = payload(&sent[1], gzip);
        assert_eq!(first["request"]["contents"], body["contents"]);
        assert!(first["request"].get("continuationToken").is_none());
        assert_eq!(next["request"]["contents"], body["contents"]);
        assert_eq!(next["request"]["continuationToken"], TOKEN);
        assert_eq!(first["request"]["sessionId"], next["request"]["sessionId"]);
        let events = gateway.events.lock().unwrap();
        // Local refusals may have their own diagnostics, but no provider usage.
        for event in &events[after_first..before_next] {
            assert!(
                !event.success && event.input_tokens.is_none() && event.output_tokens.is_none()
            );
        }
        // An incomplete HTTP turn can also finalize its logical projection.
        // Like the Desktop ledger, count physical sends, not callbacks.
        let physical =
            |event: &&crate::UsageEvent| event.attempt > 0 && !event.is_request_completion();
        let sends: Vec<_> = events.iter().filter(physical).collect();
        assert_eq!(sends.len(), sent.len(), "{stream} {gzip}");
        assert_eq!(events[..after_first].iter().filter(physical).count(), 1);
        assert_eq!(events[before_next..].iter().filter(physical).count(), 1);
        assert_ne!(sends[0].request_id, sends[1].request_id);
        for event in sends {
            assert_eq!(event.source_id, "source");
            assert_eq!(event.attempt, 1);
            assert_eq!(event.input_tokens, Some(8));
            assert_eq!(event.cached_input_tokens, Some(2));
            assert_eq!(event.output_tokens, Some(1));
        }
    }
}

#[tokio::test]
async fn antigravity_truncated_stream_cannot_commit_a_continuation() {
    let mut broken = step(true, &partial());
    broken.4.extend_from_slice(b"data: {\"response\":");
    let (tls, peer) = auth_fixture::serve_bytes(vec![broken], "").await;
    let mut gateway = desktop(
        KeyConnector::Partner(partner::Provider::Antigravity),
        upstream(),
        tls,
    )
    .await;
    let path = hosted_text_path(WIRE, MODEL, true).unwrap();
    let mut body = hosted_probe_body(WIRE, MODEL, "test", 64, true);
    let send = |request: &Value| {
        gateway
            .client
            .post(format!("{}{path}", gateway.origin))
            .bearer_auth(LOCAL)
            .json(request)
            .send()
    };
    if let Ok(response) = send(&body).await {
        let _ = response.bytes().await;
    }
    assert_eq!(peer.await.unwrap().len(), 1);
    body["continuationToken"] = json!(TOKEN);
    let denied = send(&body).await.unwrap();
    assert!(denied.status().is_client_error(), "{}", denied.status());
    assert_eq!(
        gateway
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.source_id == "source")
            .count(),
        1
    );
    gateway.workers.shutdown().await;
}

#[tokio::test]
async fn antigravity_dialogs_follow_admitted_sessions_not_installations_or_parent_affinity() {
    let session = Some("synthetic-session");
    let child = Some("child-one");
    let cases = [
        (LOCAL, session, child),
        (LOCAL, session, child),
        (LOCAL, session, None),
        (LOCAL, session, Some("child-two")),
        (LOCAL, Some("another-session"), child),
        (OTHER, session, child),
        (LOCAL, None, None),
        (LOCAL, None, None),
    ];
    for hosted in [false, true] {
        let steps = cases.iter().map(|_| step(false, &reply(WIRE))).collect();
        let (tls, peer) = auth_fixture::serve_bytes(steps, "").await;
        let path = hosted_text_path(WIRE, MODEL, false).unwrap();
        let uri = path.parse().unwrap();
        let mut gateway = if hosted {
            None
        } else {
            Some(
                desktop_with_keys(
                    KeyConnector::Partner(partner::Provider::Antigravity),
                    upstream(),
                    tls.clone(),
                    &[("key", LOCAL), ("other", OTHER)],
                    None,
                )
                .await,
            )
        };
        let mut seals = Vec::new();
        for (index, (secret, session, thread)) in cases.into_iter().enumerate() {
            let text = if index == 1 { "next" } else { "first" };
            let body = hosted_probe_body(WIRE, MODEL, text, 64, false);
            let headers = headers(session, thread);
            if let Some(gateway) = &gateway {
                let response = gateway
                    .client
                    .post(format!("{}{path}", gateway.origin))
                    .bearer_auth(secret)
                    .headers(headers)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                response.bytes().await.unwrap();
            } else {
                let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
                let parsed = HostedTextRequest::parse_http(
                    &uri,
                    &serde_json::to_vec(&body).unwrap(),
                    &key,
                    &headers,
                )
                .unwrap();
                let bytes = std::str::from_utf8(parsed.body()).unwrap();
                let (mut attempt, mut request, authority) =
                    admitted(WIRE, false, &index.to_string(), bytes);
                if secret == OTHER {
                    attempt.key_id = "other".into();
                }
                attempt.body_binding = parsed.body_binding();
                seals.push(attempt.body_binding.commitment(&key).as_ref().to_vec());
                // The worker may not substitute a different session at send time.
                request.headers_mut().insert(
                    "x-session-id",
                    format!("untrusted-{index}").parse().unwrap(),
                );
                HostedTextRuntime::new(upstream(), tls.clone())
                    .unwrap()
                    .execute(&attempt, request, &authority)
                    .await
                    .unwrap();
            }
        }
        if let Some(gateway) = &mut gateway {
            gateway.workers.shutdown().await;
        } else {
            assert_ne!(seals[0], seals[2]);
            assert_ne!(seals[0], seals[3]);
            assert_eq!(seals[6], seals[7]);
        }
        let sent = peer.await.unwrap();
        assert_eq!(sent.len(), cases.len());
        let mut ids = Vec::new();
        for call in sent {
            assert!(!call.headers.contains("synthetic-session"));
            let payload: Value = serde_json::from_slice(&call.body).unwrap();
            assert!(!payload.to_string().contains("shared-hint"));
            let request = &payload["request"];
            let labels = &request["labels"];
            assert_eq!(labels["root_cascade_id"], labels["cascade_id"]);
            ids.push([
                labels["cascade_id"].as_str().unwrap().to_owned(),
                labels["trajectory_id"].as_str().unwrap().to_owned(),
                request["sessionId"].as_str().unwrap().to_owned(),
            ]);
        }
        assert_eq!(ids[0], ids[1], "hosted={hosted}");
        for field in 0..3 {
            let distinct: std::collections::HashSet<_> =
                ids.iter().map(|row| &row[field]).collect();
            assert_eq!(distinct.len(), cases.len() - 1, "hosted={hosted}");
        }
    }
}
