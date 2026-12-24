use super::{
    PreservedUpstreamError, canonical_upstream_status, classify, classify_upstream_error_value,
    preserved_error_details, upstream_failure_status,
};
use crate::{error_codes, usage::UpstreamErrorDetails};
use axum::http::StatusCode;
use serde_json::Value;
use std::cell::OnceCell;

/// Delivery and retry have different requirements: a notice can be
/// displayed, but an ambiguous frame must not be forwarded as valid JSON.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(in crate::gateway) enum EventEvidence {
    #[default]
    Normal,
    Advisory,
    Ambiguous,
}

/// Shares the embedded status across classifications without scanning it for deltas.
pub(in crate::gateway) struct UpstreamEvent<'a> {
    pub(in crate::gateway) payload: &'a Value,
    error_envelope: bool,
    status: OnceCell<Option<StatusCode>>,
}

enum EventFailureKind {
    ProviderError,
    Lifecycle(&'static str),
}

impl<'a> UpstreamEvent<'a> {
    pub(in crate::gateway) fn new(payload: &'a Value) -> Self {
        let error_envelope = ["/error", "/response/error", "/body/error"]
            .into_iter()
            .any(|path| payload.pointer(path).is_some_and(|error| !error.is_null()));
        Self {
            payload,
            error_envelope,
            status: OnceCell::new(),
        }
    }

    pub(in crate::gateway) fn json_type(&self) -> Option<&str> {
        self.payload
            .get("type")
            .or_else(|| self.payload.get("event_type"))
            .and_then(Value::as_str)
    }

    pub(in crate::gateway) fn embedded_status(&self) -> Option<StatusCode> {
        *self
            .status
            .get_or_init(|| upstream_status_from_value(self.payload))
    }

    pub(in crate::gateway) fn failure_category(
        &self,
        event_type: Option<&str>,
    ) -> Option<&'static str> {
        Some(match self.failure_kind(event_type)? {
            EventFailureKind::ProviderError => self.classify_error(),
            EventFailureKind::Lifecycle(category) => category,
        })
    }

    pub(in crate::gateway) fn has_embedded_error(&self) -> bool {
        self.error_envelope
    }

    /// The route guard uses JSON `type` and embedded errors, not frame names.
    pub(in crate::gateway) fn has_payload_failure(&self) -> bool {
        self.failure_kind(self.payload.get("type").and_then(Value::as_str))
            .is_some()
    }

    fn failure_kind(&self, event_type: Option<&str>) -> Option<EventFailureKind> {
        if self.error_envelope {
            return Some(EventFailureKind::ProviderError);
        }
        let category = match event_type {
            Some("response.completed" | "response.done") => {
                match self
                    .payload
                    .pointer("/response/status")
                    .and_then(Value::as_str)
                {
                    Some("failed" | "cancelled" | "canceled") => error_codes::UPSTREAM_TERMINAL,
                    Some("incomplete") => error_codes::RESPONSE_INCOMPLETE,
                    Some("completed") | None => return None,
                    Some(_) => error_codes::STREAM_INVALID,
                }
            }
            Some("response.incomplete") => error_codes::RESPONSE_INCOMPLETE,
            Some("response.cancelled" | "response.canceled") => error_codes::UPSTREAM_CANCELLED,
            Some("response.failed" | "error") => return Some(EventFailureKind::ProviderError),
            _ => return None,
        };
        Some(EventFailureKind::Lifecycle(category))
    }

    /// Preservation uses the JSON type, not an SSE `event:` fallback.
    pub(in crate::gateway) fn preservation_category(
        &self,
        event_type: Option<&str>,
        category: Option<&'static str>,
    ) -> Option<&'static str> {
        let json_type = self.json_type();
        if self.error_envelope || json_type == event_type {
            category
        } else {
            self.failure_category(json_type)
        }
    }

    pub(in crate::gateway) fn canonical_failure_status(&self, category: &str) -> StatusCode {
        canonical_upstream_status(
            resolved_event_failure_status(self.embedded_status(), category),
            category,
        )
    }

    /// A legacy "Too many requests" notice is useful to the client, but
    /// it cannot establish that the upstream refused to start the turn.
    pub(in crate::gateway) fn evidence(&self, category: Option<&str>) -> EventEvidence {
        if category != Some(error_codes::UPSTREAM_RATE_LIMITED)
            || self.embedded_status().is_some_and(|s| !s.is_success())
        {
            return EventEvidence::Normal;
        }
        let error = classify::error_envelope(self.payload);
        if error["code"].is_null()
            && matches!(error["type"].as_str(), None | Some("error"))
            && error["status"] != "RESOURCE_EXHAUSTED"
        {
            EventEvidence::Advisory
        } else {
            EventEvidence::Normal
        }
    }

    /// Duplicate fields cannot grant a retry or a scoped limit. Keep at most
    /// the generic rate-limit diagnostic for clients that already handle 429.
    pub(in crate::gateway) fn ambiguous_failure_category(&self) -> &'static str {
        if self
            .embedded_status()
            .is_none_or(|status| status == StatusCode::TOO_MANY_REQUESTS)
            && classify::limit_category(self.payload) == Some(error_codes::UPSTREAM_RATE_LIMITED)
        {
            error_codes::UPSTREAM_RATE_LIMITED
        } else {
            error_codes::STREAM_INVALID
        }
    }

    pub(in crate::gateway) fn preserve_error(
        &self,
        category: &'static str,
        details: &UpstreamErrorDetails,
    ) -> Option<PreservedUpstreamError> {
        preserved_error_details(self.canonical_failure_status(category), category, details)
    }

    fn classify_error(&self) -> &'static str {
        let payload = self.payload;
        if let Some(status) = self.embedded_status().filter(|status| !status.is_success()) {
            return classify_upstream_error_value(status, payload).category;
        }
        if let Some(category) = classify::event_service_category(payload) {
            return category;
        }
        if let Some(category) = classify::provider_request_terminal_category(None, payload) {
            return category;
        }
        if let Some(category) = classify::limit_category(payload) {
            return category;
        }
        let assumed_status = if classify::session_budget_exceeded(payload) {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::BAD_GATEWAY
        };
        match classify_upstream_error_value(assumed_status, payload).category {
            error_codes::UPSTREAM_BAD_GATEWAY => classify::legacy_event_category(payload),
            category => category,
        }
    }
}

pub(in crate::gateway) fn resolved_event_failure_status(
    embedded_status: Option<StatusCode>,
    category: &str,
) -> StatusCode {
    embedded_status
        .filter(|status| !status.is_success())
        .unwrap_or_else(|| upstream_failure_status(category))
}

fn upstream_status_from_value(error_payload: &Value) -> Option<StatusCode> {
    let mut transport_status = None;
    [
        "/status",
        "/status_code",
        "/error/status",
        "/error/status_code",
        "/body/status",
        "/body/status_code",
        "/body/error/status",
        "/body/error/status_code",
        "/response/status",
        "/response/status_code",
        "/response/error/status",
        "/response/error/status_code",
    ]
    .into_iter()
    .filter_map(|path| error_payload.pointer(path))
    .find_map(|status_value| {
        let status = status_value
            .as_u64()
            .or_else(|| {
                status_value
                    .as_str()
                    .and_then(|status| status.trim().parse().ok())
            })
            .and_then(|status| u16::try_from(status).ok())
            .and_then(|status| StatusCode::from_u16(status).ok())?;
        // Preserve a successful wrapper for diagnostics only if no nested
        // failure (including a timeout) supplies the actual status.
        if status.is_success() {
            transport_status.get_or_insert(status);
            None
        } else {
            Some(status)
        }
    })
    .or_else(|| {
        let error = error_payload.get("error")?;
        let status = if error_payload.get("event_type").and_then(Value::as_str) == Some("error") {
            crate::protocol::interactions::error_status(error.get("code")?.as_str()?)?
        } else {
            // Google RPC REST errors carry the HTTP status as a numeric code.
            let kind = error.get("status")?.as_str()?;
            if kind.is_empty()
                || !kind
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
            {
                return None;
            }
            u16::try_from(error.get("code")?.as_u64()?).ok()?
        };
        StatusCode::from_u16(status).ok()
    })
    .or(transport_status)
}
