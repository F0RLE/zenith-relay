use super::super::events::inspect_event;
use super::super::*;
use super::terminal::{finish_incomplete, finish_terminal};
use super::{BridgeState, LiveBridge};
use crate::gateway::errors::{EventEvidence, RejectionBody, UpstreamEvent};
use crate::gateway::served_model::served_model_mismatch;

pub(super) struct UpstreamPayload {
    delta: Option<crate::gateway::streaming::FastResponseDelta>,
    json: Option<Value>,
    output: FrameOutput,
    terminal: EventTerminal,
}

pub(super) struct ObservedPayload {
    payload: UpstreamPayload,
    delivery: DeliveryPolicy,
}

/// Buffered setup retains the original wire data, not decoded JSON.
pub(super) struct SetupFrame {
    message: Message,
    delivery: DeliveryPolicy,
}

struct DeliveryPolicy {
    model_mismatch: bool,
    visible_output: bool,
}

impl UpstreamPayload {
    pub(super) fn parse(bytes: &[u8]) -> Self {
        Self::decode(bytes, false)
    }

    pub(super) fn parse_startup(bytes: &[u8]) -> Self {
        Self::decode(bytes, true)
    }

    fn decode(bytes: &[u8], startup: bool) -> Self {
        let delta = crate::gateway::streaming::fast_response_delta_json(bytes);
        // Startup recovery needs the full event to prove there was no
        // generation. The fast delta still governs ordinary forwarding.
        let json = if startup || delta.is_none() {
            serde_json::from_slice(bytes).ok()
        } else {
            None
        };
        let (output, terminal) = if let Some(payload) = json.as_ref() {
            let (output, mut terminal) = inspect_event(payload);
            if terminal.outcome == Some(TerminalOutcome::Failure)
                && crate::strict_json::validate_slice(bytes).is_err()
            {
                terminal.error_category =
                    Some(UpstreamEvent::new(payload).ambiguous_failure_category());
                terminal.evidence = EventEvidence::Ambiguous;
                terminal.body_hint = Default::default();
                terminal.headers.clear();
                terminal.deactivated_workspace = false;
                terminal.status = None;
                terminal.upstream_error = None;
            }
            (output, terminal)
        } else {
            let terminal = EventTerminal {
                // A malformed frame is not proof of pre-execution rejection.
                generation_evidence: startup,
                ..EventTerminal::default()
            };
            (FrameOutput::default(), terminal)
        };
        Self {
            delta,
            json,
            output,
            terminal,
        }
    }

    pub(super) fn terminal(&self) -> &EventTerminal {
        &self.terminal
    }

    fn take_forward_terminal(&mut self) -> EventTerminal {
        let mut terminal = std::mem::take(&mut self.terminal);
        if terminal.outcome == Some(TerminalOutcome::Success) {
            terminal.response = self
                .json
                .as_mut()
                .and_then(Value::as_object_mut)
                .and_then(|event| event.remove("response"));
        }
        terminal
    }

    pub(super) fn is_empty_incomplete(&self) -> bool {
        self.json.as_ref().is_some_and(|payload| {
            let kind = payload.get("type").and_then(Value::as_str);
            kind == Some("response.incomplete")
                && is_empty_responses_terminal(payload, self.output.semantic, 0)
        })
    }

    fn serves_rejected_model(&self, expected: &str) -> bool {
        self.delta.is_none()
            && !self.terminal.payload_failure
            && self
                .json
                .as_ref()
                .is_some_and(|payload| served_model_mismatch(payload, expected))
    }

    fn is_response(&self) -> bool {
        self.delta.is_some()
            || self
                .json
                .as_ref()
                .and_then(|payload| payload.get("type"))
                .and_then(Value::as_str)
                .is_some_and(|event_type| event_type.starts_with("response."))
    }

    fn visible_output(&self) -> bool {
        // A reconnect must not replay unknown or malformed frames seen by the client.
        self.delta.is_some()
            || self
                .json
                .as_ref()
                .is_none_or(|payload| visible_output_value(payload, Some(self.output)))
    }

    pub(super) fn observe(self, state: &mut BridgeState) -> ObservedPayload {
        let delivery = DeliveryPolicy {
            model_mismatch: state.in_flight.as_ref().is_some_and(|in_flight| {
                in_flight.route.account_id.is_some()
                    && self.serves_rejected_model(&in_flight.route.source_model)
            }),
            visible_output: self.visible_output(),
        };
        match (&self.delta, &self.json) {
            (Some(delta), _) => record_fast_response_delta(state, delta),
            (None, Some(payload)) => observe_parsed_event(payload, self.output, state),
            (None, None) => {
                if let Some(in_flight) = state.in_flight.as_mut() {
                    in_flight.native_replay_capture.mark_unmaterialized();
                }
            }
        }
        ObservedPayload {
            payload: self,
            delivery,
        }
    }

    pub(super) async fn forward(self, bridge: &mut LiveBridge<'_>, message: Message) -> bool {
        // Late response frames cannot acquire an owner after their turn ended.
        if bridge.bridge_state.in_flight.is_none() && self.is_response() {
            return true;
        }
        self.observe(bridge.bridge_state)
            .forward(bridge, message, None)
            .await
    }
}

impl ObservedPayload {
    pub(super) fn terminal(&self) -> &EventTerminal {
        self.payload.terminal()
    }

    pub(super) fn rejection_body<'a>(&'a self, bytes: &'a [u8]) -> Option<RejectionBody<'a>> {
        if self.terminal().outcome != Some(TerminalOutcome::Failure) {
            return None;
        }
        self.payload
            .json
            .as_ref()
            .map(|json| RejectionBody::from_json(bytes, json))
    }

    pub(super) fn into_terminal(mut self) -> EventTerminal {
        self.payload.take_forward_terminal()
    }

    pub(super) fn rejects_selected_model(&self, runtime: &GatewayRuntime) -> bool {
        self.delivery.rejects_selected_model(runtime)
    }

    pub(super) fn into_setup(self, message: Message) -> SetupFrame {
        debug_assert!(self.terminal().outcome.is_none());
        SetupFrame {
            message,
            delivery: self.delivery,
        }
    }

    pub(super) async fn forward(
        self,
        bridge: &mut LiveBridge<'_>,
        message: Message,
        settled_failure: Option<FailureState>,
    ) -> bool {
        let Self {
            mut payload,
            delivery,
        } = self;
        let terminal = payload.take_forward_terminal();
        let state = &bridge.bridge_state;
        let replacement = prefix_websocket_error_payload(
            payload,
            &terminal,
            state.upstream_origin,
            state.request_id(),
            state.request_stream_id(),
        );
        let message = match (message, replacement) {
            (Message::Text(text), Some(bytes)) => {
                Message::Text(String::from_utf8(bytes).map_or(text, Into::into))
            }
            (Message::Binary(_), Some(bytes)) => Message::Binary(bytes.into()),
            (message, _) => message,
        };
        if !delivery.send(bridge, message).await {
            return false;
        }
        finish_terminal(
            bridge.runtime,
            bridge.bridge_state,
            terminal,
            settled_failure,
        );
        true
    }
}

impl SetupFrame {
    pub(super) async fn forward(self, bridge: &mut LiveBridge<'_>) -> bool {
        self.delivery.send(bridge, self.message).await
    }
}

impl DeliveryPolicy {
    fn rejects_selected_model(&self, runtime: &GatewayRuntime) -> bool {
        self.model_mismatch && runtime.block_degraded_routes_enabled()
    }

    async fn send(self, bridge: &mut LiveBridge<'_>, message: Message) -> bool {
        let state = &mut *bridge.bridge_state;
        // Recheck the live policy when sending a frame that waited in setup.
        if self.rejects_selected_model(bridge.runtime) {
            reject_degraded_upstream_message(bridge.downstream, bridge.runtime, state).await;
            return false;
        }
        if self.visible_output
            && let Some(in_flight) = state.in_flight.as_mut()
        {
            in_flight.client_visible_output = true;
        }
        if send_message(bridge.downstream, message).await.is_err() {
            finish_incomplete(bridge.runtime, state, error_codes::CLIENT_CANCELLED);
            return false;
        }
        true
    }
}

/// Returns a replacement only when an error envelope actually needs rewriting.
fn prefix_websocket_error_payload(
    payload: UpstreamPayload,
    terminal: &EventTerminal,
    origin: crate::ErrorOrigin,
    request_id: Option<&str>,
    stream_id: Option<&str>,
) -> Option<Vec<u8>> {
    if terminal.evidence == EventEvidence::Ambiguous {
        let failure = GatewayFailure::classified(
            StatusCode::BAD_GATEWAY,
            error_codes::STREAM_INVALID,
            origin,
        );
        let event = super::super::failure::gateway_error_event(&failure, request_id, stream_id);
        return Some(event.to_string().into_bytes());
    }
    if !matches!(
        terminal.outcome,
        Some(TerminalOutcome::Failure | TerminalOutcome::Incomplete)
    ) {
        return None;
    }
    if payload.delta.is_some() {
        return None;
    }
    let mut event_payload = payload.json?;
    let category = terminal
        .error_category
        .unwrap_or(error_codes::UPSTREAM_TERMINAL);
    let origin = origin.for_category(category);
    if !super::super::super::errors::prefix_error_value(&mut event_payload, origin) {
        return None;
    }
    serde_json::to_vec(&event_payload).ok()
}

pub(super) async fn reject_oversized_upstream_message(bridge: &mut LiveBridge<'_>) {
    let state = &mut *bridge.bridge_state;
    let request_id = state.request_id().map(str::to_owned);
    let stream_id = state.request_stream_id().map(str::to_owned);
    let can_send_error = state.can_send_gateway_error();
    finish_incomplete(bridge.runtime, state, error_codes::STREAM_EVENT_TOO_LARGE);
    if can_send_error {
        send_gateway_error(
            bridge.downstream,
            &GatewayFailure::message_too_large(state.upstream_origin),
            request_id.as_deref(),
            stream_id.as_deref(),
        )
        .await;
    }
}

async fn reject_degraded_upstream_message(
    downstream: &mut WebSocket,
    runtime: &GatewayRuntime,
    state: &mut BridgeState,
) {
    let request_id = state.request_id().map(str::to_owned);
    let stream_id = state.request_stream_id().map(str::to_owned);
    // Output may already have reached the client. End this response and
    // retain its owner; do not reconnect and replay it.
    if let Some(in_flight) = state.in_flight.as_mut() {
        in_flight.client_visible_output = true;
    }
    finish_terminal(
        runtime,
        state,
        EventTerminal {
            outcome: Some(TerminalOutcome::Failure),
            status: Some(StatusCode::NOT_FOUND),
            error_category: Some(error_codes::UPSTREAM_ROUTE_DEGRADED),
            ..EventTerminal::default()
        },
        None,
    );
    send_gateway_error(
        downstream,
        &GatewayFailure::classified(
            StatusCode::NOT_FOUND,
            error_codes::UPSTREAM_ROUTE_DEGRADED,
            state.upstream_origin,
        ),
        request_id.as_deref(),
        stream_id.as_deref(),
    )
    .await;
}

fn record_fast_response_delta(
    state: &mut BridgeState,
    delta: &crate::gateway::streaming::FastResponseDelta,
) {
    let Some(in_flight) = state.in_flight.as_mut() else {
        return;
    };
    in_flight
        .native_replay_capture
        .observe_response_delta(delta.output_index);
    if delta.nonempty_text && in_flight.event.ttft_ms.is_none() {
        in_flight.event.ttft_ms = Some(in_flight.started.elapsed().as_millis() as u64);
    }
}

#[cfg(test)]
pub(in crate::gateway::websocket) fn visible_output_payload(upstream_frame: &[u8]) -> bool {
    UpstreamPayload::parse(upstream_frame).visible_output()
}

pub(in crate::gateway::websocket) fn visible_output_value(
    event_payload: &Value,
    output: Option<FrameOutput>,
) -> bool {
    let event_type = event_payload.get("type").and_then(Value::as_str);
    let output = output.unwrap_or_else(|| FrameOutput::classify(event_payload, event_type));
    // Unknown events remain visible for replay safety, not for timing.
    output.semantic
        || !output.compaction
            && !matches!(
                event_type,
                Some(
                    "response.created"
                        | "response.in_progress"
                        | "response.queued"
                        | "codex.rate_limits"
                        | "codex.response.metadata"
                )
            )
}

pub(super) fn observe_upstream_timing(upstream_frame: &[u8], state: &mut BridgeState) {
    if let Ok(payload) = serde_json::from_slice::<Value>(upstream_frame)
        && payload["type"] == "responsesapi.websocket_timing"
        && let Some(in_flight) = state.in_flight.as_mut()
    {
        observe_timing_notification(&payload, in_flight);
    }
}

fn observe_timing_notification(payload: &Value, in_flight: &mut super::InFlight) {
    if in_flight.route.account_id.is_some()
        && in_flight.route.account_transport == crate::runtime::AccountTransport::NativeResponses
        && crate::runtime::catalog_hints::native_codex_responses_url(&in_flight.route.upstream_url)
        && let Some(transport) = in_flight
            .event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
    {
        transport.observe_codex_server_timing(payload, in_flight.response_id.as_deref());
    }
}

fn observe_parsed_event(event_payload: &Value, output: FrameOutput, state: &mut BridgeState) {
    let event_type = event_payload.get("type").and_then(Value::as_str);
    if let Some(in_flight) = state.in_flight.as_mut() {
        // A timing notification is not a response event. In particular, a late
        // notification must never replace the active response's identity.
        if event_type == Some("responsesapi.websocket_timing") {
            observe_timing_notification(event_payload, in_flight);
            return;
        }
        if let Some(transport) = in_flight
            .event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
        {
            transport
                .stream_response
                .get_or_insert_default()
                .observe_reasoning(
                    event_payload,
                    in_flight.started.elapsed().as_millis() as u64,
                );
        }
        in_flight
            .native_replay_capture
            .observe_event(event_payload, Some(output));
        in_flight
            .tool_call_capture
            .observe(event_payload, WireApi::Responses);
        in_flight
            .event
            .tool_use
            .observe_stream_payload(event_payload);
        in_flight.event.observe_response_metadata(event_payload);
        if output.delta && in_flight.event.ttft_ms.is_none() {
            in_flight.event.ttft_ms = Some(in_flight.started.elapsed().as_millis() as u64);
        }
        apply_stream_usage(
            &mut in_flight.event,
            &mut in_flight.usage_snapshot,
            find_usage(event_payload),
        );
        if in_flight.response_id.is_none()
            && event_type.is_some_and(|kind| kind.starts_with("response."))
            && let Some(response_id) = super::super::super::response::response_id(event_payload)
        {
            in_flight.response_id = Some(response_id.to_string());
        }
    }
}

#[cfg(test)]
mod tests;
