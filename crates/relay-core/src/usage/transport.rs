use super::UsageTransport;
use crate::runtime::{
    AccountTransport, AuthorizedRequestError, AuthorizedResponse, ExecutorRoute,
    RouteAttemptContext,
};
use crate::transport::{content_media_type, is_event_stream_media_type};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use std::time::Instant;

mod payload;
mod server_timing;
mod socket_reads;
mod stream;
pub(crate) use payload::SiwcResponseTransport;
pub use payload::{
    FullRequestReason, RequestContentEncoding, RequestPayloadDiagnostics, RequestPayloadMode,
    SocketCacheBaseline, SocketCatalogWireChanges, SocketFrameBytes, SocketHistoryRejection,
    SocketInputBoundary, SocketInputComparison, SocketInputDifference, SocketMarkerChange,
    SocketOutputMismatch, SocketOutputReconciliation, SocketPublicInput, SocketReplayField,
    SocketReplayItemKind, SocketReplayValueKind, SocketRuntimeObservation, SocketRuntimeStart,
    SocketSettingsChange, SocketUnknownFieldChanges,
};
pub use server_timing::CodexServerTiming;
pub use socket_reads::WebsocketReadDiagnostics;
pub(crate) use socket_reads::{SocketTimer, SocketTiming};
pub use stream::StreamResponseDiagnostics;

/// Closed labels and counts from the prepared codec, never bodies, aliases,
/// schema text, tool results or continuation identifiers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolConversionDiagnostics {
    pub from: crate::WireApi,
    pub to: crate::WireApi,
    pub restored_native_turns: usize,
    pub callable_functions: usize,
    pub deferred_message_tools: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPreparationDiagnostics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion: Option<ProtocolConversionDiagnostics>,
    /// A predecessor was materialized locally, even if the final wire is native.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_replay: Option<bool>,
    /// SIWC request preparation omitted an unsupported client output-token cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siwc_output_limit_omitted: Option<bool>,
    /// True only for Relay's explicit text-summary bridge, not inferred from tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siwc_summary: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_ms: Option<u64>,
    /// Initial schema validation is a subset of body_ms, not an extra stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_validation_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_ms: Option<u64>,
    /// SIWC cache-context observation after catalog preparation, before encoding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_context_ms: Option<u64>,
    /// Final JSON encoding, separate from catalog work in new observations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serialization_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<AttachmentPreparationDiagnostics>,
    /// Opt-in prepared-context accounting after attachment resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_accounting_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentPreparationDiagnostics {
    /// Absent when no inline images require credential preparation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_ms: Option<u64>,
    pub staging_ms: u64,
    /// Wall time for concurrent resolution, including coalesced-upload waits.
    pub resolve_ms: u64,
    pub image_count: u64,
    pub file_references: u64,
    /// Successful physical uploads performed by this request.
    pub uploaded_images: u64,
    pub uploaded_bytes: u64,
    /// Inline images satisfied by cached or shared uploads.
    pub reused_images: u64,
}

/// Admission estimate and committed accounting, not process memory or usage.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeReplayPressure {
    pub excess_bytes: u64,
    pub packed_heads: u32,
    pub reclaimed_bytes: u64,
    /// Portion of reclaimed_bytes from packing the incoming snapshot last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming_saved_bytes: Option<u64>,
    /// Actual live heads lost to the byte limit during this insertion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_budget_evictions: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamSettlementDiagnostics {
    pub rotation_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_affinity_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_lock_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_scheduler_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_scheduler_ms: Option<u64>,
    /// Separate prompt write, only when not committed with the route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_store: Option<super::AffinityWriteTiming>,
    /// Present only when a joint transaction was attempted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_batch_failed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_affinity_ms: Option<u64>,
    /// Store time is part of route affinity and includes connection wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_store_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_store_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_store_phases: Option<super::AffinityBatchTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_store_rows: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_store_failed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_replay_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_replay_pressure: Option<NativeReplayPressure>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportDiagnostics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_http_status: Option<u16>,
    /// HTTP response status constructed at ingress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downstream_http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<TransportFailureKind>,
    /// Transport selected at dispatch.
    pub upstream: UsageTransport,
    pub mode: TransportMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<TransportFallbackReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<TransportResponseFormat>,
    /// Observed upstream response version, independent of client ingress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake_ms: Option<u64>,
    /// Native WS: false is selected-route setup before generation, true is reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_reused: Option<bool>,
    /// Age of the physical client WebSocket when this observation was emitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_websocket_age_ms: Option<u64>,
    /// Cancellation settled after the local hard deadline won, never inferred from age.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_websocket_limit_reached: Option<bool>,
    /// Local session acquisition wait; collected only with detailed diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_wait_ms: Option<u64>,
    /// SIWC: from the physical frame send to its terminal event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket_send_to_terminal_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket_reads: Option<Box<WebsocketReadDiagnostics>>,
    // Response headers can arrive before the stream has observed a terminal.
    #[serde(skip)]
    pub(crate) pending_socket_timer: Option<SocketTimer>,
    /// Why SIWC opened a fresh socket; bounded local state, not provider text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_reset_reason: Option<ConnectionResetReason>,
    /// New native WS attempt after authorization changed on the same candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reauth: Option<bool>,
    /// First HTTP response headers since the executor's dispatch clock started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_headers_ms: Option<u64>,
    /// Numeric counters at the selected API endpoint, not selection evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_rate_limits: Option<Box<crate::quota::ResponseRateLimits>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_response: Option<StreamResponseDiagnostics>,
    /// Selected-attempt preparation duration before the dispatch clock starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_preparation_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_preparation: Option<RequestPreparationDiagnostics>,
    /// Encoded HTTP body or WebSocket JSON text; excludes framing/TLS and delivery claims.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_payload: Option<RequestPayloadDiagnostics>,
    /// Observation only: explicit caller + dialog, independent of routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_tag: Option<String>,
    /// A different epoch proves a process boundary, not a successful restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_epoch: Option<String>,
    /// Raw upstream completion offset, before client translation/validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_response_ms: Option<u64>,
    /// First meaningful normalized SSE output offset; not client receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_first_output_ms: Option<u64>,
    /// First nonempty SSE body chunk yielded at HTTP ingress before settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_first_sse_chunk_ms: Option<u64>,
    /// Local cancellation boundary, not evidence of socket delivery or client intent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cancellation_phase: Option<ClientCancellationPhase>,
    /// Successful normalized response readiness offset; not client receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_response_ready_ms: Option<u64>,
    /// Local SSE settlement callback duration, before response readiness and usage emission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_settlement_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_settlement: Option<Box<StreamSettlementDiagnostics>>,
    /// Optional provider-reported values. Not additive Relay phases or cache-hit evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_server_timing: Option<CodexServerTiming>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientCancellationPhase {
    BeforeResponseHandoff,
    SseBeforeFirstYield,
    SseAfterFirstYield,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportFailureKind {
    Connection,
    Upstream,
    Local,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionResetReason {
    NewSession,
    MissingContext,
    SessionUnavailable,
    SessionWaitTimeout,
    ParallelExtraction,
    SessionCapacityExceeded,
    SessionEvicted,
    SessionExpired,
    CredentialChanged,
    AuthorizationChanged,
    ConnectionExpired,
    ConnectionClosed,
    WebSearchActivated,
    PendingFrame,
    HeartbeatFailed,
    ResponseInterrupted,
    ResponseFailed,
    UnprovenOutput,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    Native,
    ProtocolConversion,
    #[serde(rename = "bps", alias = "basis_points")]
    BasisPoints,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportFallbackReason {
    BasisPointsHttp,
    ProtocolConversion,
    WebsocketDisabled,
    WebsocketUnavailable,
    WebsocketSlowHandshake,
    ExistingHttpBridge,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportResponseFormat {
    Json,
    Sse,
    WebsocketFrames,
}

impl TransportDiagnostics {
    pub(crate) fn set_socket_timer(&mut self, timer: Option<&SocketTimer>) {
        let timing = timer.and_then(|timer| timer.get());
        self.pending_socket_timer = timer.filter(|_| timing.is_none()).cloned();
        self.record_socket_timing(timing);
    }

    pub(crate) fn record_socket_timing(&mut self, timing: Option<&SocketTiming>) {
        self.websocket_send_to_terminal_ms = timing.map(|t| t.terminal_ms);
        self.websocket_reads = timing.map(|t| Box::new(t.reads.clone()));
    }

    fn for_dispatch(upstream: UsageTransport, mode: TransportMode) -> Self {
        Self {
            upstream_http_status: None,
            downstream_http_status: None,
            failure_kind: None,
            upstream,
            mode,
            fallback_reason: None,
            response_format: None,
            http_version: None,
            handshake_ms: None,
            connection_reused: None,
            client_websocket_age_ms: None,
            client_websocket_limit_reached: None,
            session_wait_ms: None,
            websocket_send_to_terminal_ms: None,
            websocket_reads: None,
            pending_socket_timer: None,
            connection_reset_reason: None,
            reauth: None,
            response_headers_ms: None,
            response_rate_limits: None,
            stream_response: None,
            request_preparation_ms: None,
            request_preparation: None,
            request_payload: None,
            conversation_tag: None,
            process_epoch: None,
            upstream_response_ms: None,
            client_first_output_ms: None,
            client_first_sse_chunk_ms: None,
            client_cancellation_phase: None,
            client_response_ready_ms: None,
            stream_settlement_ms: None,
            stream_settlement: None,
            codex_server_timing: None,
        }
    }
}

impl RouteAttemptContext {
    pub(crate) fn transport(&self) -> Option<&TransportDiagnostics> {
        self.routing.as_ref()?.transport.as_ref()
    }

    pub(crate) fn transport_mut(&mut self) -> Option<&mut TransportDiagnostics> {
        self.routing.as_mut()?.transport.as_mut()
    }
}

impl ExecutorRoute {
    pub(crate) fn observe_authorized_dispatch(
        &mut self,
        result: &Result<AuthorizedResponse, AuthorizedRequestError>,
        started: Instant,
    ) {
        match result {
            Ok(upstream) => {
                self.observe_authorized_response(upstream, started.elapsed().as_millis() as u64);
            }
            Err(error) => self.observe_authorized_dispatch_failure(error),
        }
    }

    fn observe_authorized_dispatch_failure(&mut self, error: &AuthorizedRequestError) {
        if let Some(transport) = self.attempt.transport_mut() {
            if matches!(error, AuthorizedRequestError::WebsocketSend) {
                transport.upstream = UsageTransport::Websocket;
                transport.fallback_reason = None;
                transport.http_version = None;
                transport.upstream_http_status = None;
                transport.response_headers_ms = None;
                transport.response_format = Some(TransportResponseFormat::WebsocketFrames);
            }
            transport.failure_kind = match error {
                AuthorizedRequestError::Transport(error) if error.is_connect() => {
                    Some(TransportFailureKind::Connection)
                }
                #[cfg(all(feature = "desktop-transport", not(test)))]
                AuthorizedRequestError::TransportBoring { connect: true } => {
                    Some(TransportFailureKind::Connection)
                }
                AuthorizedRequestError::NotReplayable
                | AuthorizedRequestError::UnsupportedPartnerRequest
                | AuthorizedRequestError::DispatchBudgetExhausted
                | AuthorizedRequestError::ModelUnavailable
                | AuthorizedRequestError::ReasoningUnavailable => Some(TransportFailureKind::Local),
                _ => None,
            };
        }
    }

    pub(crate) fn observe_http_dispatch(&mut self, fallback: Option<TransportFallbackReason>) {
        if !self.diagnostics_enabled {
            return;
        }
        let mode = if self.account_transport == AccountTransport::ExcelBasisPoints {
            TransportMode::BasisPoints
        } else if self.adapter.is_passthrough() {
            TransportMode::Native
        } else {
            TransportMode::ProtocolConversion
        };
        let fallback_reason =
            (self.attempt.client_transport == UsageTransport::Websocket).then(|| match mode {
                TransportMode::BasisPoints => TransportFallbackReason::BasisPointsHttp,
                TransportMode::ProtocolConversion => TransportFallbackReason::ProtocolConversion,
                TransportMode::Native => {
                    fallback.unwrap_or(TransportFallbackReason::ExistingHttpBridge)
                }
            });
        if let Some(routing) = self.attempt.routing.as_mut() {
            routing.transport = Some(TransportDiagnostics {
                fallback_reason,
                ..TransportDiagnostics::for_dispatch(UsageTransport::Http, mode)
            });
        }
    }

    pub(crate) fn observe_request_preparation(
        &mut self,
        elapsed_ms: u64,
        preparation: RequestPreparationDiagnostics,
    ) {
        if let Some(transport) = self.attempt.transport_mut() {
            transport.request_preparation_ms.get_or_insert(elapsed_ms);
            transport.request_preparation.get_or_insert(preparation);
        }
    }

    fn observe_authorized_response(&mut self, upstream: &AuthorizedResponse, elapsed_ms: u64) {
        self.account_token_generation = upstream.account_token_generation;
        self.account_token_revision = upstream.authorization_incarnation.token_revision().cloned();
        self.observe_http_payload(&upstream.response);
        self.observe_http_response(upstream.response.headers(), elapsed_ms);
    }

    pub(crate) fn observe_http_response(&mut self, headers: &HeaderMap, elapsed_ms: u64) {
        let Some(transport) = self.attempt.transport_mut() else {
            return;
        };
        // SIWC wraps WebSocket events as SSE internally. Those synthetic
        // headers are not an observed HTTP response from the provider.
        if transport.upstream == UsageTransport::Websocket {
            return;
        }
        transport.response_headers_ms.get_or_insert(elapsed_ms);
        transport.response_format = response_format(headers);
        transport.response_rate_limits = if self.account_id.is_none()
            && matches!(transport.upstream_http_status, Some(200..=299 | 429))
        {
            crate::quota::ResponseRateLimits::read(
                &self.upstream_url,
                headers,
                crate::unix_time_ms(),
            )
            .map(Box::new)
        } else {
            None
        };
    }

    pub(crate) fn observe_websocket_dispatch(&mut self, handshake_ms: Option<u64>) {
        if !self.diagnostics_enabled {
            return;
        }
        if let Some(routing) = self.attempt.routing.as_mut() {
            routing.transport = Some(TransportDiagnostics {
                handshake_ms,
                connection_reused: Some(false),
                ..TransportDiagnostics::for_dispatch(
                    UsageTransport::Websocket,
                    TransportMode::Native,
                )
            });
        }
    }

    pub(crate) fn observe_websocket_handshake(
        &mut self,
        elapsed_ms: u64,
        upgraded: bool,
        reauth: bool,
    ) {
        self.observe_websocket_dispatch(Some(elapsed_ms));
        if let Some(transport) = self.attempt.transport_mut() {
            transport.reauth = Some(reauth);
        }
        if upgraded {
            self.observe_websocket_response();
        }
    }

    pub(crate) fn observe_websocket_response(&mut self) {
        if let Some(transport) = self.attempt.transport_mut() {
            transport.response_format = Some(TransportResponseFormat::WebsocketFrames);
        }
    }
}

fn response_format(headers: &HeaderMap) -> Option<TransportResponseFormat> {
    let media_type = content_media_type(headers)?;
    if is_event_stream_media_type(media_type) {
        Some(TransportResponseFormat::Sse)
    } else if media_type.eq_ignore_ascii_case("application/json")
        || media_type.to_ascii_lowercase().ends_with("+json")
    {
        Some(TransportResponseFormat::Json)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
