use crate::{Error, Result};
use futures_util::{StreamExt, future::BoxFuture};
use std::time::Duration;

mod headers;
pub(crate) mod websocket;

/// One HTTP exchange on an installation-approved path. The host owns the
/// connection, not admission, retries, redirects or terminal interpretation.
pub trait HostedTransport: Send + Sync {
    fn exchange(
        &self,
        request: reqwest::Request,
    ) -> BoxFuture<'_, std::io::Result<reqwest::Response>>;
}

#[cfg(test)]
pub(crate) use headers::parse_bearer;
pub use headers::{InferenceKeyHeaders, single_header};
pub(crate) use headers::{
    content_media_type, has_event_stream_content_type, has_identity_content_encoding,
    is_connection_header, is_credential_header, is_event_stream_media_type, media_type,
    retry_after_ms,
};

#[cfg(test)]
mod header_tests;
#[cfg(test)]
mod limited_body_tests;

/// A missing, slow or ambiguous error body must not hide an observed HTTP status.
pub(crate) async fn read_error_body(reply: reqwest::Response) -> Option<serde_json::Value> {
    let bytes = tokio::time::timeout(
        Duration::from_millis(500),
        collect_limited(reply, 16 * 1024),
    )
    .await
    .ok()?
    .ok()?;
    crate::strict_json::parse_slice(&bytes).ok()
}

/// Optional native HTTP deadline from connect through response headers.
pub(crate) fn http_headers_timeout(image_generation: bool) -> Option<Duration> {
    let general = parse_http_headers_timeout(
        std::env::var("ZENITH_RELAY_HTTP_HEADERS_TIMEOUT_SECONDS")
            .ok()
            .as_deref(),
    );
    if !image_generation || general.is_none() {
        return general;
    }
    image_headers_timeout(
        general,
        std::env::var("ZENITH_RELAY_IMAGE_HEADERS_TIMEOUT_SECONDS")
            .ok()
            .as_deref(),
    )
}

fn image_headers_timeout(general: Option<Duration>, image: Option<&str>) -> Option<Duration> {
    general.map(|general| {
        parse_http_headers_timeout(image).map_or(general, |image| image.max(general))
    })
}

/// Classify the prepared upstream tool contract, never model names or user text.
pub(crate) fn permits_image_generation(request: &serde_json::Value) -> bool {
    let image_tool = |tool: &serde_json::Value| {
        tool.get("type").and_then(serde_json::Value::as_str) == Some("image_generation")
    };
    if !request
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tools| tools.iter().any(image_tool))
    {
        return false;
    }
    match request.get("tool_choice") {
        Some(serde_json::Value::String(choice)) => choice == "auto" || choice == "required",
        Some(serde_json::Value::Object(choice)) => {
            match choice.get("type").and_then(serde_json::Value::as_str) {
                Some("image_generation") => true,
                Some("allowed_tools") => choice
                    .get("tools")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|tools| tools.iter().any(image_tool)),
                _ => false,
            }
        }
        None => true,
        _ => false,
    }
}

fn parse_http_headers_timeout(value: Option<&str>) -> Option<Duration> {
    value?
        .parse::<u64>()
        .ok()
        .filter(|seconds| (1..=1800).contains(seconds))
        .map(Duration::from_secs)
}

#[cfg(test)]
pub(crate) async fn execute_with_headers_deadline(
    client: &reqwest::Client,
    request: reqwest::Request,
    deadline: tokio::time::Instant,
) -> std::result::Result<reqwest::Response, crate::runtime::AuthorizedRequestError> {
    if deadline <= tokio::time::Instant::now() {
        return Err(crate::runtime::AuthorizedRequestError::HeadersTimeout);
    }
    tokio::time::timeout_at(deadline, client.execute(request))
        .await
        .map_err(|_| crate::runtime::AuthorizedRequestError::HeadersTimeout)?
        .map_err(crate::runtime::AuthorizedRequestError::Transport)
}

/// Defaults to a BPS-only read-progress deadline. Native generation has no
/// total or idle deadline. Zero explicitly disables the BPS guard.
pub(crate) fn basis_points_progress_timeout() -> Option<Duration> {
    let seconds = std::env::var("ZENITH_RELAY_BPS_PROGRESS_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds == 0 || (30..=300).contains(seconds))
        .unwrap_or(120);
    (seconds != 0).then(|| Duration::from_secs(seconds))
}

pub(crate) struct BodyReadFailure {
    pub(crate) bytes: Vec<u8>,
    pub(crate) timed_out: bool,
    /// A retained prefix is not evidence of a complete provider rejection.
    pub(crate) limited: bool,
}

#[derive(Default)]
pub(crate) struct SseProgress {
    line_started: bool,
    comment: bool,
}

impl SseProgress {
    pub(crate) fn observe(&mut self, bytes: &[u8]) -> bool {
        let mut progress = false;
        for &byte in bytes {
            if matches!(byte, b'\r' | b'\n') {
                self.line_started = false;
                self.comment = false;
            } else {
                if !self.line_started {
                    self.comment = byte == b':';
                    self.line_started = true;
                }
                progress |= !self.comment && !byte.is_ascii_whitespace();
            }
        }
        progress
    }
}

/// Count only time waiting for upstream bytes. SSE heartbeats do not reset the
/// budget; fragmented data does. Dropping this future drops the upstream body.
/// The caller owns terminal interpretation and safe retry classification.
#[cfg(test)]
pub(crate) async fn collect_with_progress(
    response: reqwest::Response,
    idle_timeout: Option<Duration>,
    stop_at_event: impl FnMut(&[u8]) -> bool,
) -> std::result::Result<Vec<u8>, BodyReadFailure> {
    collect_with_progress_limit(response, idle_timeout, usize::MAX, stop_at_event).await
}

pub(crate) async fn collect_with_progress_limit(
    response: reqwest::Response,
    idle_timeout: Option<Duration>,
    max_bytes: usize,
    stop_at_event: impl FnMut(&[u8]) -> bool,
) -> std::result::Result<Vec<u8>, BodyReadFailure> {
    collect_with_sink(
        response,
        idle_timeout,
        max_bytes,
        stop_at_event,
        |bytes, chunk| {
            bytes.extend_from_slice(chunk);
            true
        },
    )
    .await
}

pub(crate) async fn collect_with_sink(
    response: reqwest::Response,
    idle_timeout: Option<Duration>,
    max_bytes: usize,
    mut stop_at_event: impl FnMut(&[u8]) -> bool,
    mut append: impl FnMut(&mut Vec<u8>, &[u8]) -> bool,
) -> std::result::Result<Vec<u8>, BodyReadFailure> {
    let sse = has_event_stream_content_type(response.headers());
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    let mut progress = SseProgress::default();
    let mut remaining = idle_timeout;
    let mut frames = crate::protocol::sse::EventCursor::default();
    loop {
        let started = tokio::time::Instant::now();
        let chunk = match remaining {
            Some(timeout) => match tokio::time::timeout(timeout, stream.next()).await {
                Ok(chunk) => chunk,
                Err(_) => {
                    return Err(BodyReadFailure {
                        bytes,
                        timed_out: true,
                        limited: false,
                    });
                }
            },
            None => stream.next().await,
        };
        let Some(chunk) = chunk else {
            return Ok(bytes);
        };
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => {
                return Err(BodyReadFailure {
                    bytes,
                    timed_out: false,
                    limited: false,
                });
            }
        };
        let count = chunk.len().min(max_bytes.saturating_sub(bytes.len()));
        // A complete terminal within the budget wins over any trailing bytes
        // in the same network chunk. Never allocate or parse that excess tail.
        let retained = &chunk[..count];
        let advanced = if sse {
            progress.observe(retained)
        } else {
            !retained.is_empty()
        };
        remaining = if advanced {
            idle_timeout
        } else {
            remaining.map(|time| time.saturating_sub(started.elapsed()))
        };
        if !append(&mut bytes, retained) {
            return Err(BodyReadFailure {
                bytes,
                timed_out: false,
                limited: true,
            });
        }
        if sse {
            while let Some(frame) = frames.next(&bytes) {
                if stop_at_event(frame) {
                    bytes.truncate(frames.consumed());
                    return Ok(bytes);
                }
            }
        }
        if count < chunk.len() {
            return Err(BodyReadFailure {
                bytes,
                timed_out: false,
                limited: true,
            });
        }
    }
}

pub async fn collect_limited(response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    collect_limited_into(response, limit, &mut bytes).await?;
    Ok(bytes)
}

/// Marker for a complete but malformed envelope rejected by a streaming
/// protocol adapter. Never include the upstream frame or a provider message.
#[derive(Debug)]
pub(crate) struct InvalidAdapterResponse;

impl std::fmt::Display for InvalidAdapterResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid upstream response")
    }
}

impl std::error::Error for InvalidAdapterResponse {}

/// Append at most `limit` new bytes. A caller-owned buffer may retain partial
/// data on error; the caller also owns status and content-type validation.
pub async fn collect_limited_into(
    response: reqwest::Response,
    limit: usize,
    bytes: &mut Vec<u8>,
) -> Result<()> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(Error::UpstreamBodyTooLarge);
    }
    append_limited_stream(response, limit, bytes).await
}

/// Limit actual bytes read so a timeout or truncation before the cap remains a
/// transport error, even if the advertised length exceeds the cap.
pub(crate) async fn collect_stream_limited(
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    append_limited_stream(response, limit, &mut bytes).await?;
    Ok(bytes)
}

async fn append_limited_stream(
    response: reqwest::Response,
    mut remaining: usize,
    bytes: &mut Vec<u8>,
) -> Result<()> {
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        remaining = remaining
            .checked_sub(chunk.len())
            .ok_or(Error::UpstreamBodyTooLarge)?;
        bytes.extend_from_slice(&chunk);
    }
    Ok(())
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn native_http_headers_timeout_is_opt_in_and_bounded() {
        for value in [None, Some("0"), Some("-1"), Some("invalid"), Some("1801")] {
            assert_eq!(parse_http_headers_timeout(value), None);
        }
        assert_eq!(
            parse_http_headers_timeout(Some("1")),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            parse_http_headers_timeout(Some("1800")),
            Some(Duration::from_secs(1800))
        );
    }

    #[test]
    fn image_header_wait_only_extends_an_enabled_general_guard() {
        let general = Some(Duration::from_secs(30));
        assert_eq!(image_headers_timeout(None, Some("180")), None);
        assert_eq!(
            image_headers_timeout(general, Some("180")),
            Some(Duration::from_secs(180))
        );
        for value in [None, Some("0"), Some("invalid"), Some("1801"), Some("10")] {
            assert_eq!(image_headers_timeout(general, value), general);
        }
    }

    #[test]
    fn image_header_policy_follows_current_tools_and_tool_choice() {
        use serde_json::json;
        let mut request = json!({"tools": [{"type": "image_generation"}]});
        assert!(permits_image_generation(&request));
        for choice in [
            json!("auto"),
            json!("required"),
            json!({"type": "image_generation"}),
            json!({"type": "allowed_tools", "tools": [{"type": "image_generation"}]}),
        ] {
            request["tool_choice"] = choice;
            assert!(permits_image_generation(&request));
        }
        for choice in [
            json!("none"),
            json!({"type": "function", "name": "lookup"}),
            json!({"type": "allowed_tools", "tools": [{"type": "function", "name": "lookup"}]}),
        ] {
            request["tool_choice"] = choice;
            assert!(!permits_image_generation(&request));
        }
        assert!(!permits_image_generation(
            &json!({"model": "image_generation", "input": "image_generation"})
        ));
        assert!(!permits_image_generation(
            &json!({"tools": [{"type": "function", "name": "image_generation"}]})
        ));
        assert!(!permits_image_generation(
            &json!({"input": [{"type": "additional_tools", "tools": [{"type": "image_generation"}]}]})
        ));
    }

    async fn headers_request(
        headers_delay: Duration,
        body_delay: Duration,
    ) -> (reqwest::Client, reqwest::Request, AbortServer) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            tokio::time::sleep(headers_delay).await;
            if socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n")
                .await
                .is_err()
            {
                return;
            }
            tokio::time::sleep(body_delay).await;
            let _ = socket.write_all(b"hello").await;
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.get(format!("http://{address}/")).build().unwrap();
        (client, request, AbortServer(task))
    }

    #[tokio::test]
    async fn http_headers_deadline_stops_silent_headers_but_not_a_long_response_body() {
        let (client, request, _server) =
            headers_request(Duration::ZERO, Duration::from_millis(700)).await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        let response = execute_with_headers_deadline(&client, request, deadline)
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "hello");
        assert!(tokio::time::Instant::now() > deadline);

        let (client, request, _silent_server) =
            headers_request(Duration::from_secs(5), Duration::ZERO).await;
        let error = execute_with_headers_deadline(
            &client,
            request,
            tokio::time::Instant::now() + Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error,
            crate::runtime::AuthorizedRequestError::HeadersTimeout
        ));
    }

    #[tokio::test]
    async fn expired_http_headers_deadline_does_not_submit_another_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client
            .get(format!("http://{}/", listener.local_addr().unwrap()))
            .build()
            .unwrap();
        let error = execute_with_headers_deadline(&client, request, tokio::time::Instant::now())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            crate::runtime::AuthorizedRequestError::HeadersTimeout
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }

    struct AbortServer(tokio::task::JoinHandle<()>);

    impl Drop for AbortServer {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    async fn stream_response(
        chunks: Vec<(Duration, &'static str)>,
    ) -> (reqwest::Response, AbortServer) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await
                .unwrap();
            for (delay, chunk) in chunks {
                tokio::time::sleep(delay).await;
                if socket
                    .write_all(format!("{:x}\r\n{chunk}\r\n", chunk.len()).as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            std::future::pending::<()>().await;
        });
        let server = AbortServer(task);
        let response = reqwest::get(format!("http://{address}/")).await.unwrap();
        (response, server)
    }

    #[tokio::test]
    async fn heartbeat_only_wait_expires_and_retains_the_partial_response() {
        let initial = "data: {\"type\":\"response.created\",\"response\":{\"usage\":{\"input_tokens\":2}}}\n\n";
        let mut chunks = vec![(Duration::ZERO, initial)];
        chunks.extend((0..30).map(|_| (Duration::from_millis(20), ": heartbeat\n\n")));
        let (response, _server) = stream_response(chunks).await;
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            collect_with_progress(response, Some(Duration::from_millis(150)), |_| false),
        )
        .await
        .expect("heartbeats must not hold the generation open");
        let failure = result.expect_err("missing output must time out");
        assert!(failure.timed_out);
        assert!(failure.bytes.starts_with(initial.as_bytes()));
        assert!(failure.bytes.len() < initial.len() + 30 * ": heartbeat\n\n".len());
    }

    #[tokio::test]
    async fn fragmented_data_extends_the_deadline_until_a_complete_terminal_event() {
        let chunks = vec![
            (Duration::ZERO, "data: {\"type\":\"response."),
            (Duration::from_millis(60), "completed\",\"response\":"),
            (Duration::from_millis(60), "{\"output\":"),
            (Duration::from_millis(60), "[]}}\n\n"),
        ];
        let expected = chunks.iter().map(|(_, bytes)| *bytes).collect::<String>();
        let (response, _server) = stream_response(chunks).await;
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            collect_with_progress(response, Some(Duration::from_millis(150)), |_| true),
        )
        .await
        .unwrap()
        .map_err(|failure| failure.timed_out)
        .expect("fragmented data read failed");
        assert_eq!(result, expected.as_bytes());
    }

    #[test]
    fn heartbeats_and_blank_lines_do_not_count_as_progress_even_when_fragmented() {
        let mut progress = SseProgress::default();
        for chunk in [
            b": hear".as_slice(),
            b"tbeat\r",
            b"\n\r\n",
            b": more",
            b"\n",
        ] {
            assert!(!progress.observe(chunk));
        }
        assert!(progress.observe(b"da"));
        assert!(progress.observe(b"ta: {\"type\":"));
        assert!(progress.observe(b"\"response.created\"}\n\n"));
        assert!(!progress.observe(b":heartbeat\n\n"));
    }

    #[tokio::test]
    async fn bounded_sse_stops_before_an_over_limit_tail() {
        for (prefix, chunk, expected) in [
            ("", "data: done\n\ndata: ignored\n\n", "data: done\n\n"),
            ("data: ", "done\n\ndata: ignored\n\n", "data: done\n\n"),
            ("", "data: done\r\rdata: ignored\r\r", "data: done\r\r"),
            (
                "data: done\r",
                "\n\r\ndata: ignored\r\n\r\n",
                "data: done\r\n\r",
            ),
        ] {
            let mut chunks = Vec::new();
            if !prefix.is_empty() {
                chunks.push((Duration::ZERO, prefix));
            }
            chunks.push((Duration::from_millis(5), chunk));
            let (response, _server) = stream_response(chunks).await;
            let mut events = 0;
            let result = collect_with_progress_limit(
                response,
                Some(Duration::from_secs(1)),
                expected.len(),
                |event| {
                    events += 1;
                    assert_eq!(crate::protocol::sse::event_data(event).as_ref(), b"done");
                    true
                },
            )
            .await
            .map_err(|failure| (failure.timed_out, failure.bytes.len()))
            .expect("a complete terminal inside the budget must win over its trailing bytes");
            assert_eq!(result, expected.as_bytes());
            assert_eq!(events, 1);
        }
    }

    #[tokio::test]
    async fn bounded_sse_keeps_usage_before_an_oversized_event() {
        let complete = "data: {\"usage\":{\"input_tokens\":7}}\n\n";
        let (response, _server) = stream_response(vec![(
            Duration::ZERO,
            "data: {\"usage\":{\"input_tokens\":7}}\n\ndata: unfinished oversized event",
        )])
        .await;
        let limit = complete.len() + 6;
        let mut events = 0;
        let failure =
            collect_with_progress_limit(response, Some(Duration::from_secs(1)), limit, |event| {
                events += 1;
                assert_eq!(event, complete.as_bytes());
                false
            })
            .await
            .expect_err("an oversized response without a terminal must fail");
        assert!(!failure.timed_out);
        assert_eq!(events, 1);
        assert_eq!(failure.bytes.len(), limit);
        assert!(failure.bytes.starts_with(complete.as_bytes()));
    }

    fn synthetic_response(mime: &str, chunks: &[&[u8]]) -> reqwest::Response {
        let chunks = chunks
            .iter()
            .map(|chunk| Ok::<_, std::io::Error>(axum::body::Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        axum::http::Response::builder()
            .header(reqwest::header::CONTENT_TYPE, mime)
            .body(reqwest::Body::wrap_stream(futures_util::stream::iter(
                chunks,
            )))
            .unwrap()
            .into()
    }

    #[tokio::test]
    async fn bounded_sse_preserves_every_fragmented_terminal_boundary() {
        for ending in ["\n\n", "\r\r", "\r\n\r\n", "\n\r\n", "\r\n\n"] {
            let prefix = "data: first\n\n";
            let terminal = format!("data: done{ending}");
            let complete = format!("{prefix}{terminal}");
            let wire = format!("{complete}data: must not be parsed\n\n");
            for split in 0..=wire.len() {
                let mut events = Vec::new();
                let response = synthetic_response(
                    "text/event-stream",
                    &[&wire.as_bytes()[..split], &wire.as_bytes()[split..]],
                );
                let bytes = collect_with_progress_limit(response, None, complete.len(), |event| {
                    let data = crate::protocol::sse::event_data(event);
                    events.push(data.to_vec());
                    data.as_ref() == b"done"
                })
                .await
                .map_err(|failure| (failure.timed_out, failure.bytes.len()))
                .expect("terminal completion must not depend on chunk boundaries");
                assert_eq!(events, [b"first".to_vec(), b"done".to_vec()]);
                assert!(
                    bytes == complete.as_bytes() || {
                        complete.ends_with("\r\n")
                            && bytes == complete.as_bytes()[..complete.len() - 1]
                    }
                );
            }
        }
    }

    #[tokio::test]
    async fn bounded_json_keeps_its_byte_limit_without_sse_interpretation() {
        for (body, limit, accepted) in [
            (b"{}".as_slice(), 2, true),
            (b"{} ", 2, false),
            (b"", 0, true),
            (b"{}", 0, false),
            (b"data: done\n\nignored", 12, false),
        ] {
            let response = synthetic_response("application/json", &[body]);
            let mut callback_called = false;
            let result = collect_with_progress_limit(response, None, limit, |_| {
                callback_called = true;
                false
            })
            .await;
            assert!(!callback_called, "JSON body invoked the SSE callback");
            assert_eq!(result.is_ok(), accepted);
            match result {
                Ok(bytes) => assert_eq!(bytes, body),
                Err(failure) => {
                    assert!(!failure.timed_out);
                    assert_eq!(failure.bytes, body[..limit]);
                }
            }
        }
    }
}
