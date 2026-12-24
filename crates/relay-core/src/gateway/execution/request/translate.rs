use super::super::basis_points::response::stream::emit_completed_events;
use super::super::basis_points::{PreparedClientRequest, synthetic_stream};
use super::prelude::*;
use crate::TranslatedResponse;

#[derive(Clone, Copy)]
pub(super) enum ClientRendering {
    Json,
    ResponsesStream,
    Compact { stream: bool },
}

pub(super) enum ClientWireBody {
    Json(Vec<u8>),
    ResponsesStream(Vec<u8>),
    CompactStream(Vec<u8>),
}

enum ClientDocument {
    Native(Value),
    Adapted(AdapterResponse),
}

impl ClientDocument {
    fn json(&self) -> &Value {
        match self {
            Self::Native(body) => body,
            Self::Adapted(response) => response.response_body(),
        }
    }
}

pub(super) struct CompletedClientResponse {
    document: ClientDocument,
    // A bridged summary is delivered as a checkpoint, but continuation still
    // uses the adapter's original completed turn.
    compacted: Option<Value>,
    pub(super) wire: ClientWireBody,
}

impl CompletedClientResponse {
    pub(super) fn json(&self) -> &Value {
        self.compacted
            .as_ref()
            .unwrap_or_else(|| self.document.json())
    }

    pub(super) fn translation(&self) -> Option<&TranslatedResponse> {
        match &self.document {
            ClientDocument::Native(_) => None,
            ClientDocument::Adapted(response) => Some(response.translated_response()),
        }
    }
}

/// Translate the parsed document once. Native JSON retains its wire bytes;
/// rewritten JSON is encoded only for JSON delivery.
pub(super) fn translate_completed_response(
    adapter: PreparedAdapterRequest,
    upstream: Value,
    mut original: Option<Vec<u8>>,
    basis_points: Option<&PreparedClientRequest>,
    rendering: ClientRendering,
) -> Result<CompletedClientResponse, AdapterError> {
    let response = match basis_points {
        Some(request) => {
            original = None;
            request.translate_value(upstream)?
        }
        None => upstream,
    };
    let (adapted, stream) = if matches!(rendering, ClientRendering::ResponsesStream) {
        let (adapter_response, encoded) = render_responses_stream(adapter, &response)?;
        (adapter_response, Some(encoded))
    } else {
        (adapter.translate_response(&response)?, None)
    };
    let mut document = match adapted {
        Some(adapted) => {
            original = None;
            ClientDocument::Adapted(adapted)
        }
        None => ClientDocument::Native(response),
    };
    let compacted = if matches!(rendering, ClientRendering::Compact { .. }) {
        original = None;
        match &mut document {
            ClientDocument::Native(body) => {
                crate::protocol::wrap_compaction_response(body)?;
                None
            }
            ClientDocument::Adapted(adapted) => {
                let mut body = adapted.response_body().clone();
                crate::protocol::wrap_compaction_response(&mut body)?;
                Some(body)
            }
        }
    } else {
        None
    };
    let delivered = compacted.as_ref().unwrap_or_else(|| document.json());
    let wire = if let Some(stream) = stream {
        ClientWireBody::ResponsesStream(stream)
    } else if matches!(rendering, ClientRendering::Compact { stream: true }) {
        ClientWireBody::CompactStream(synthetic_stream(delivered)?)
    } else {
        ClientWireBody::Json(match original {
            Some(bytes) => bytes,
            None => serde_json::to_vec(delivered)
                .map_err(|_| AdapterError::upstream_response_invalid())?,
        })
    };
    Ok(CompletedClientResponse {
        document,
        compacted,
        wire,
    })
}

/// A BPS/SIWC JSON reply still uses the ordinary Responses stream adapter.
fn render_responses_stream(
    adapter: PreparedAdapterRequest,
    response: &Value,
) -> Result<(Option<AdapterResponse>, Vec<u8>), AdapterError> {
    let Some(mut bridge) = adapter.into_stream_bridge() else {
        return Ok((None, synthetic_stream(response)?));
    };
    emit_completed_events(response, |event| bridge.push_responses_event(event))?;
    bridge.finish();
    let completed = bridge
        .take_completed()
        .ok_or_else(AdapterError::upstream_stream_invalid)?;
    let mut encoded = Vec::new();
    while let Some(event) = bridge.pop_output() {
        encoded.extend_from_slice(&event);
    }
    Ok((Some(AdapterResponse::Translated(completed)), encoded))
}
