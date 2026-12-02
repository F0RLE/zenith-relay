use crate::protocol::error_payload::messages_http_error;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};
use axum::{Json, response::IntoResponse};

pub(in crate::gateway) fn error_response(
    status: StatusCode,
    message: &str,
    code: Option<&str>,
    request_id: Option<&str>,
) -> Response<Body> {
    let generated;
    let request_id = if let Some(id) = request_id {
        id
    } else {
        generated = crate::gateway::request::request_id();
        &generated
    };
    let mut response = (
        status,
        Json(messages_http_error(
            status.as_u16(),
            message,
            code,
            request_id,
        )),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response.headers_mut().insert("request-id", value);
    }
    response
        .headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
    crate::gateway::response::attach_error_diagnostics(
        &mut response,
        crate::ErrorOrigin::Relay,
        code.unwrap_or(crate::error_codes::INVALID_REQUEST),
        Some(request_id),
    );
    response
}
