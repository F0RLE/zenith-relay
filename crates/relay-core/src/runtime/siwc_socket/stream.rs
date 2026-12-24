use super::*;
use crate::usage::{
    SocketTiming, WebsocketReadDiagnostics, WebsocketStreamDetail, WebsocketStreamFailure,
};
use axum::body::Bytes;
use reqwest::ResponseBuilderExt;
use serde_json::Value;

// A tool-disabled delta must not release an inherited call, even if the
// upstream ignores tool_choice. Check fragments as well as terminal snapshots.
fn text_only_event(kind: &str, event: &Value) -> bool {
    let allowed = |item: &Value| matches!(item["type"].as_str(), Some("message" | "reasoning"));
    !kind.contains("_call")
        && event.get("item").is_none_or(allowed)
        && event["response"].get("output").is_none_or(|items| {
            items.is_null()
                || items
                    .as_array()
                    .is_some_and(|items| items.iter().all(allowed))
        })
}

impl PendingSocket {
    pub(crate) async fn send(mut self) -> Result<Response, AuthorizedRequestError> {
        let payload = std::mem::take(&mut self.plan.payload);
        let send_started = self.diagnostics.timing.as_ref().map(|_| Instant::now());
        let Ok(Ok(sent)) = tokio::time::timeout(
            Duration::from_secs(30),
            self.connection.socket.send_request(payload),
        )
        .await
        else {
            return Err(AuthorizedRequestError::WebsocketSend);
        };
        if let Some(payload) = self.payload_diagnostics.as_mut() {
            payload.socket_frame_bytes = self.plan.frame_bytes.as_ref().map(|frame| frame.parts);
            payload.socket_repeated_tools_bytes = self.plan.repeated_tools_bytes();
            payload.body_bytes = sent.body_bytes;
            payload.content_encoding = sent.content_encoding;
            payload.web_search_declared = self.plan.state.web_search_declared;
            payload.socket_previous_web_search_declared = self.plan.previous_web_search_declared;
        }
        let diagnostics = self.diagnostics.clone();
        let payload_diagnostics = self.payload_diagnostics.clone();
        let catalog_approval = self.catalog_approval.clone();
        let catalog_tools = self.plan.state.catalog_tools.clone();
        let url = self.url.clone();
        let reads = send_started.map(|_| Box::<WebsocketReadDiagnostics>::default());
        let initial = Some((self, reads, None));
        let stream = futures_util::stream::try_unfold(initial, move |state| async move {
            let Some((mut state, mut reads, mut last_read)) = state else {
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(None);
            };
            let offset = || send_started.map(|start| start.elapsed().as_millis() as u64);
            loop {
                // Match native generation: reasoning has no arbitrary idle
                // deadline. Dropping the downstream body cancels this read.
                let read_start = offset();
                let message = state
                    .connection
                    .socket
                    .next_observed()
                    .await
                    .ok_or(WebsocketStreamFailure::EofBeforeTerminal)??;
                // Timestamp decoded messages before JSON validation or downstream polling.
                if let (Some(reads), Some(start), Some(end)) = (&mut reads, read_start, offset()) {
                    reads.observe_read(last_read, start, end);
                    last_read = Some(end);
                }
                let text = match message {
                    Message::Text(text) => text,
                    Message::Ping(_) | Message::Pong(_) => {
                        tokio::time::timeout(CONNECT_TIMEOUT, state.connection.socket.flush())
                            .await
                            .map_err(|_| WebsocketStreamFailure::HeartbeatTimeout)?
                            .map_err(|_| WebsocketStreamFailure::HeartbeatFailed)?;
                        continue;
                    }
                    Message::Close { code, .. } => {
                        let detail = WebsocketStreamDetail::close(u16::from(code));
                        let _ = state.peer_close.set(detail);
                        return Err(detail.into());
                    }
                    Message::Binary(_) => {
                        return Err(WebsocketStreamFailure::UnexpectedFrame.into());
                    }
                };
                let event = crate::strict_json::parse(&text)
                    .map_err(|_| WebsocketStreamFailure::InvalidEventJson)?;
                let kind = event
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or(WebsocketStreamFailure::InvalidEventType)?;
                if !kind
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
                {
                    return Err(WebsocketStreamFailure::InvalidEventType.into());
                }
                if !state.accept_response_identity(&event)? {
                    continue;
                }
                if state.plan.state.catalog_disabled && !text_only_event(kind, &event) {
                    return Err(WebsocketStreamFailure::UnexpectedTextOnlyOutput.into());
                }
                let terminal = matches!(
                    kind,
                    "response.completed"
                        | "response.incomplete"
                        | "response.failed"
                        | "response.cancelled"
                        | "response.canceled"
                        | "error"
                );
                if let (Some(reads), Some(read_ms)) = (&mut reads, last_read) {
                    reads.observe_event(kind, &event, read_ms);
                }
                if terminal
                    && let (Some(timer), Some(reads), Some(terminal_ms)) =
                        (&state.diagnostics.timing, reads.take(), offset())
                {
                    let _ = timer.set(SocketTiming {
                        terminal_ms,
                        reads: *reads,
                    });
                }
                state
                    .completed_output
                    .validate_for_replay(&event, state.plan.source_model.as_deref());
                let bytes = Bytes::from(format!("event: {kind}\ndata: {event}\n\n"));
                if !terminal {
                    state.completed_output.observe(&event);
                    return Ok(Some((bytes, Some((state, reads, last_read)))));
                }
                state.lane.reset_reason = Some(if kind == "response.completed" {
                    ConnectionResetReason::UnprovenOutput
                } else {
                    ConnectionResetReason::ResponseFailed
                });
                if kind == "response.completed"
                    && let Some(response) = state
                        .completed_output
                        .finish(event.get("response").cloned(), state.response_id.as_deref())
                    && let Some(mut checkpoint) = state.plan.state.complete(&response)
                {
                    if checkpoint.can_attest_output()
                        && let Some(approval) = state.catalog_approval.as_ref()
                    {
                        approval.mark_complete_chain();
                    }
                    if let Some(proof) = checkpoint.reusable_catalog()
                        && let Some(approval) = state.catalog_approval.as_ref()
                    {
                        state.lane.pending_catalog = Some(PendingCatalogMemory {
                            proof,
                            approval: approval.clone(),
                        });
                    }
                    checkpoint.catalog_approval = state.catalog_approval;
                    state.connection.checkpoint = Some(checkpoint);
                    state.lane.touched = Instant::now();
                    state.lane.reset_reason = None;
                    state.lane.idle = Some(idle::IdleSocket::retain(state.connection));
                }
                return Ok(Some((bytes, None)));
            }
        });
        let mut response: Response = axum::http::Response::builder()
            .status(StatusCode::OK)
            .url(url)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(reqwest::Body::wrap_stream(stream))
            .expect("valid SIWC SSE response")
            .into();
        response.extensions_mut().insert(diagnostics);
        if let Some(payload) = payload_diagnostics {
            response.extensions_mut().insert(payload);
        }
        if let Some(approval) = catalog_approval {
            response.extensions_mut().insert(approval);
        }
        if !catalog_tools.is_empty() {
            response.extensions_mut().insert(catalog_tools);
        }
        Ok(response)
    }

    fn accept_response_identity(&mut self, event: &Value) -> Result<bool, WebsocketStreamFailure> {
        let mut observed = None;
        for id in [
            event.get("response_id"),
            event
                .get("response")
                .and_then(|response| response.get("id")),
        ]
        .into_iter()
        .flatten()
        {
            let id = id
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .ok_or(WebsocketStreamFailure::InvalidResponseId)?;
            if observed.replace(id).is_some_and(|first| first != id) {
                return Err(WebsocketStreamFailure::ResponseIdChanged);
            }
        }
        let Some(id) = observed else {
            return Ok(true);
        };
        // A late frame from the previous turn cannot own this stream or its replay state.
        if self
            .connection
            .checkpoint
            .as_ref()
            .is_some_and(|checkpoint| checkpoint.response_id == id)
        {
            return Ok(false);
        }
        if self
            .response_id
            .as_deref()
            .is_some_and(|expected| expected != id)
        {
            return Err(WebsocketStreamFailure::ResponseIdChanged);
        }
        self.response_id.get_or_insert_with(|| id.to_owned());
        Ok(true)
    }
}
