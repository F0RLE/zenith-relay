use super::super::stream::AdapterStreamBridge;
use super::{AdapterContinuationState, AdapterError, AdapterResult, TranslatedResponse};
use serde_json::Value;

/// One response codec result, independent of the selected upstream API.
#[derive(Clone, Debug)]
pub enum AdapterResponse {
    Translated(TranslatedResponse),
}

impl AdapterResponse {
    pub fn response_body(&self) -> &Value {
        let Self::Translated(response) = self;
        &response.response_body
    }

    pub fn response_id(&self) -> &str {
        let Self::Translated(response) = self;
        &response.response_id
    }

    pub fn translated_response(&self) -> &TranslatedResponse {
        let Self::Translated(response) = self;
        response
    }

    pub fn continuation(&self) -> Option<(&str, &AdapterContinuationState)> {
        let Self::Translated(response) = self;
        response
            .continuation
            .is_reusable()
            .then_some((response.response_id.as_str(), &response.continuation))
    }
}

/// Exactly two execution paths: native forwarding or the shared codecs.
#[derive(Clone, Debug)]
pub enum PreparedAdapterRequest {
    Native {
        upstream_body: Value,
    },
    Translated {
        request: Box<super::super::translation::TranslationRequest>,
    },
}

impl PreparedAdapterRequest {
    /// Validate a stateless native tool turn with the existing Interactions
    /// codec. The caller forwards the original wire, not the rendered reply.
    pub(crate) fn interaction_replay(
        context: super::AdapterRequestContext<'_>,
    ) -> AdapterResult<Self> {
        let wire = crate::WireApi::GeminiInteractions;
        if context.client_wire_api != wire || context.request["store"] != false {
            return Err(AdapterError::invalid_request());
        }
        let request = super::super::translation::TranslationRequest::prepare(context, wire, None)?;
        Ok(Self::Translated {
            request: Box::new(request),
        })
    }

    pub fn upstream_body(&self) -> &Value {
        match self {
            Self::Native { upstream_body } => upstream_body,
            Self::Translated { request } => request.upstream_body(),
        }
    }

    pub fn upstream_body_mut(&mut self) -> &mut Value {
        match self {
            Self::Native { upstream_body } => upstream_body,
            Self::Translated { request } => &mut request.upstream_body,
        }
    }

    pub const fn is_passthrough(&self) -> bool {
        matches!(self, Self::Native { .. })
    }

    pub const fn requires_bridge_headers(&self) -> bool {
        !self.is_passthrough()
    }
    pub const fn uses_local_continuation_state(&self) -> bool {
        !self.is_passthrough()
    }

    pub fn translate_response_bytes(self, bytes: &[u8]) -> AdapterResult<Option<AdapterResponse>> {
        if self.is_passthrough() {
            return Ok(None);
        }
        let upstream =
            serde_json::from_slice(bytes).map_err(|_| AdapterError::upstream_response_invalid())?;
        self.translate_response(&upstream)
    }

    pub(crate) fn translate_response(
        self,
        upstream: &Value,
    ) -> AdapterResult<Option<AdapterResponse>> {
        match self {
            Self::Native { .. } => Ok(None),
            Self::Translated { request } => request
                .translate(upstream)
                .map(AdapterResponse::Translated)
                .map(Some),
        }
    }

    pub fn into_stream_bridge(self) -> Option<AdapterStreamBridge> {
        match self {
            Self::Native { .. } => None,
            Self::Translated { request } => Some(AdapterStreamBridge::Translated(Box::new(
                super::super::translation::TranslationStream::new(*request),
            ))),
        }
    }
}
