use super::upstream::{HttpFallback, await_while_client_connected};
use super::*;

pub(super) async fn resume_http_fallback(
    downstream: &mut WebSocket,
    runtime: Arc<GatewayRuntime>,
    key: AuthenticatedKey,
    headers: HeaderMap,
    mut stream_id: Option<String>,
) {
    if let Some(request) =
        next_http_request(downstream, &runtime, &key, &headers, &mut stream_id).await
    {
        bridge_http_fallback(
            downstream,
            runtime,
            key,
            headers,
            HttpFallback::new(
                request,
                crate::usage::TransportFallbackReason::ExistingHttpBridge,
            ),
        )
        .await;
    }
}

pub(super) async fn serve_http_fallback_once(
    downstream: &mut WebSocket,
    runtime: Arc<GatewayRuntime>,
    headers: &HeaderMap,
    handoff: HttpFallback,
) -> bool {
    let request_id = handoff.request.request_id.clone();
    let stream_id = handoff.request.stream_id.clone();
    let mut visible = false;
    let Err(failure) =
        serve_http_fallback_request(downstream, runtime, headers, handoff, &mut visible).await
    else {
        return true;
    };
    if failure.category == error_codes::CLIENT_CANCELLED {
        return false;
    }
    if !visible || downstream.is_http_lane() {
        return super::failure::send_request_error(
            downstream,
            &failure,
            Some(&request_id),
            stream_id.as_deref(),
        )
        .await
        .is_ok();
    }
    let _ = send_message(
        downstream,
        Message::Close(Some(CloseFrame {
            code: close_code::ERROR,
            reason: "upstream stream ended after output".into(),
        })),
    )
    .await;
    false
}

pub(super) async fn bridge_http_fallback(
    downstream: &mut WebSocket,
    runtime: Arc<GatewayRuntime>,
    key: AuthenticatedKey,
    headers: HeaderMap,
    mut handoff: HttpFallback,
) {
    let mut stream_id = handoff.request.stream_id.clone();
    loop {
        if !serve_http_fallback_once(downstream, runtime.clone(), &headers, handoff).await {
            return;
        }

        let Some(next_request) =
            next_http_request(downstream, &runtime, &key, &headers, &mut stream_id).await
        else {
            return;
        };
        handoff = HttpFallback::new(
            next_request,
            crate::usage::TransportFallbackReason::ExistingHttpBridge,
        );
    }
}

async fn next_http_request(
    downstream: &mut WebSocket,
    runtime: &Arc<GatewayRuntime>,
    key: &AuthenticatedKey,
    headers: &HeaderMap,
    stream_id: &mut Option<String>,
) -> Option<ClientRequest> {
    loop {
        let next_request_result = timeout(WEBSOCKET_IDLE_TIMEOUT, async {
            loop {
                let message = downstream.recv().await?;
                let Ok(message) = message else {
                    return None;
                };
                match message {
                    Message::Text(text) => return Some(text.to_string().into_bytes()),
                    Message::Binary(bytes) => return Some(bytes.to_vec()),
                    Message::Ping(ping_payload) => {
                        if send_message(downstream, Message::Pong(ping_payload))
                            .await
                            .is_err()
                        {
                            return None;
                        }
                    }
                    Message::Pong(_) => {}
                    Message::Close(frame) => {
                        let _ = send_message(downstream, Message::Close(frame)).await;
                        return None;
                    }
                }
            }
        })
        .await;
        let Ok(Some(next_request_payload)) = next_request_result else {
            return None;
        };
        let next_client_request = match ClientRequest::prepare_while_connected(
            downstream,
            runtime,
            key,
            headers,
            &next_request_payload,
        )
        .await
        {
            Ok(client_request) => client_request,
            Err(failure) if failure.category == error_codes::CLIENT_CANCELLED => return None,
            Err(failure) => {
                super::failure::send_request_error(
                    downstream,
                    &failure,
                    None,
                    ClientRequest::error_stream_id(&next_request_payload).as_deref(),
                )
                .await
                .ok()?;
                continue;
            }
        };
        if let Some(next_stream_id) = next_client_request.stream_id.as_deref() {
            if let Some(expected) = stream_id.as_deref() {
                if expected != next_stream_id {
                    let failure = GatewayFailure::invalid_request(
                        "only one WebSocket stream_id is supported per connection",
                    );
                    super::failure::send_request_error(
                        downstream,
                        &failure,
                        Some(&next_client_request.request_id),
                        next_client_request.stream_id.as_deref(),
                    )
                    .await
                    .ok()?;
                    continue;
                }
            } else {
                *stream_id = Some(next_stream_id.to_string());
            }
        }
        return Some(next_client_request);
    }
}

async fn serve_http_fallback_request(
    downstream: &mut WebSocket,
    runtime: Arc<GatewayRuntime>,
    client_headers: &HeaderMap,
    handoff: HttpFallback,
    client_visible_output: &mut bool,
) -> Result<(), GatewayFailure> {
    let HttpFallback {
        request: client_request,
        reserved_candidate,
        recovery,
        reason: transport_fallback,
        ..
    } = handoff;
    let mut headers = client_headers.clone();
    for header_name in [
        "connection",
        "upgrade",
        "sec-websocket-key",
        "sec-websocket-version",
        "sec-websocket-protocol",
        "content-length",
    ] {
        headers.remove(header_name);
    }
    let http_request = Request::builder()
        .method(Method::POST)
        .uri("/v1/responses")
        .header("host", "localhost")
        .body(Body::from(client_request.http_payload()?))
        .map_err(|_| GatewayFailure::invalid_request("request could not be serialized"))
        .map(|mut http_request| {
            *http_request.headers_mut() = headers;
            http_request
        })?;
    let mut http_request = http_request;
    http_request
        .extensions_mut()
        .insert(client_request.upstream_protocol);
    http_request
        .extensions_mut()
        .insert(client_request.tool_policy.clone());
    http_request
        .extensions_mut()
        .insert(super::super::execution::RoutedRequestIdentity {
            request_id: client_request.request_id.clone(),
            budget: client_request.budget.clone(),
            transport: crate::UsageTransport::Websocket,
            transport_fallback: Some(transport_fallback),
            siwc_socket_context: downstream.siwc_socket_context(&client_request),
            service_tier_policy: client_request.service_tier_policy.clone(),
            recovery,
        });
    let upstream_response = await_while_client_connected(
        downstream,
        // A native-socket handoff runs inside the live bridge. Keep the HTTP
        // executor's state machine off that already nested request stack.
        Box::pin(execute_reserved_client_request(
            Arc::clone(&runtime),
            http_request,
            WireApi::Responses,
            reserved_candidate,
        )),
        client_request.stream_id.as_deref(),
    )
    .await?;
    // The HTTP executor already knows whether the selected route belongs to an
    // account or an API provider. Preserve that attribution across the
    // WebSocket bridge instead of turning every fallback response into a Relay
    // error merely because the bridge is the component reading it.
    let response_origin = fallback_response_origin(&upstream_response);
    if !upstream_response.status().is_success() {
        if let Some(error) = upstream_response.extensions().get::<crate::AdapterError>() {
            return Err(GatewayFailure::adapter(*error));
        }
        let status = upstream_response.status();
        let error_body = await_while_client_connected(
            downstream,
            axum::body::to_bytes(upstream_response.into_body(), MAX_WEBSOCKET_ERROR_BYTES),
            client_request.stream_id.as_deref(),
        )
        .await?
        .ok();
        return Err(GatewayFailure::upstream_status(
            status,
            error_body.as_deref(),
            response_origin,
        )
        .apply_degraded_route_policy(&runtime));
    }

    let stream_origin = response_origin;

    let mut response_body_stream = upstream_response.into_body().into_data_stream();
    let mut pending = Vec::new();
    while let Some(chunk) = await_while_client_connected(
        downstream,
        response_body_stream.next(),
        client_request.stream_id.as_deref(),
    )
    .await?
    {
        let chunk = chunk.map_err(|_| GatewayFailure::transport(stream_origin))?;
        let mut frames = crate::protocol::sse::EventCursor::after_incomplete_prefix(pending.len());
        pending.extend_from_slice(&chunk);
        while let Some(frame) = frames.next(&pending) {
            let terminal = parse_sse_event(frame);
            if terminal.has_data && !terminal.valid {
                return Err(GatewayFailure::transport(stream_origin));
            }
            // An unframed [DONE] carries no Responses terminal payload for a
            // WebSocket client, even if an HTTP adapter treated it as complete.
            if terminal.outcome.is_some() && terminal.event_payload.is_none() {
                return Err(GatewayFailure::closed(stream_origin));
            }
            let finished = terminal.outcome.is_some();
            if let Some(fallback_message) = fallback_event_message(
                terminal,
                client_request.stream_id.as_deref(),
                stream_origin,
            )? {
                *client_visible_output |= fallback_message.semantic_output;
                send_message(downstream, fallback_message.message)
                    .await
                    .map_err(|_| GatewayFailure::client_closed())?;
            }
            if finished {
                return Ok(());
            }
        }
        pending.drain(..frames.consumed());
    }
    Err(GatewayFailure::closed(stream_origin))
}

pub(super) struct FallbackEventMessage {
    pub(super) message: Message,
    pub(super) semantic_output: bool,
}

pub(super) fn fallback_event_message(
    mut terminal: super::super::streaming::TerminalEvent,
    stream_id: Option<&str>,
    origin: ErrorOrigin,
) -> Result<Option<FallbackEventMessage>, GatewayFailure> {
    if let Some(stream_id) = stream_id {
        let Some(mut stream_payload) = terminal.event_payload.take() else {
            // A named lane requires JSON events so the lane can be identified.
            // An opaque, non-JSON compaction event cannot be routed safely.
            return if terminal.raw_data.is_some() {
                Err(GatewayFailure::transport(origin))
            } else {
                Ok(None)
            };
        };
        prefix_fallback_error(&mut stream_payload, &terminal, origin);
        let Some(payload_object) = stream_payload.as_object_mut() else {
            return Err(GatewayFailure::transport(origin));
        };
        payload_object.insert(
            "stream_id".to_string(),
            Value::String(stream_id.to_string()),
        );
        let encoded_fallback_payload =
            serde_json::to_vec(&stream_payload).map_err(|_| GatewayFailure::transport(origin))?;
        if encoded_fallback_payload.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
            return Err(GatewayFailure::message_too_large(origin));
        }
        let semantic_output = !terminal.is_compaction && semantic_output_value(&stream_payload);
        let text = String::from_utf8(encoded_fallback_payload)
            .map_err(|_| GatewayFailure::transport(origin))?;
        return Ok(Some(FallbackEventMessage {
            message: Message::Text(text.into()),
            semantic_output,
        }));
    }
    if let Some(raw_data) = terminal.raw_data.take() {
        if raw_data.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
            return Err(GatewayFailure::message_too_large(origin));
        }
        let semantic_output = !terminal.is_compaction && semantic_output_payload(&raw_data);
        let message = match String::from_utf8(raw_data) {
            Ok(text) => Message::Text(text.into()),
            Err(error) => Message::Binary(error.into_bytes().into()),
        };
        return Ok(Some(FallbackEventMessage {
            message,
            semantic_output,
        }));
    }

    let Some(mut fallback_payload) = terminal.event_payload.take() else {
        return Ok(None);
    };
    prefix_fallback_error(&mut fallback_payload, &terminal, origin);
    let encoded_fallback_payload =
        serde_json::to_vec(&fallback_payload).map_err(|_| GatewayFailure::transport(origin))?;
    if encoded_fallback_payload.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
        return Err(GatewayFailure::message_too_large(origin));
    }
    let semantic_output = semantic_output_value(&fallback_payload);
    let text = String::from_utf8(encoded_fallback_payload)
        .map_err(|_| GatewayFailure::transport(origin))?;
    Ok(Some(FallbackEventMessage {
        message: Message::Text(text.into()),
        semantic_output,
    }))
}

fn prefix_fallback_error(
    fallback_payload: &mut Value,
    terminal: &super::super::streaming::TerminalEvent,
    origin: ErrorOrigin,
) {
    if !matches!(
        terminal.outcome,
        Some(TerminalOutcome::Failure | TerminalOutcome::Incomplete)
    ) {
        return;
    }
    let category = terminal
        .error_category
        .unwrap_or(crate::error_codes::UPSTREAM_TERMINAL);
    super::super::errors::prefix_error_value(fallback_payload, origin.for_category(category));
}

pub(super) const RELAY_ERROR_ORIGIN_HEADER: &str = "x-zenith-relay-error-origin";
pub(super) const RELAY_UPSTREAM_ORIGIN_HEADER: &str = "x-zenith-relay-upstream-origin";

pub(super) fn fallback_response_origin(upstream_response: &Response<Body>) -> ErrorOrigin {
    upstream_response
        .headers()
        .get(RELAY_ERROR_ORIGIN_HEADER)
        .or_else(|| {
            upstream_response
                .headers()
                .get(RELAY_UPSTREAM_ORIGIN_HEADER)
        })
        .and_then(|origin_header| origin_header.to_str().ok())
        .and_then(|origin_text| origin_text.trim().parse().ok())
        .unwrap_or(ErrorOrigin::Relay)
}

pub(super) fn websocket_transport_fallback_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::UPGRADE_REQUIRED
            | StatusCode::NOT_IMPLEMENTED
    )
}
