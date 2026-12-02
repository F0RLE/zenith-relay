use super::{bearer, request_header};
use crate::auth::browser;
use axum::{
    Json,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use uuid::Uuid;
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{MESSAGES_THREAD_BETA, MESSAGES_VERSION, gemini_error, messages_http_error},
};

pub(super) fn credential(wire: WireApi, headers: &HeaderMap) -> Option<&str> {
    match wire {
        WireApi::Messages if !headers.contains_key("x-goog-api-key") => {
            if headers.contains_key("x-api-key") {
                (!headers.contains_key(header::AUTHORIZATION))
                    .then(|| browser::one(headers, "x-api-key"))
                    .flatten()
            } else {
                bearer(headers)
            }
        }
        WireApi::Gemini
            if !headers.contains_key(header::AUTHORIZATION)
                && !headers.contains_key("x-api-key") =>
        {
            browser::one(headers, "x-goog-api-key")
        }
        WireApi::Responses => bearer(headers),
        _ => None,
    }
}

pub(super) fn valid_version(wire: WireApi, headers: &HeaderMap) -> bool {
    wire != WireApi::Messages
        || (browser::one(headers, "anthropic-version") == Some(MESSAGES_VERSION)
            && (!headers.contains_key("anthropic-beta")
                || (browser::one(headers, "anthropic-beta") == Some(MESSAGES_THREAD_BETA)
                    && !headers.contains_key("anthropic-workspace-id")
                    && !headers.contains_key("anthropic-user-profile-id"))))
}

pub(super) fn refusal(
    wire: WireApi,
    status: u16,
    code: &'static str,
    id: Option<Uuid>,
) -> Response {
    let mut r = failure(wire, status, code, id);
    r.headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
    if status == 401 && wire != WireApi::Gemini {
        r.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    r
}

pub(super) fn read_busy(wire: WireApi) -> Response {
    crate::http::retry_soon(failure(wire, 429, "relay_capacity", None))
}

pub(super) fn read_unavailable(wire: WireApi) -> Response {
    failure(wire, 503, "relay_unavailable", None)
}

fn failure(wire: WireApi, status: u16, code: &'static str, id: Option<Uuid>) -> Response {
    // Claude exposes a diagnostic ID even when there is no accounting record.
    let diagnostic = (wire == WireApi::Messages).then(|| id.unwrap_or_else(Uuid::new_v4));
    let mut response = (
        StatusCode::from_u16(status).unwrap(),
        Json(error_payload(wire, status, code, diagnostic.or(id))),
    )
        .into_response();
    if let Some(id) = id {
        request_header(&mut response, id);
    }
    if let Some(id) = diagnostic {
        messages_request_id(&mut response, id);
    }
    response
}

pub(super) fn set_request_id(wire: WireApi, response: &mut Response, id: Uuid) {
    request_header(response, id);
    if wire == WireApi::Messages {
        messages_request_id(response, id);
    }
}

pub(super) fn messages_request_id(response: &mut Response, id: Uuid) {
    response.headers_mut().insert(
        "request-id",
        HeaderValue::from_str(&id.to_string()).unwrap(),
    );
}

pub(super) fn error_payload(
    wire: WireApi,
    status: u16,
    code: &'static str,
    id: Option<Uuid>,
) -> Value {
    match wire {
        WireApi::Messages => {
            let id = id.unwrap_or_else(Uuid::new_v4).to_string();
            messages_http_error(
                status,
                code,
                code.starts_with("thread_").then_some(code),
                &id,
            )
        }
        WireApi::Gemini => gemini_error(status, code),
        _ => json!({"error":{"type":"relay_error","code":code,"message":code}}),
    }
}
