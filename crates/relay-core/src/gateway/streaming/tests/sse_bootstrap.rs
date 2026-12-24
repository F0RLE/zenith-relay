use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn response_from_sse_event(
    event: String,
) -> (reqwest::Response, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        event.len(),
        event
    );
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 1024];
        let _ = socket.read(&mut request).await;
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let upstream = reqwest::get(format!("http://{address}/stream"))
        .await
        .unwrap();
    (upstream, server)
}

#[test]
fn streaming_terminal_errors_keep_the_canonical_category() {
    let terminal = parse_sse_event(
        br#"data: {"type":"response.failed","response":{"error":{"type":"usage_limit_reached","resets_in_seconds":7}}}

"#,
    );
    assert_eq!(terminal.error_category, Some("upstream_quota_exhausted"));
    assert_eq!(terminal.error_status, Some(StatusCode::TOO_MANY_REQUESTS));
    let clock = terminal
        .cooldown_hint
        .retry_clock_for_account(true)
        .unwrap();
    assert_eq!(clock.not_before_ms - clock.observed_at_ms.unwrap(), 7_000);
    assert!(terminal.cooldown_hint.global);
}

#[tokio::test]
async fn codex_control_metadata_without_a_terminal_never_commits_a_successful_stream() {
    for frames in [
        "data: {\"type\":\"codex.rate_limits\",\"rate_limits\":{}}\n\n".to_owned(),
        "data: {\"type\":\"codex.rate_limits\",\"rate_limits\":{}}\n\ndata: {\"type\":\"codex.response.metadata\",\"response_id\":\"resp_synthetic\"}\n\n".to_owned(),
    ] {
        let (upstream, server) = response_from_sse_event(frames.clone()).await;
        let failure = bootstrap_stream(upstream, None).await.err().unwrap();
        server.await.unwrap();
        assert_eq!(failure.failure.status, StatusCode::BAD_GATEWAY);
        assert_eq!(failure.failure.category, error_codes::STREAM_INCOMPLETE);
        assert_eq!(failure.partial_body, frames.as_bytes());
    }
}

#[tokio::test]
async fn bootstrap_preserves_a_json_refusal_instead_of_hiding_it_as_incomplete() {
    let (upstream, server) = response_from_sse_event(
        json!({"error": {
            "code": "subscription_sharing_user_not_eligible",
            "type": "permission_error",
            "message": "Synthetic plan permission denied",
            "param": "model"
        }})
        .to_string(),
    )
    .await;
    let failure = bootstrap_stream(upstream, None).await.err().unwrap();
    server.await.unwrap();
    assert_eq!(failure.failure.status, StatusCode::FORBIDDEN);
    assert_eq!(
        failure.failure.execution,
        crate::scheduler::rotation::ExecutionObservation::unknown()
    );
    let error = failure.upstream_error.unwrap();
    assert_eq!(error.http_status, Some(200));
    assert_eq!(
        error.code.as_deref(),
        Some("subscription_sharing_user_not_eligible")
    );
    assert_eq!(error.parameter.as_deref(), Some("model"));
    assert_eq!(failure.preserved.unwrap().status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn json_bootstrap_uses_its_own_event_type_and_keeps_header_ids_in_diagnostics() {
    use reqwest::ResponseBuilderExt;

    const REQUEST_ID: &str = "req_synthetic_header";
    for (field, category) in [
        ("event_type", error_codes::STREAM_INCOMPLETE),
        ("type", error_codes::UPSTREAM_SESSION_BUDGET_EXCEEDED),
    ] {
        let mut payload = json!({"code":"budget_reached","message":"Synthetic session budget"});
        payload[field] = json!("error");
        let upstream = axum::http::Response::builder()
            .header("content-type", "text/event-stream")
            .header("x-request-id", REQUEST_ID)
            .url("http://127.0.0.1/v1/responses".parse().unwrap())
            .body(reqwest::Body::from(payload.to_string()))
            .unwrap()
            .into();
        let failure = bootstrap_stream(upstream, None).await.err().unwrap();
        assert_eq!(failure.failure.category, category);
        if field == "type" {
            assert_eq!(failure.failure.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                failure.failure.execution,
                crate::scheduler::rotation::ExecutionObservation::unknown()
            );
            let details = failure.upstream_error.unwrap();
            assert_eq!(details.http_status, Some(200));
            assert_eq!(details.request_id.as_deref(), Some(REQUEST_ID));
            assert_eq!(
                failure.preserved.unwrap().message,
                "Synthetic session budget"
            );
        } else {
            assert!(failure.preserved.is_none());
        }
    }
}

#[tokio::test]
async fn bootstrap_eof_diagnostics_never_persist_unframed_provider_content() {
    for body in [
        "",
        "<html>synthetic-private-content</html>",
        "data: synthetic-private-content",
    ] {
        let (upstream, server) = response_from_sse_event(body.into()).await;
        let failure = bootstrap_stream(upstream, None).await.err().unwrap();
        server.await.unwrap();
        assert_eq!(failure.failure.category, error_codes::STREAM_INCOMPLETE);
        let details = failure.upstream_error.unwrap();
        assert_eq!(details.error_type.as_deref(), Some("relay_stream_eof"));
        assert!(
            details
                .message
                .as_ref()
                .unwrap()
                .contains("content_type=sse")
        );
        assert!(
            !serde_json::to_string(&details)
                .unwrap()
                .contains("synthetic-private")
        );
    }
}

#[tokio::test]
async fn siwc_websocket_bootstrap_keeps_transport_cause_without_authorizing_retry() {
    use crate::usage::WebsocketStreamFailure;
    use reqwest::ResponseBuilderExt;

    const PROGRESS: &[u8] = b"data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"synthetic-private-id\",\"usage\":{\"output_tokens\":1}}}\n\n";
    for cause in [
        WebsocketStreamFailure::CloseBeforeTerminal,
        WebsocketStreamFailure::EofBeforeTerminal,
        WebsocketStreamFailure::ReadFailed,
        WebsocketStreamFailure::HeartbeatTimeout,
        WebsocketStreamFailure::InvalidEventJson,
        WebsocketStreamFailure::ResponseIdChanged,
    ] {
        let upstream = axum::http::Response::builder()
            .header("content-type", "text/event-stream")
            .url("http://127.0.0.1/v1/responses".parse().unwrap())
            .body(reqwest::Body::wrap_stream(stream::iter([
                Ok(Bytes::from_static(PROGRESS)),
                Err(cause),
            ])))
            .unwrap()
            .into();
        let failure = bootstrap_stream(upstream, None).await.err().unwrap();
        assert_eq!(
            failure.failure.execution.certainty,
            crate::scheduler::rotation::ExecutionCertainty::Unknown
        );
        assert_eq!(failure.partial_body, PROGRESS);
        let details = failure.upstream_error.unwrap();
        assert_eq!(details.websocket_stream_failure, Some(cause));
        let message = details.message.unwrap();
        assert!(message.ends_with(&format!("siwc={cause}")), "{message}");
        assert_eq!(
            message.contains("timeout=true"),
            cause == WebsocketStreamFailure::HeartbeatTimeout
        );
        assert!(!message.contains("synthetic-private"));
    }
}

#[tokio::test]
async fn observed_socket_details_survive_storage_without_granting_replay() {
    use crate::usage::{UpstreamErrorDetails, WebsocketStreamDetail, WebsocketStreamFailure};
    use reqwest::ResponseBuilderExt;

    for detail in [
        WebsocketStreamDetail::ReadReset,
        WebsocketStreamDetail::ReadTimeout,
        WebsocketStreamDetail::close(1012),
        WebsocketStreamDetail::close(4123),
    ] {
        let interrupted = stream::iter([Err::<Bytes, _>(detail)]);
        let upstream = axum::http::Response::builder()
            .header("content-type", "text/event-stream")
            .url("http://127.0.0.1/v1/responses".parse().unwrap())
            .body(reqwest::Body::wrap_stream(interrupted))
            .unwrap()
            .into();
        let failure = bootstrap_stream(upstream, None).await.err().unwrap();
        let public = failure.failure.message;
        assert!(!public.contains("timeout="));
        assert!(!public.contains("4123"));
        assert_eq!(
            public.contains("restart"),
            detail == WebsocketStreamDetail::CloseRestart
        );
        assert_eq!(
            public.contains("timed out"),
            detail == WebsocketStreamDetail::ReadTimeout
        );
        assert_eq!(
            failure.failure.execution.certainty,
            crate::scheduler::rotation::ExecutionCertainty::Unknown
        );
        let error = failure.upstream_error.unwrap().sanitized();
        let mut stored = serde_json::to_value(&error).unwrap();
        assert!(!stored.to_string().contains("4123"));
        assert_eq!(error.websocket_stream_failure, Some(detail.failure()));
        assert_eq!(error.websocket_stream_detail, Some(detail));
        assert_eq!(UpstreamErrorDetails::from(stored.clone()), error);
        let foreign = UpstreamErrorDetails::from_value(None, &stored);
        assert_eq!(foreign.websocket_stream_detail, None);
        stored["websocketStreamFailure"] = json!(WebsocketStreamFailure::InvalidEventJson);
        assert_eq!(
            UpstreamErrorDetails::from(stored).websocket_stream_detail,
            None
        );
    }
}

#[tokio::test]
async fn observed_bootstrap_keeps_body_json_and_output_boundaries_distinct() {
    for (body, parsed, output, success) in [
        (": heartbeat\n\n", false, false, false),
        ("data: invalid\n\n", false, false, false),
        (
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"synthetic\"}}\n\n",
            true,
            false,
            false,
        ),
        (
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}\n\n",
            true,
            true,
            true,
        ),
        (
            concat!(
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"synthetic\",",
                "\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",",
                "\"content\":[{\"type\":\"output_text\",\"text\":\"synthetic\"}]}]}}\n\n"
            ),
            true,
            false,
            true,
        ),
        (
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"invalid_request\"}}}\n\n",
            true,
            false,
            false,
        ),
    ] {
        let (upstream, server) = response_from_sse_event(body.into()).await;
        let mut transport: crate::usage::TransportDiagnostics = serde_json::from_value(json!({
            "upstream":"http", "mode":"native"
        }))
        .unwrap();
        let started = Instant::now() - std::time::Duration::from_millis(10);
        let result = super::super::bootstrap::bootstrap_observed_stream(
            upstream,
            None,
            false,
            4096,
            false,
            Some(
                super::super::bootstrap::StreamBootstrapObservation::Transport {
                    started,
                    transport: Some(&mut transport),
                    native_interactions: false,
                },
            ),
            None,
        )
        .await;
        server.await.unwrap();
        assert_eq!(result.is_ok(), success, "{body}");
        let timing = transport.stream_response.unwrap();
        assert!(timing.decoded_body_first_ms.is_some());
        assert_eq!(timing.sse_json_first_ms.is_some(), parsed, "{body}");
        assert_eq!(timing.upstream_output_first_ms.is_some(), output, "{body}");
        if let Some(json) = timing.sse_json_first_ms {
            assert!(json >= timing.decoded_body_first_ms.unwrap());
        }
        if let Some(output) = timing.upstream_output_first_ms {
            assert!(output >= timing.sse_json_first_ms.unwrap());
        }
        assert!(transport.client_first_output_ms.is_none());
    }
}

#[tokio::test]
async fn only_an_explicit_prewarm_accepts_an_empty_successful_terminal() {
    for prewarm in [false, true] {
        for (terminal_type, response, valid) in [
            (
                "response.completed",
                json!({"id":"resp_warmup","status":"completed","output":[],
                    "usage":{"input_tokens":24,"output_tokens":0}}),
                prewarm,
            ),
            (
                "response.failed",
                json!({"id":"resp_warmup","status":"failed","error":{
                    "code":"invalid_request_error","message":"Synthetic failure"}}),
                false,
            ),
        ] {
            let event = format!(
                "data: {}\n\n",
                json!({"type":terminal_type,"response":response})
            );
            let (upstream, server) = response_from_sse_event(event).await;
            let result = super::super::bootstrap::bootstrap_stream_impl(
                upstream, None, false, 4096, prewarm,
            )
            .await;
            server.await.unwrap();
            assert_eq!(
                result.is_ok(),
                valid,
                "prewarm={prewarm}, type={terminal_type}"
            );
        }
    }
}

#[tokio::test]
async fn bootstrap_bounds_unfinished_events_and_setup_only_prefixes_without_retry() {
    let limit = 1024;
    for data in [
        "data: ".to_string() + &"x".repeat(limit),
        ": ping\n\n".repeat(limit),
    ] {
        let (upstream, server) = response_from_sse_event(data).await;
        let failure =
            super::super::bootstrap::bootstrap_stream_impl(upstream, None, false, limit, false)
                .await
                .err()
                .expect("setup buffer must be bounded");
        server.await.unwrap();
        assert_eq!(
            failure.failure.category,
            error_codes::STREAM_EVENT_TOO_LARGE
        );
        assert_eq!(failure.partial_body.len(), limit);
        assert_eq!(
            failure.failure.execution.certainty,
            crate::scheduler::rotation::ExecutionCertainty::Unknown
        );
    }
}

#[tokio::test]
async fn bootstrap_preserves_coalesced_bytes_beyond_the_prefix_budget() {
    let first = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}\n\n";
    let input = first.repeat(10);
    let (upstream, server) = response_from_sse_event(input.clone()).await;
    let result = super::super::bootstrap::bootstrap_stream_impl(
        upstream,
        None,
        false,
        first.len() + 5,
        false,
    )
    .await;
    server.await.unwrap();
    let (_, prefix, mut rest) = result.ok().expect("output within budget must stream");
    let mut forwarded = prefix.to_vec();
    while let Some(bytes) = rest.next().await {
        forwarded.extend_from_slice(&bytes.unwrap());
    }
    assert_eq!(forwarded, input.as_bytes());
}

#[test]
fn generic_gateway_rejection_sse_keeps_request_category_and_provider_details() {
    let terminal = parse_sse_event(
        br#"event: error
data: {"type":"error","error":{"type":"invalid_request_error","code":"invalid_request","message":"Zenith AI request is invalid. Check the model, messages, tools, and parameters."}}

"#,
    );

    assert_eq!(terminal.error_category, Some("upstream_invalid_request"));
    assert_eq!(terminal.error_status, Some(StatusCode::BAD_REQUEST));
    let upstream = terminal.upstream_error.unwrap();
    assert_eq!(upstream.code.as_deref(), Some("invalid_request"));
    assert_eq!(
        upstream.error_type.as_deref(),
        Some("invalid_request_error")
    );
    assert_eq!(upstream.http_status, None);
}

#[tokio::test]
async fn stream_readers_agree_on_execution_evidence_from_usage() {
    use crate::scheduler::rotation::ExecutionCertainty::{Accepted, NotSent};

    for (usage, expected) in [
        (json!({"input_tokens": 7, "output_tokens": 0}), NotSent),
        (json!({"output_tokens": 7}), Accepted),
        (
            json!({"output_tokens": 0, "output_tokens_details": {"reasoning_tokens": 7}}),
            Accepted,
        ),
        (json!({"completion_tokens": 7}), Accepted),
        (
            json!({"completion_tokens_details": {"reasoning_tokens": 7}}),
            Accepted,
        ),
    ] {
        for terminal_usage in [false, true] {
            let mut terminal = serde_json::json!({"type":"response.failed","response":{
                "status":"failed","output":[],
                "error":{"code":"model_capacity_exhausted","message":"Synthetic capacity refusal"}
            }});
            let mut events = String::new();
            if terminal_usage {
                terminal["response"]["usage"] = usage.clone();
            } else {
                let progress =
                    serde_json::json!({"type":"response.in_progress","response":{"usage":usage}});
                events.push_str(&format!("data: {progress}\n\n"));
            }
            events.push_str(&format!("data: {terminal}\n\n"));
            let failure_end = events.len();
            events.push_str(
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"output_tokens\":99}}}\n\n",
            );
            let (upstream, server) = response_from_sse_event(events.clone()).await;
            let streamed = bootstrap_stream(upstream, None).await.err().unwrap();
            server.await.unwrap();
            let buffered = crate::gateway::response::completed_upstream_response(
                events.as_bytes(),
                true,
                None,
            )
            .unwrap_err();
            for rejection in [&streamed, &buffered] {
                assert_eq!(
                    rejection.failure.category,
                    error_codes::UPSTREAM_MODEL_CAPACITY
                );
                assert_eq!(rejection.failure.status, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(rejection.failure.execution.certainty, expected);
            }
            assert_eq!(streamed.preserved, buffered.preserved);
            assert_eq!(streamed.upstream_error, buffered.upstream_error);
            assert_eq!(streamed.partial_body, events.as_bytes()[..failure_end]);
        }
    }
}

#[tokio::test]
async fn bootstrap_rejects_empty_incomplete_without_authorizing_replay() {
    let event = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\"}}\n\n",
        "data: {\"type\":\"response.incomplete\",\"response\":{\"status\":\"incomplete\",\"output\":[],\"usage\":{\"output_tokens\":0}}}\n\n"
    );
    let (upstream, server) = response_from_sse_event(event.into()).await;
    let failure = bootstrap_stream(upstream, None)
        .await
        .err()
        .expect("empty incomplete stream must not commit client output");
    server.await.unwrap();

    assert_eq!(failure.failure.category, "response_incomplete");
    assert_eq!(failure.failure.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        failure.failure.execution.certainty,
        crate::scheduler::rotation::ExecutionCertainty::Unknown
    );
}

#[tokio::test]
async fn bootstrap_does_not_commit_an_opaque_compaction_before_disconnect() {
    let event = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\"}}\n\n",
        "event: response.output_item.done\n",
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"opaque\"}}\n\n"
    );
    let (upstream, server) = response_from_sse_event(event.into()).await;
    let failure = bootstrap_stream(upstream, None)
        .await
        .err()
        .expect("compaction alone must remain retryable");
    server.await.unwrap();

    assert_eq!(failure.failure.category, "stream_incomplete");
    assert_eq!(failure.failure.status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn bootstrap_preserves_empty_known_incomplete_terminal_and_usage() {
    for reason in ["max_output_tokens", "content_filter"] {
        let payload = serde_json::json!({"type":"response.incomplete","response":{
            "status":"incomplete","output":[],"incomplete_details":{"reason":reason},
            "usage":{"input_tokens":23,"output_tokens":0,"total_tokens":23}
        }});
        let (upstream, server) = response_from_sse_event(format!("data: {payload}\n\n")).await;
        let (headers, buffered, _) = bootstrap_stream(upstream, None)
            .await
            .unwrap_or_else(|_| panic!("a valid incomplete terminal is not a transport failure"));
        server.await.unwrap();
        assert!(headers.get("content-type").is_some());
        let event = parse_sse_event(&buffered);
        assert_eq!(event.outcome, Some(TerminalOutcome::Incomplete));
        assert_eq!(event.error_category, Some("response_incomplete"));
        let preserved: serde_json::Value = serde_json::from_slice(
            buffered
                .strip_prefix(b"data: ")
                .unwrap()
                .strip_suffix(b"\n\n")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preserved["response"]["usage"]["input_tokens"], 23);
        assert_eq!(
            preserved["response"]["incomplete_details"]["reason"],
            reason
        );
    }
}

#[tokio::test]
async fn large_valid_bootstrap_event_is_not_rejected_at_the_old_limit() {
    let delta = "a".repeat(300 * 1024);
    let event =
        format!("data: {{\"type\":\"response.output_text.delta\",\"delta\":\"{delta}\"}}\n\n");
    let (upstream, server) = response_from_sse_event(event).await;
    let result = bootstrap_stream(upstream, None).await;
    server.await.unwrap();
    assert!(
        result.is_ok(),
        "valid large Responses event should bootstrap"
    );
    let (_, buffered, _) = if let Ok(value) = result {
        value
    } else {
        return;
    };
    assert!(buffered.len() > 256 * 1024);
    assert!(buffered.starts_with(b"data: {\"type\":\"response.output_text.delta\""));
}

#[tokio::test]
async fn heartbeat_never_splits_an_unfinished_sse_frame() {
    for (native_gemini, frame) in [
        (
            false,
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}\r\n\r\n".as_slice(),
        ),
        (
            true,
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"synthetic\"}]}}]}\r\n\r\n".as_slice(),
        ),
    ] {
        for split in 1..frame.len() {
            let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
            let input = stream::unfold(receiver, |mut receiver| async move {
                receiver.recv().await.map(|chunk| (chunk, receiver))
            });
            let mut stream = usage_stream_with_events(input, Arc::default());
            stream.native_gemini = native_gemini;
            sender
                .send(Ok(Bytes::copy_from_slice(&frame[..split])))
                .unwrap();
            let first = stream.next().await.unwrap().unwrap();
            stream
                .heartbeat
                .as_mut()
                .reset(TokioInstant::now() - Duration::from_secs(1));
            let pending = futures_util::future::poll_fn(|context| {
                Poll::Ready(Pin::new(&mut stream).poll_next(context))
            })
            .await;
            if split == frame.len() - 1 {
                // CR already completes the blank line; its optional LF
                // can arrive after a heartbeat without changing the data.
                assert_eq!(
                    pending,
                    Poll::Ready(Some(Ok(Bytes::from_static(SSE_HEARTBEAT))))
                );
                assert!(parse_sse_event(&frame[..split]).valid);
            } else {
                assert!(pending.is_pending(), "heartbeat inserted at byte {split}");
            }
            sender
                .send(Ok(Bytes::copy_from_slice(&frame[split..])))
                .unwrap();
            let last = stream.next().await.unwrap().unwrap();
            assert_eq!([first.as_ref(), last.as_ref()].concat(), frame);
            stream
                .heartbeat
                .as_mut()
                .reset(TokioInstant::now() - Duration::from_secs(1));
            assert_eq!(stream.next().await.unwrap().unwrap(), SSE_HEARTBEAT);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn quiet_stream_keeps_sending_heartbeats_until_provider_completion() {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let input = stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|chunk| (chunk, receiver))
    });
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut stream = usage_stream_with_events(input, events.clone());
    let first = Bytes::from_static(
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}\n\n",
    );
    sender.send(Ok(first.clone())).unwrap();
    assert_eq!(stream.next().await.unwrap().unwrap(), first);

    for _ in 0..3 {
        tokio::time::advance(Duration::from_secs(20 * 60)).await;
        assert_eq!(stream.next().await.unwrap().unwrap(), SSE_HEARTBEAT);
        assert!(events.lock().unwrap().is_empty());
        assert!(!stream.terminated);
    }

    let completed = Bytes::from_static(
        b"data: {\"type\":\"response.completed\",\"response\":{\"id\":\"slow-response\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"synthetic\"}]}],\"usage\":{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3}}}\n\n",
    );
    sender.send(Ok(completed.clone())).unwrap();
    assert_eq!(stream.next().await.unwrap().unwrap(), completed);
    assert!(stream.next().await.is_none());
    drop(stream);
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(events[0].success);
    assert_eq!(events[0].total_tokens, Some(3));
    assert_eq!(events[0].cached_input_tokens, None);
}

#[tokio::test]
async fn bootstrap_rejects_a_degraded_served_model_before_output_is_committed() {
    let event = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\",\"model\":\"gpt-6-astra-degrade2-luna\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hidden\"}\n\n"
    );
    let (upstream, server) = response_from_sse_event(event.into()).await;
    let failure = bootstrap_stream(upstream, Some("gpt-6-astra"))
        .await
        .err()
        .expect("degraded model must not commit client output");
    server.await.unwrap();

    assert_eq!(failure.failure.category, "upstream_route_degraded");
    assert_eq!(failure.failure.status, StatusCode::NOT_FOUND);
    assert_eq!(
        failure.failure.execution.certainty,
        crate::scheduler::rotation::ExecutionCertainty::NotSent
    );
}

#[tokio::test]
async fn bootstrap_forwards_a_degraded_model_when_blocking_is_off() {
    let event = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\",\"model\":\"gpt-6-astra-degrade2-luna\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"visible\"}\n\n"
    );
    let (upstream, server) = response_from_sse_event(event.into()).await;
    let opened = bootstrap_stream(upstream, None).await;
    server.await.unwrap();
    let (_, buffered, _) = match opened {
        Ok(opened) => opened,
        Err(failure) => panic!(
            "blocking off keeps the upstream stream, got {}",
            failure.failure.category
        ),
    };
    assert!(buffered.windows(7).any(|window| window == b"visible"));
}

#[tokio::test]
async fn bootstrap_accepts_the_requested_model_name() {
    let event = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\",\"model\":\"gpt-6-astra\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n"
    );
    let (upstream, server) = response_from_sse_event(event.into()).await;
    let result = bootstrap_stream(upstream, Some("gpt-6-astra")).await;
    server.await.unwrap();
    assert!(result.is_ok(), "a normal served model is not a downgrade");
}

#[tokio::test]
async fn bootstrap_checks_model_identity_before_the_first_output() {
    for (served, expected, rejected) in [
        ("gpt-5.6-luna", Some("gpt-6-astra"), true),
        ("gpt-6-astra-2026-09-04", Some("gpt-6-astra"), false),
        ("", Some("gpt-6-astra"), false),
        ("gpt-5.6-luna", None, false),
    ] {
        let event = format!(
            "data: {{\"type\":\"response.created\",\"response\":{{\"model\":\"{served}\"}}}}\n\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}}\n\n"
        );
        let (upstream, server) = response_from_sse_event(event).await;
        let result = bootstrap_stream(upstream, expected).await;
        server.await.unwrap();
        if rejected {
            let failure = result.err().expect("model substitution must be rejected");
            assert_eq!(failure.failure.category, "upstream_route_degraded");
            assert_eq!(
                failure.failure.execution.certainty,
                crate::scheduler::rotation::ExecutionCertainty::NotSent
            );
        } else {
            assert!(result.is_ok(), "served={served}, expected={expected:?}");
        }
    }
}

#[tokio::test]
async fn buffered_basis_points_rejects_created_without_waiting_for_the_body() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 1024];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"type\":\"response.created\",\"response\":{\"model\":\"gpt-5.6-luna\"}}\n\n").await.unwrap();
        let _ = wait.await;
    });
    let upstream = reqwest::get(format!("http://{address}/stream"))
        .await
        .unwrap();
    let mut timing = crate::gateway::response::BufferedResponseTiming::default();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        crate::gateway::response::collect_upstream_response(
            upstream,
            true,
            Some("gpt-6-astra"),
            false,
            Instant::now(),
            &mut timing,
            None,
        ),
    )
    .await;
    let _ = release.send(());
    server.await.unwrap();
    let failure = result
        .expect("must reject before upstream completes")
        .unwrap_err();
    assert_eq!(
        failure.failure.category,
        error_codes::UPSTREAM_ROUTE_DEGRADED
    );
    assert_eq!(
        failure.failure.execution.certainty,
        crate::scheduler::rotation::ExecutionCertainty::NotSent
    );
}

#[tokio::test]
async fn bootstrap_does_not_replay_a_late_model_mismatch_after_generated_output() {
    let event = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"model\":\"gpt-5.6-luna\"}}\n\n"
    );
    let (upstream, server) = response_from_sse_event(event.into()).await;
    let failure = bootstrap_stream(upstream, Some("gpt-6-astra"))
        .await
        .err()
        .unwrap();
    server.await.unwrap();
    assert_eq!(failure.failure.category, "upstream_route_degraded");
    assert_eq!(
        failure.failure.execution.certainty,
        crate::scheduler::rotation::ExecutionCertainty::Accepted
    );
}

#[tokio::test]
async fn messages_server_fallback_is_executed_not_a_retryable_empty_model_rejection() {
    for payload in [
        serde_json::json!({"type":"content_block_start","index":0,"content_block":{
            "type":"fallback","from":{"model":"claude-requested"},"to":{"model":"claude-serving"}}}),
        serde_json::json!({"type":"message_delta","usage":{"iterations":[
            {"type":"fallback_message","model":"claude-serving"}]}}),
    ] {
        let frame = format!("data: {payload}\n\n");
        let (upstream, server) = response_from_sse_event(frame.clone()).await;
        let failure = bootstrap_stream(upstream, Some("claude-requested"))
            .await
            .err()
            .unwrap();
        server.await.unwrap();
        assert_eq!(
            failure.failure.category,
            error_codes::UPSTREAM_ROUTE_DEGRADED
        );
        assert_eq!(
            failure.failure.execution.certainty,
            crate::scheduler::rotation::ExecutionCertainty::Accepted
        );
        let raw_json = serde_json::to_vec(&payload).unwrap();
        for bytes in [frame.as_bytes(), raw_json.as_slice()] {
            let body = crate::gateway::errors::RejectionBody::new(bytes);
            assert!(crate::gateway::response::has_generation_evidence_body(
                &body
            ));
        }
    }
}
