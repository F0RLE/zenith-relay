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
                let message = tokio::select! {
                    biased;
                    () = wait_for_rotation(downstream.rotate_at) => {
                        downstream.rotate(false).await;
                        return None;
                    }
                    () = runtime.wait_for_retirement(), if downstream.idle_physical_socket() => {
                        close_retired_connection(downstream).await;
                        return None;
                    }
                    message = downstream.recv() => message?,
                };
                let Ok((message, received)) = message else {
                    return None;
                };
                if downstream.rotating() && is_generation(&message) {
                    downstream.rotate(true).await;
                    return None;
                }
                match message {
                    Message::Text(text) => return Some((text.to_string().into_bytes(), received)),
                    Message::Binary(bytes) => return Some((bytes.to_vec(), received)),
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
        let Ok(Some((next_request_payload, received))) = next_request_result else {
            return None;
        };
        let next_client_request = match ClientRequest::prepare_while_connected(
            downstream,
            runtime,
            key,
            headers,
            &next_request_payload,
            received,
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
        if downstream.rotating() {
            downstream.rotate(true).await;
            return None;
        }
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
        request: mut client_request,
        reserved_candidate,
        recovery,
        reason: transport_fallback,
        ..
    } = handoff;
    let siwc_socket_context = downstream.siwc_socket_context(&client_request);
    let mut http_request = Request::new(client_request.take_http_body());
    // Keep Connection options available to the outbound header allowlist.
    *http_request.headers_mut() = client_headers.clone();
    let stream_id = client_request.stream_id.as_deref();
    http_request
        .extensions_mut()
        .insert(client_request.upstream_protocol);
    http_request
        .extensions_mut()
        .insert(client_request.tool_policy);
    http_request
        .extensions_mut()
        .insert(super::super::execution::RoutedRequestIdentity {
            request_id: client_request.request_id,
            budget: client_request.budget,
            transport: crate::UsageTransport::Websocket,
            transport_fallback: Some(transport_fallback),
            siwc_socket_context,
            service_tier_policy: client_request.service_tier_policy,
            recovery,
            background_kind: client_request.background_kind,
            client_identity: client_request.client_identity,
        });
    let upstream_response = await_while_client_connected(
        downstream,
        execute_routed_responses_request(Arc::clone(&runtime), http_request, reserved_candidate),
        stream_id,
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
        // Only Relay can supply this extension. Never infer a local category
        // from an upstream body's zenith_relay object or from its public code.
        let local = upstream_response
            .extensions()
            .get::<super::super::errors::LocalGatewayError>()
            .and_then(|error| error.0);
        let headers = upstream_response.headers().clone();
        let error_body = await_while_client_connected(
            downstream,
            axum::body::to_bytes(upstream_response.into_body(), MAX_WEBSOCKET_ERROR_BYTES),
            stream_id,
        )
        .await?
        .ok();
        if let Some(category) = local {
            return Err(GatewayFailure::local_http_error(
                status,
                category,
                response_origin,
                error_body.as_deref(),
                &headers,
            ));
        }
        return Err(GatewayFailure::upstream_status(
            status,
            error_body.as_deref(),
            response_origin,
        )
        .with_retry_headers(&headers)
        .apply_degraded_route_policy(&runtime));
    }

    let stream_origin = response_origin;

    let mut response_body_stream = upstream_response.into_body().into_data_stream();
    let mut pending = Vec::new();
    while let Some(chunk) =
        await_while_client_connected(downstream, response_body_stream.next(), stream_id).await?
    {
        let chunk = chunk.map_err(|_| GatewayFailure::transport(stream_origin))?;
        let mut frames = crate::protocol::sse::EventCursor::after_incomplete_prefix(pending.len());
        pending.extend_from_slice(&chunk);
        while let Some(frame) = frames.next(&pending) {
            let terminal = parse_sse_event(frame);
            if terminal.has_data && (!terminal.valid || terminal.ambiguous_error()) {
                return Err(GatewayFailure::transport(stream_origin));
            }
            // An unframed [DONE] carries no Responses terminal payload for a
            // WebSocket client, even if an HTTP adapter treated it as complete.
            if terminal.outcome.is_some() && terminal.event_payload.is_none() {
                return Err(GatewayFailure::closed(stream_origin));
            }
            let finished = terminal.outcome.is_some();
            if let Some(fallback_message) =
                fallback_event_message(terminal, stream_id, stream_origin)?
            {
                *client_visible_output |= fallback_message.visible_output;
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
    pub(super) visible_output: bool,
}

pub(super) fn fallback_event_message(
    mut terminal: super::super::streaming::TerminalEvent,
    stream_id: Option<&str>,
    origin: ErrorOrigin,
) -> Result<Option<FallbackEventMessage>, GatewayFailure> {
    if stream_id.is_none()
        && let Some(raw_data) = terminal.raw_data.take()
    {
        if raw_data.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
            return Err(GatewayFailure::message_too_large(origin));
        }
        let message = match String::from_utf8(raw_data) {
            Ok(text) => Message::Text(text.into()),
            Err(error) => Message::Binary(error.into_bytes().into()),
        };
        return Ok(Some(FallbackEventMessage {
            message,
            visible_output: false,
        }));
    }

    let Some(mut payload) = terminal.event_payload.take() else {
        // A named lane cannot label an opaque, non-JSON frame.
        return if terminal.raw_data.is_some() {
            Err(GatewayFailure::transport(origin))
        } else {
            Ok(None)
        };
    };
    prefix_fallback_error(&mut payload, &terminal, origin);
    if let Some(stream_id) = stream_id {
        let fields = payload
            .as_object_mut()
            .ok_or_else(|| GatewayFailure::transport(origin))?;
        fields.insert("stream_id".into(), stream_id.into());
    }
    let encoded = serde_json::to_vec(&payload).map_err(|_| GatewayFailure::transport(origin))?;
    if encoded.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
        return Err(GatewayFailure::message_too_large(origin));
    }
    let visible_output =
        !terminal.is_compaction && visible_output_value(&payload, terminal.json_output());
    let text = String::from_utf8(encoded).map_err(|_| GatewayFailure::transport(origin))?;
    Ok(Some(FallbackEventMessage {
        message: Message::Text(text.into()),
        visible_output,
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
