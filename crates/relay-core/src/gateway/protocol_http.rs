use super::errors::LocalGatewayError;
use crate::WireApi;
use crate::protocol::error_payload::{gemini_error, interactions_error, messages_http_error};
use axum::body::Body;
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, Response};
use serde_json::Value;

const MAX_ERROR_MESSAGE_CHARS: usize = 1_024;

/// Render a Relay-generated rejection without rewriting native upstream errors.
pub(super) async fn native_error_response(
    wire: WireApi,
    gateway_response: Response<Body>,
) -> Response<Body> {
    if !matches!(
        wire,
        WireApi::Messages | WireApi::Gemini | WireApi::GeminiInteractions
    ) || gateway_response
        .extensions()
        .get::<LocalGatewayError>()
        .is_none()
    {
        return gateway_response;
    }
    let (mut parts, response_body) = gateway_response.into_parts();
    let origin = parts
        .headers
        .get("x-zenith-relay-error-origin")
        .and_then(|origin_header| origin_header.to_str().ok())
        .and_then(|origin_text| origin_text.parse().ok())
        .unwrap_or(crate::ErrorOrigin::Relay);
    let payload = axum::body::to_bytes(response_body, MAX_ERROR_MESSAGE_CHARS * 8)
        .await
        .ok()
        .and_then(|body_bytes| serde_json::from_slice::<Value>(&body_bytes).ok());
    let error = payload.as_ref().and_then(|payload| payload.get("error"));
    let message = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .unwrap_or("request failed");
    let message = origin.prefix_message(
        &message
            .chars()
            .take(MAX_ERROR_MESSAGE_CHARS)
            .collect::<String>(),
    );
    parts.headers.remove(CONTENT_LENGTH);
    // These APIs also accept their native key header.
    parts.headers.remove(WWW_AUTHENTICATE);
    parts
        .headers
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str);
    let body = match wire {
        WireApi::Messages => {
            let id = parts
                .headers
                .get("x-zenith-relay-request-id")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
                .unwrap_or_else(super::request::request_id);
            let id_header = HeaderValue::from_str(&id).expect("validated or generated request ID");
            parts.headers.insert("request-id", id_header.clone());
            parts.headers.insert("x-zenith-relay-request-id", id_header);
            let detail = code.filter(|code| {
                matches!(
                    *code,
                    "enforced_spend_limit_reached" | "contract_spend_limit_reached"
                )
            });
            messages_http_error(parts.status.as_u16(), &message, detail, &id)
        }
        WireApi::Gemini => gemini_error(parts.status.as_u16(), &message),
        WireApi::GeminiInteractions => interactions_error(parts.status, code, &message),
        _ => unreachable!(),
    };
    Response::from_parts(parts, Body::from(body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::errors::api_error;
    use axum::{body::to_bytes, http::StatusCode};

    #[tokio::test]
    async fn hard_limits_keep_native_codes_and_disallow_immediate_retry() {
        use crate::error_codes::*;
        for (wire, category, path, expected) in [
            (
                WireApi::Messages,
                UPSTREAM_ENFORCED_SPEND_LIMIT,
                "/error/details/error_code",
                "enforced_spend_limit_reached",
            ),
            (
                WireApi::GeminiInteractions,
                UPSTREAM_DAILY_QUOTA,
                "/error/code",
                "quota_exceeded",
            ),
            (
                WireApi::Gemini,
                UPSTREAM_DAILY_QUOTA,
                "/error/status",
                "RESOURCE_EXHAUSTED",
            ),
            (
                WireApi::Responses,
                UPSTREAM_KEY_SPEND_LIMIT,
                "/error/code",
                "api_key_spend_limit_exceeded",
            ),
            (
                WireApi::ChatCompletions,
                UPSTREAM_PROJECT_SPEND_LIMIT,
                "/error/code",
                "project_spend_limit_exceeded",
            ),
        ] {
            let response = native_error_response(
                wire,
                api_error(
                    StatusCode::TOO_MANY_REQUESTS,
                    upstream_message(category),
                    category,
                ),
            )
            .await;
            assert_eq!(response.status(), 429);
            assert_eq!(response.headers()["x-should-retry"], "false");
            let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body.pointer(path).and_then(Value::as_str), Some(expected));
        }
    }

    #[tokio::test]
    async fn local_errors_keep_http_status_retry_metadata_and_the_client_schema() {
        for (wire, status, field, expected) in [
            (WireApi::Messages, 402, "/error/type", "billing_error"),
            (WireApi::Messages, 408, "/error/type", "timeout_error"),
            (WireApi::Messages, 409, "/error/type", "conflict_error"),
            (WireApi::Messages, 413, "/error/type", "request_too_large"),
            (WireApi::Messages, 504, "/error/type", "timeout_error"),
            (WireApi::Messages, 529, "/error/type", "overloaded_error"),
            (WireApi::Gemini, 429, "/error/status", "RESOURCE_EXHAUSTED"),
            (WireApi::Gemini, 408, "/error/status", "DEADLINE_EXCEEDED"),
            (WireApi::Gemini, 504, "/error/status", "DEADLINE_EXCEEDED"),
            (
                WireApi::GeminiInteractions,
                408,
                "/error/code",
                "deadline_exceeded",
            ),
            (
                WireApi::GeminiInteractions,
                416,
                "/error/code",
                "out_of_range",
            ),
            (
                WireApi::GeminiInteractions,
                429,
                "/error/code",
                "too_many_requests",
            ),
            (
                WireApi::GeminiInteractions,
                504,
                "/error/code",
                "deadline_exceeded",
            ),
        ] {
            let mut response = api_error(
                StatusCode::from_u16(status).unwrap(),
                "Synthetic rejection",
                "test",
            );
            response
                .headers_mut()
                .insert("retry-after", HeaderValue::from_static("3"));
            response
                .headers_mut()
                .insert("x-should-retry", HeaderValue::from_static("false"));
            let response = native_error_response(wire, response).await;
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()["retry-after"], "3");
            assert_eq!(response.headers()["x-should-retry"], "false");
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let payload: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                payload.pointer(field).and_then(Value::as_str),
                Some(expected)
            );
            if wire == WireApi::Gemini {
                assert_eq!(payload["error"]["code"], status);
            }
            assert_eq!(payload["error"]["message"], "Relay: Synthetic rejection");
        }
    }

    #[tokio::test]
    async fn local_gateway_errors_use_the_native_messages_envelope() {
        let response = native_error_response(
            WireApi::Messages,
            api_error(
                StatusCode::TOO_MANY_REQUESTS,
                "all eligible sources are cooling down",
                crate::error_codes::ALL_SOURCES_COOLING_DOWN,
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
        let request_id = response.headers()["request-id"]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(response.headers()["x-zenith-relay-request-id"], request_id);
        let response_bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let response_json: Value = serde_json::from_slice(&response_bytes).unwrap();
        assert_eq!(response_json["type"], "error");
        assert_eq!(response_json["error"]["type"], "rate_limit_error");
        assert_eq!(response_json["request_id"], request_id);
        assert_eq!(
            response_json["error"]["message"],
            "Relay: all eligible sources are cooling down"
        );
        assert!(response_json["error"].get("code").is_none());
    }

    #[tokio::test]
    async fn native_upstream_errors_are_preserved_verbatim() {
        let native_error_body = br#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens is required"}}"#;
        let response = Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .header(CONTENT_TYPE, "application/json")
            .header("request-id", "req_native")
            .body(Body::from(native_error_body.as_slice()))
            .unwrap();

        let response = native_error_response(WireApi::Messages, response).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()["request-id"], "req_native");
        let actual = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(actual.as_ref(), native_error_body);
    }
}
