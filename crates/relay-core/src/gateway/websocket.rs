use super::auth::authorize_local_client;
use super::errors::{
    FailureState, RateLimitBodyHint, apply_failure_state, current_failure_state,
    settle_classified_failure, settle_route_failure,
};
use super::execution::execute_routed_responses_request;
use super::now_ms;
use super::request::{
    CODEX_RESPONSES_LITE_HEADER, apply_codex_routing_hint, codex_client_version,
    forwarded_codex_headers,
};
use super::response::{
    UsageAttempt, apply_stream_usage, emit_usage, find_usage, route_error_origin, usage_event,
};
use super::streaming::{
    FrameOutput, NativeReplayCapture, is_empty_responses_terminal, parse_sse_event,
};
use super::terminal::TerminalOutcome;
use super::turn_state::request_scope;
use crate::error_codes;
use crate::protocol::{RESPONSES_WEBSOCKET_LIFETIME, responses_websocket_limit_event};
use crate::runtime::{
    AuthenticatedKey, AuthorizationIncarnation, CandidateLease, ExecutorPrepareError, ExecutorRoute,
};
use crate::{ErrorOrigin, GatewayRuntime, UsageEvent, UsageTransport, WireApi};
use axum::body::Body;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use futures_util::StreamExt;
use reqwest_websocket::{CloseCode as UpstreamCloseCode, Message as UpstreamMessage};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::{Instant as TokioInstant, MissedTickBehavior, interval_at, sleep_until, timeout};
use transport::UpstreamWebSocket;

mod bridge;
mod client_socket;
mod connection_responses;
mod event_scope;
mod events;
mod failure;
mod fallback;
mod io;
mod multiplex;
mod request;
pub(crate) mod transport;
mod upstream;

#[cfg(test)]
use bridge::visible_output_payload;
use bridge::{bridge, visible_output_value};
use client_socket::WebSocket;
use fallback::bridge_http_fallback;
#[cfg(test)]
use fallback::{
    RELAY_ERROR_ORIGIN_HEADER, RELAY_UPSTREAM_ORIGIN_HEADER, fallback_event_message,
    fallback_response_origin,
};
use upstream::{
    ConnectedTransport, connect_transport_while_client_connected,
    connect_upstream_while_client_connected,
};

use events::{
    EventTerminal, incomplete_requires_cooldown, incomplete_status, resolved_terminal_failure,
};
use failure::{GatewayFailure, send_gateway_error, send_request_error};
use io::send_message;
use request::{ClientRequest, PreparedPayload};

const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_WEBSOCKET_ERROR_BYTES: usize = 1024 * 1024;
const MAX_NAMED_STREAMS: usize = 32;
const MAX_ACTIVE_RESPONSES: usize = 16;
const INITIAL_MESSAGE_TIMEOUT: Duration = Duration::from_secs(60);
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const WEBSOCKET_IDLE_TIMEOUT: Duration = Duration::from_secs(900);
// Stop admitting turns before the hard connection deadline. This is not an
// extra timeout on individual generations or permission to replay one.
const ROTATION_RESERVE: Duration = Duration::from_secs(120);
const WEBSOCKET_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const RESPONSES_WEBSOCKET_BETA: &str = "responses_websockets=2026-02-06";
const RESPONSES_LITE_METADATA_KEY: &str =
    "ws_request_header_x_openai_internal_codex_responses_lite";
const WEBSOCKET_PROTOCOLS: &[WireApi] = &[WireApi::Responses];

pub(super) async fn responses(
    State(runtime): State<Arc<GatewayRuntime>>,
    headers: HeaderMap,
    websocket: WebSocketUpgrade,
) -> Response<Body> {
    let key = match authorize_local_client(&runtime, &headers, WireApi::Responses) {
        Ok(key) => key,
        Err(error) => return error.response(),
    };

    websocket
        .max_message_size(MAX_WEBSOCKET_MESSAGE_BYTES)
        .max_frame_size(MAX_WEBSOCKET_MESSAGE_BYTES)
        .write_buffer_size(64 * 1024)
        .max_write_buffer_size(MAX_WEBSOCKET_MESSAGE_BYTES.saturating_mul(2))
        .on_upgrade(move |socket| {
            let opened = TokioInstant::now();
            crate::usage::track_client_socket(opened, async move {
                if runtime.codex_websockets_enabled() {
                    let expires_at = opened + RESPONSES_WEBSOCKET_LIFETIME;
                    let mut downstream = WebSocket::new(socket);
                    downstream.rotate_at = Some(expires_at - ROTATION_RESERVE);
                    tokio::select! {
                        biased;
                        () = async {
                            sleep_until(expires_at).await;
                            // Mark before select drops the other future: its
                            // HTTP stream may settle a cancellation in Drop.
                            crate::usage::mark_client_socket_limit();
                        } => close_at_connection_limit(&mut downstream).await,
                        () = handle_connection(&mut downstream, runtime, key, headers, Some(expires_at)) => {}
                    }
                } else {
                    multiplex::serve_http(socket, runtime, key, headers).await;
                }
            })
        })
}

async fn handle_connection(
    downstream: &mut WebSocket,
    runtime: Arc<GatewayRuntime>,
    key: AuthenticatedKey,
    headers: HeaderMap,
    expires_at: Option<TokioInstant>,
) {
    let client_request = match read_initial_request(downstream, &runtime, &key, &headers).await {
        Ok(client_request) => client_request,
        Err((failure, stream_id)) => {
            if failure.category != error_codes::CLIENT_CANCELLED {
                send_gateway_error(downstream, &failure, None, stream_id.as_deref()).await;
            }
            return;
        }
    };

    if downstream.note_request_prepared().await.is_err() {
        return;
    }
    if !matches!(
        finish_blocked_background(downstream, &runtime, &key.id, &client_request, true).await,
        Ok(false)
    ) {
        return;
    }
    let request_id = client_request.request_id.clone();
    let stream_id = client_request.stream_id.clone();
    if downstream.is_http_lane() || !runtime.codex_websockets_enabled() {
        bridge_http_fallback(
            downstream,
            runtime,
            key,
            headers,
            upstream::HttpFallback::new(
                client_request,
                crate::usage::TransportFallbackReason::WebsocketDisabled,
            ),
        )
        .await;
        return;
    }
    let connected = match connect_transport_while_client_connected(
        downstream,
        &runtime,
        &key,
        &headers,
        client_request,
        true,
        0,
        None,
    )
    .await
    {
        Ok(ConnectedTransport::Websocket(connected)) => *connected,
        Ok(ConnectedTransport::Http(fallback)) => {
            bridge_http_fallback(downstream, runtime, key, headers, *fallback).await;
            return;
        }
        Err(failure) => {
            send_gateway_error(
                downstream,
                &failure,
                Some(&request_id),
                stream_id.as_deref(),
            )
            .await;
            return;
        }
    };

    // A live bridge owns the continuation/recovery state for the whole session.
    // Keep that future off the upgrade handler's stack, including debug builds.
    Box::pin(bridge(
        downstream, runtime, key, headers, connected, expires_at,
    ))
    .await;
}

async fn finish_blocked_background(
    downstream: &mut WebSocket,
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &ClientRequest,
    close_after_response: bool,
) -> Result<bool, GatewayFailure> {
    let Some(kind) = request.background_kind else {
        return Ok(false);
    };
    let request_id = &request.request_id;
    if !runtime.block_codex_background_if_disabled(
        request_id,
        local_key_id,
        &request.requested_model,
        UsageTransport::Websocket,
        kind,
    ) {
        return Ok(false);
    }

    let stream_id = request.stream_id.as_deref();
    if let Some(failure) = GatewayFailure::blocked_memory(kind) {
        if close_after_response {
            send_gateway_error(downstream, &failure, Some(request_id), stream_id).await;
        } else {
            send_request_error(downstream, &failure, Some(request_id), stream_id)
                .await
                .map_err(|_| GatewayFailure::client_closed())?;
        }
    } else {
        let completion = kind.blocked_completion(request_id, stream_id);
        send_message(downstream, Message::Text(completion.to_string().into()))
            .await
            .map_err(|_| GatewayFailure::client_closed())?;
        if close_after_response {
            let _ = send_message(downstream, Message::Close(None)).await;
        }
    }
    Ok(true)
}

/// An upgraded client is pinned to its original runtime and authenticated key.
/// Close only between turns so the next upgrade authenticates on the new graph.
async fn close_retired_connection(downstream: &mut WebSocket) {
    io::close_downstream(
        downstream,
        Message::Close(Some(CloseFrame {
            code: close_code::AWAY,
            reason: "gateway routing changed".into(),
        })),
    )
    .await;
}

async fn close_at_connection_limit(downstream: &mut WebSocket) {
    let event = Message::Text(responses_websocket_limit_event().to_string().into());
    if io::send_close_message(downstream, event).await.is_ok() {
        io::close_downstream(
            downstream,
            Message::Close(Some(CloseFrame {
                code: close_code::NORMAL,
                reason: "connection lifetime expired".into(),
            })),
        )
        .await;
    }
}

async fn wait_for_rotation(at: Option<TokioInstant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await, // A virtual lane has no independent clock.
    }
}

// Only inspect envelopes during rotation. Continue servicing control frames
// and rejecting invalid frames as before, without retaining new work.
fn is_generation(message: &Message) -> bool {
    let bytes = match message {
        Message::Text(text) => text.as_bytes(),
        Message::Binary(bytes) => bytes.as_ref(),
        _ => return false,
    };
    request::RequestEnvelope::parse(bytes)
        .and_then(|envelope| envelope.kind())
        .is_ok_and(|kind| kind.as_deref().is_none_or(|kind| kind == "response.create"))
}

/// A clean retirement is not a failed request. Report unserved frames only
/// after all active terminals, never as an error on the current generation.
async fn close_for_rotation(downstream: &mut WebSocket, unserved: bool) {
    if unserved {
        let mut event = responses_websocket_limit_event();
        event["error"]["message"] = json!(
            "Responses websocket is rotating before the 60 minute limit. Reconnect to continue."
        );
        if io::send_close_message(downstream, Message::Text(event.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }
    io::close_downstream(
        downstream,
        Message::Close(Some(CloseFrame {
            code: close_code::NORMAL,
            reason: "connection lifetime rotation".into(),
        })),
    )
    .await;
}

async fn read_initial_request(
    downstream: &mut WebSocket,
    runtime: &Arc<GatewayRuntime>,
    key: &AuthenticatedKey,
    headers: &HeaderMap,
) -> Result<ClientRequest, (GatewayFailure, Option<String>)> {
    let deadline = TokioInstant::now() + INITIAL_MESSAGE_TIMEOUT;
    let mut heartbeat = interval_at(TokioInstant::now(), WEBSOCKET_HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (message, received) = tokio::select! {
            biased;
            () = runtime.wait_for_retirement(), if downstream.idle_physical_socket() => {
                close_retired_connection(downstream).await;
                return Err((GatewayFailure::client_closed(), None));
            }
            _ = sleep_until(deadline) => return Err((GatewayFailure::request_timeout(), None)),
            _ = heartbeat.tick() => {
                timeout(deadline.saturating_duration_since(TokioInstant::now()),
                    send_message(downstream, Message::Ping(Default::default())))
                    .await
                    .map_err(|_| (GatewayFailure::request_timeout(), None))?
                    .map_err(|_| (GatewayFailure::client_closed(), None))?;
                continue;
            }
            message = downstream.recv() => message,
        }
        .ok_or_else(|| (GatewayFailure::client_closed(), None))?
        .map_err(|_| {
            (
                GatewayFailure::invalid_request("invalid WebSocket frame"),
                None,
            )
        })?;
        match message {
            message @ (Message::Text(_) | Message::Binary(_)) => {
                let payload: &[u8] = match &message {
                    Message::Text(text) => text.as_bytes(),
                    Message::Binary(bytes) => bytes,
                    _ => unreachable!("matched a data frame"),
                };
                let prepared = tokio::time::timeout_at(
                    deadline,
                    ClientRequest::prepare_while_connected(
                        downstream, runtime, key, headers, payload, received,
                    ),
                )
                .await
                .map_err(|_| {
                    (
                        GatewayFailure::request_timeout(),
                        ClientRequest::error_stream_id(payload),
                    )
                })?;
                match prepared {
                    Ok(request) => return Ok(request),
                    Err(failure) if failure.category == error_codes::CLIENT_CANCELLED => {
                        return Err((failure, None));
                    }
                    Err(failure) => {
                        if failure::send_request_error(
                            downstream,
                            &failure,
                            None,
                            ClientRequest::error_stream_id(payload).as_deref(),
                        )
                        .await
                        .is_err()
                        {
                            return Err((GatewayFailure::client_closed(), None));
                        }
                    }
                }
            }
            Message::Ping(payload) => {
                timeout(
                    deadline.saturating_duration_since(TokioInstant::now()),
                    send_message(downstream, Message::Pong(payload)),
                )
                .await
                .map_err(|_| (GatewayFailure::request_timeout(), None))?
                .map_err(|_| (GatewayFailure::client_closed(), None))?;
            }
            Message::Pong(_) => {}
            Message::Close(_) => return Err((GatewayFailure::client_closed(), None)),
        }
    }
}

/// Keeps the client-facing Responses WebSocket usable when every selected
/// provider only exposes HTTP/SSE. The normal HTTP executor remains the single
/// source of routing, adapters, retries, usage, and quota accounting.
#[cfg(test)]
mod tests;
