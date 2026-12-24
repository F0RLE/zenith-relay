use super::*;
use crate::ErrorOrigin;
use crate::error_codes;

pub(crate) fn cooldown_error(
    retry_at_ms: u64,
    failure: Option<&AttemptFailure>,
    reason: CooldownReason,
    origin: ErrorOrigin,
    request_id: Option<&str>,
) -> Response<Body> {
    if let Some(category) = reason.blocking_category() {
        // A local pause is not a provider reset time. Only carry a verified
        // upstream Retry-After (applied by the caller on the original refusal).
        return api_error_with_origin_and_category(
            upstream_failure_status(category),
            upstream_failure_message(category),
            category,
            category,
            origin,
            request_id,
        );
    }
    let seconds = retry_at_ms
        .saturating_sub(now_ms())
        .saturating_add(999)
        .checked_div(1_000)
        .unwrap_or_default()
        .max(1);
    // Mixed pauses describe the pool, not the last account's explicit
    // refusal. Never infer a quota error from a local pause alone.
    let report_limit = reason.is_rate_limit()
        || (origin == ErrorOrigin::Account
            && failure.is_some_and(AttemptFailure::is_siwc_quota_refusal));
    let mut error_response = if report_limit {
        failure
            .filter(|failure| failure.category == error_codes::UPSTREAM_QUOTA_EXHAUSTED)
            .map_or_else(
                || {
                    api_error_with_origin(
                        StatusCode::TOO_MANY_REQUESTS,
                        "All eligible sources are paused. Respect Retry-After before trying again.",
                        error_codes::ALL_SOURCES_COOLING_DOWN,
                        ErrorOrigin::Relay,
                        request_id,
                    )
                },
                |failure| {
                    api_error_with_origin_and_category(
                        failure.status,
                        failure.message,
                        failure.category,
                        failure.category,
                        origin,
                        request_id,
                    )
                },
            )
    } else {
        api_error_with_origin(
            StatusCode::SERVICE_UNAVAILABLE,
            "all eligible sources are temporarily unavailable",
            error_codes::ALL_SOURCES_TEMPORARILY_UNAVAILABLE,
            ErrorOrigin::Relay,
            request_id,
        )
    };
    if let Ok(retry_after_header) = HeaderValue::from_str(&seconds.to_string()) {
        error_response
            .headers_mut()
            .insert(RETRY_AFTER, retry_after_header);
    }
    error_response
}

pub(crate) fn api_error(status: StatusCode, message: &str, code: &str) -> Response<Body> {
    api_error_with_origin(status, message, code, ErrorOrigin::Relay, None)
}

pub(crate) fn api_error_with_origin(
    status: StatusCode,
    message: &str,
    code: &str,
    origin: ErrorOrigin,
    request_id: Option<&str>,
) -> Response<Body> {
    api_error_with_origin_and_category(status, message, code, code, origin, request_id)
}

pub(crate) fn api_error_with_origin_and_category(
    status: StatusCode,
    message: &str,
    code: &str,
    category: &str,
    origin: ErrorOrigin,
    request_id: Option<&str>,
) -> Response<Body> {
    api_error_with_parameter(status, message, code, category, origin, request_id, None)
}

pub(crate) fn api_error_with_parameter(
    status: StatusCode,
    message: &str,
    code: &str,
    category: &str,
    origin: ErrorOrigin,
    request_id: Option<&str>,
    parameter: Option<&str>,
) -> Response<Body> {
    let origin = origin.for_category(category);
    let message = origin.prefix_message(message);
    let code = api_error_code(code);
    let error_type = api_error_type(status, code);
    let mut error_response = (
        status,
        Json(json!({
            "error": {
                "message": message,
                "type": error_type,
                "code": code,
                "param": parameter,
                "zenith_relay": {
                    "origin": origin.as_str(),
                    "category": category,
                    "request_id": request_id,
                },
            }
        })),
    )
        .into_response();
    super::super::response::attach_error_diagnostics(
        &mut error_response,
        origin,
        category,
        request_id,
    );
    if error_codes::is_billing_or_provider_limit(category) {
        super::super::response::attach_retry_advice(&mut error_response, Some(false));
    }
    error_response.extensions_mut().insert(LocalGatewayError(
        error_codes::definition(category).map(|entry| entry.code),
    ));
    error_response
}

pub(crate) fn prefix_error_value(error_payload: &mut Value, origin: ErrorOrigin) -> bool {
    super::native::sanitize_envelope(error_payload, origin, true)
}

/// Some clients show only `message` and ignore structured error metadata.
/// The caller supplies an ID validated by `UpstreamErrorDetails`.
pub(super) fn message_with_request_id(message: &str, request_id: Option<&str>) -> String {
    match request_id {
        Some(request_id) if !message.contains(request_id) => {
            format!("{} Request ID: {request_id}", message.trim_end())
        }
        _ => message.to_string(),
    }
}

/// Only forward a recognizable JSON rejection. In particular, an HTML edge
/// page, malformed JSON or a binary body must not become a client response.
pub(crate) fn prefix_error_body(response_body: &[u8], origin: ErrorOrigin) -> Option<Vec<u8>> {
    // Re-encoding duplicate fields would turn the last code into an
    // apparently unambiguous refusal for a downstream client or Relay.
    let mut payload = crate::strict_json::parse_slice(response_body).ok()?;
    super::native::sanitize_envelope(&mut payload, origin, false);
    if ![
        "/error",
        "/response/error",
        "/body/error",
        "/errors/0/message",
        "/message",
        "/detail",
        "/error_description",
        "/code",
    ]
    .iter()
    .any(|path| {
        payload.pointer(path).is_some_and(|value| match value {
            Value::Object(fields) => !fields.is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Null => false,
            _ => true,
        })
    }) {
        return None;
    }
    serde_json::to_vec(&payload).ok()
}

pub(crate) fn api_error_type(status: StatusCode, code: &str) -> &'static str {
    error_codes::public_type(status.as_u16(), code)
}

pub(crate) fn api_error_code(code: &str) -> &str {
    error_codes::public_code(code)
}
