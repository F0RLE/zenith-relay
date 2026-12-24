use super::{
    Events, HostedExecutionError, HostedStreamFrame, HostedStreamObservation, HostedTerminalKind,
    HostedTextStream, HostedUnknown, INVALID_RESPONSE, MAX_EVENT, MAX_STREAM,
};
use crate::WireApi;
use crate::gateway::{
    hosted::{
        HostedAttempt, HostedDispatchAuthority, HostedSocketTurn, HostedTextRuntime, SendFence,
        bound_body,
    },
    websocket::transport::{self, UpstreamWebSocket},
};
use crate::runtime::CandidateLease;
use axum::body::Bytes;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::Message;
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    time::{Instant as TokioInstant, MissedTickBehavior, interval_at, timeout},
};

const CONNECT: Duration = Duration::from_secs(3);
const WRITE: Duration = Duration::from_secs(5);
const READ_IDLE: Duration = Duration::from_secs(10);
const IDLE_PING: Duration = Duration::from_secs(20);
const MAX_RESPONSES: usize = 256;

/// Owned by one downstream connection. No sharing across API keys, routes,
/// credentials, or independent downstream sockets.
#[derive(Clone, Default)]
pub struct HostedResponsesConnection(Arc<Mutex<Option<Bound>>>);

struct Bound {
    scope: Scope,
    socket: UpstreamWebSocket,
    seen: HashSet<String>,
}

#[derive(Eq, PartialEq)]
struct Scope {
    workspace: String,
    key: String,
    source: String,
    model: String,
    epoch: u64,
    credential: [u8; 32],
    endpoint: url::Url,
}

impl HostedResponsesConnection {
    /// Between turns, service control frames and discard a dead or out-of-order
    /// socket before another reservation can claim a send on it.
    pub async fn wait_for_end(&self) {
        let mut idle = self.0.lock().await;
        if let Some(bound) = idle.as_mut() {
            let mut heartbeat = interval_at(TokioInstant::now() + IDLE_PING, IDLE_PING);
            heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    message = bound.socket.next() => match message {
                        Some(Ok(Message::Pong(_))) => (),
                        Some(Ok(Message::Ping(_))) => {
                            if !matches!(timeout(WRITE, bound.socket.flush()).await, Ok(Ok(()))) {
                                break;
                            }
                        }
                        _ => break,
                    },
                    _ = heartbeat.tick() => {
                        let ping = bound.socket.send(Message::Ping(Bytes::new()));
                        if !matches!(timeout(WRITE, ping).await, Ok(Ok(()))) {
                            break;
                        }
                    }
                }
            }
            *idle = None;
        }
    }
}

impl HostedTextRuntime {
    pub async fn start_socket_stream(
        &self,
        attempt: &HostedAttempt,
        body: &[u8],
        authority: &dyn HostedDispatchAuthority,
        connection: &HostedResponsesConnection,
    ) -> Result<HostedTextStream, HostedExecutionError> {
        use HostedExecutionError::{Claim, InvalidRequest, OutcomeUnknown, Unavailable};
        let turn = HostedSocketTurn::revalidate_native(body).ok_or(InvalidRequest)?;
        if self.wire != WireApi::Responses || !bound_body(attempt, body, &turn.text) {
            return Err(InvalidRequest);
        }
        let payload = std::str::from_utf8(body)
            .map_err(|_| InvalidRequest)?
            .to_owned();
        let (route, lease, _budget) = self.reserve_route(attempt, body.len(), true).await?;
        let prepared = self
            .core
            .prepare_route_authorization(&route, crate::gateway::now_ms())
            .await
            .map_err(|_| Unavailable)?;
        let scope = Scope {
            workspace: attempt.workspace_id.clone(),
            key: attempt.key_id.clone(),
            source: attempt.source_id.clone(),
            model: attempt.model_id.clone(),
            epoch: attempt.authority_revision,
            credential: prepared.credential_fingerprint(),
            endpoint: route.upstream_url,
        };
        let mut idle = connection
            .0
            .clone()
            .try_lock_owned()
            .map_err(|_| Unavailable)?;
        let fresh = match idle.as_mut() {
            Some(bound)
                if bound.scope == scope
                    && bound.seen.len() < MAX_RESPONSES
                    && turn
                        .previous_response_id
                        .as_ref()
                        .is_none_or(|id| bound.seen.contains(id)) =>
            {
                None
            }
            Some(_) => return Err(Unavailable),
            None if turn.previous_response_id.is_some() => return Err(Unavailable),
            None => {
                let request = self
                    .client
                    .get(scope.endpoint.clone())
                    .headers(route.upstream_headers)
                    .header(prepared.header_name.clone(), prepared.authorization.clone())
                    .timeout(CONNECT);
                let socket = timeout(CONNECT, async {
                    transport::upgrade_hosted(request)
                        .await?
                        .into_websocket_with_limit(MAX_EVENT)
                        .await
                })
                .await
                .map_err(|_| Unavailable)?
                .map_err(|()| Unavailable)?;
                Some(Bound {
                    scope,
                    socket,
                    seen: HashSet::new(),
                })
            }
        };
        // Upgrading the transport does not send a generation. Claim each
        // response.create, including reuse and warmup, at the write boundary.
        let confirmed = AtomicBool::new(false);
        SendFence {
            attempt,
            transport: None,
            authority,
            replayed: false,
            confirmed: &confirmed,
        }
        .claim()
        .await
        .map_err(Claim)?;
        let mut bound = fresh
            .or_else(|| idle.take())
            .expect("available upstream socket");
        let uncertain = || OutcomeUnknown(HostedUnknown::SendUnconfirmed);
        lease
            .begin_rotation_dispatch_for(&prepared, &self.core)
            .map_err(|_| uncertain())?;
        authority.observe_send(crate::gateway::hosted::HostedSendObservation {
            uncompressed_bytes: payload.len(),
            body_bytes: payload.len(),
            encoding: "websocket_json",
            delivery: if turn.previous_response_id.is_some() {
                "delta"
            } else {
                "full"
            },
        });
        timeout(WRITE, bound.socket.send_request(payload))
            .await
            .map_err(|_| uncertain())?
            .map_err(|()| uncertain())?;
        Ok(HostedTextStream::socket(
            Reply {
                idle,
                bound,
                lease,
                used: 0,
                warmup: attempt.max_output_tokens == 0,
                cache_prewarm: turn.text.cache_prewarm,
                continued: turn.previous_response_id.is_some(),
            },
            attempt.model_id.clone(),
        ))
    }
}

pub(super) struct Reply {
    idle: OwnedMutexGuard<Option<Bound>>,
    bound: Bound,
    lease: CandidateLease,
    used: usize,
    warmup: bool,
    cache_prewarm: bool,
    continued: bool,
}

impl Reply {
    pub(super) async fn read(
        &mut self,
        events: &mut Events,
    ) -> Result<HostedStreamFrame, HostedExecutionError> {
        use HostedExecutionError::OutcomeUnknown;
        let raw = timeout(READ_IDLE, async {
            loop {
                match self.bound.socket.next().await {
                    Some(Ok(Message::Text(text))) => break Ok(text),
                    Some(Ok(Message::Pong(_))) => (),
                    Some(Ok(Message::Ping(_))) => self
                        .bound
                        .socket
                        .flush()
                        .await
                        .map_err(|()| OutcomeUnknown(HostedUnknown::ReadInterrupted))?,
                    Some(Ok(Message::Close { .. })) | None => {
                        break Err(OutcomeUnknown(HostedUnknown::MissingTerminal));
                    }
                    Some(Err(())) => break Err(OutcomeUnknown(HostedUnknown::ReadInterrupted)),
                    Some(Ok(Message::Binary(_))) => break Err(INVALID_RESPONSE),
                }
            }
        })
        .await
        .map_err(|_| OutcomeUnknown(HostedUnknown::ReadTimeout))??;
        let at = Instant::now();
        self.used = self.used.saturating_add(raw.len());
        if raw.len() > MAX_EVENT || self.used > MAX_STREAM {
            return Err(OutcomeUnknown(HostedUnknown::ResponseLimit));
        }
        let value = crate::strict_json::parse(&raw).map_err(|_| INVALID_RESPONSE)?;
        if !value.is_object() || value.get("stream_id").is_some_and(|id| !id.is_null()) {
            return Err(INVALID_RESPONSE);
        }
        let kind = value["type"].as_str().ok_or(INVALID_RESPONSE)?;
        if kind == "error"
            && let Some(reason) = socket_error(&value, self.continued && events.id.is_none())
        {
            return Err(OutcomeUnknown(reason));
        }
        if kind == "error"
            && let Some(issue) = super::super::HostedServiceIssue::from_event(&value)
        {
            return Err(OutcomeUnknown(HostedUnknown::ServiceIssue(issue)));
        }
        let observation = events.observe_event(kind, &value, at)?;
        if kind == "response.created"
            && !self
                .bound
                .seen
                .insert(events.id.clone().expect("validated response ID"))
        {
            return Err(INVALID_RESPONSE);
        }
        if self.warmup {
            validate_warmup(kind, &value["response"], observation, self.cache_prewarm)?;
        }
        Ok(HostedStreamFrame {
            bytes: Bytes::from(raw),
            observation,
            responses_event: Some(value),
            converted_issue: None,
        })
    }

    pub(super) fn finish(mut self, kind: HostedTerminalKind) {
        if kind == HostedTerminalKind::Completed {
            self.lease
                .settle_rotation_success_with_latency(crate::gateway::now_ms(), None);
            *self.idle = Some(self.bound);
        }
    }
}

fn socket_error(event: &Value, unaccepted_continuation: bool) -> Option<HostedUnknown> {
    let code = event
        .pointer("/error/code")
        .and_then(Value::as_str)
        .or_else(|| event["code"].as_str())?;
    let status = event.get("status");
    match code {
        crate::error_codes::WEBSOCKET_CONNECTION_LIMIT
            if status.is_none_or(|status| status.as_u64() == Some(400)) =>
        {
            Some(HostedUnknown::SocketConnectionLimit)
        }
        "previous_response_not_found"
            if unaccepted_continuation
                && status.is_none_or(|status| matches!(status.as_u64(), Some(400 | 404))) =>
        {
            Some(HostedUnknown::SocketPreviousResponseMissing)
        }
        _ => None,
    }
}

fn validate_warmup(
    kind: &str,
    response: &Value,
    observation: HostedStreamObservation,
    cache_prewarm: bool,
) -> Result<(), HostedExecutionError> {
    // Connection warmup may omit usage; explicit cache prewarm must confirm
    // zero output. Neither may emit output items.
    if !matches!(
        kind,
        "response.created"
            | "response.queued"
            | "response.in_progress"
            | "response.completed"
            | "response.failed"
    ) || response
        .get("output")
        .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        || response
            .pointer("/usage/output_tokens")
            .is_some_and(|v| !v.is_null() && v.as_u64() != Some(0))
        || response
            .pointer("/usage/output_tokens_details/reasoning_tokens")
            .is_some_and(|v| !v.is_null() && v.as_u64() != Some(0))
        || cache_prewarm
            && kind == "response.completed"
            && response
                .pointer("/usage/output_tokens")
                .and_then(Value::as_u64)
                != Some(0)
        || matches!(
            observation,
            HostedStreamObservation::Terminal {
                text_delta: true,
                ..
            }
        )
    {
        return Err(INVALID_RESPONSE);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn socket_errors_require_the_matching_code_status_and_turn_phase() {
        for nested in [false, true] {
            let error = |code: &str, status| {
                if nested {
                    json!({"type":"error","status":status,"error":{"code":code}})
                } else {
                    json!({"type":"error","status":status,"code":code})
                }
            };
            for status in [400, 404] {
                let missing = error("previous_response_not_found", status);
                assert_eq!(
                    socket_error(&missing, true),
                    Some(HostedUnknown::SocketPreviousResponseMissing)
                );
                assert_eq!(socket_error(&missing, false), None);
            }
            assert_eq!(
                socket_error(&error("previous_response_not_found", 503), true),
                None
            );
            let code = crate::error_codes::WEBSOCKET_CONNECTION_LIMIT;
            for unaccepted_continuation in [false, true] {
                assert_eq!(
                    socket_error(&error(code, 400), unaccepted_continuation),
                    Some(HostedUnknown::SocketConnectionLimit)
                );
                assert_eq!(
                    socket_error(&error(code, 429), unaccepted_continuation),
                    None
                );
            }
        }
    }
}
