use super::{Key, request_header};
use crate::auth::browser;
use axum::{
    Json,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::HostedServiceIssue;
use zenith_relay_core::{
    InferenceKeyHeaders, WireApi,
    gateway::hosted::{
        MESSAGES_DEFAULT_VERSION, MESSAGES_THREAD_BETA, MESSAGES_VERSION, gemini_error,
        messages_http_error,
    },
};

mod public_message;
pub(super) use public_message::explanation;

pub(super) fn client_key(wire: WireApi, headers: &HeaderMap) -> Option<Key> {
    Key::parse(InferenceKeyHeaders::for_protocol(wire).read(headers)?)
}

pub(super) fn valid_version(wire: WireApi, headers: &HeaderMap) -> bool {
    if wire != WireApi::Messages {
        return true;
    }
    let version = browser::one(headers, "anthropic-version");
    let beta = browser::one(headers, "anthropic-beta");
    matches!(version, Some(MESSAGES_VERSION | MESSAGES_DEFAULT_VERSION))
        && (!headers.contains_key("anthropic-beta") || beta.is_some())
        && (beta != Some(MESSAGES_THREAD_BETA) || version == Some(MESSAGES_VERSION))
        && !headers.contains_key("anthropic-workspace-id")
        && !headers.contains_key("anthropic-user-profile-id")
}

pub(super) fn refusal(
    wire: WireApi,
    status: u16,
    code: &'static str,
    id: Option<Uuid>,
) -> Response {
    refusal_with_issue(wire, status, code, id, None)
}

pub(super) fn refusal_with_issue(
    wire: WireApi,
    status: u16,
    code: &'static str,
    id: Option<Uuid>,
    issue: Option<HostedServiceIssue>,
) -> Response {
    let mut r = failure(wire, status, code, id, issue);
    r.headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
    if status == 401 && !matches!(wire, WireApi::Gemini | WireApi::GeminiInteractions) {
        r.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    if status == 429 && code == "relay_capacity" && id.is_none() && issue.is_none() {
        return crate::http::retry_soon(r);
    }
    r
}

pub(super) fn read_busy(wire: WireApi) -> Response {
    crate::http::retry_soon(failure(wire, 429, "relay_capacity", None, None))
}

pub(super) fn read_unavailable(wire: WireApi) -> Response {
    failure(wire, 503, "relay_unavailable", None, None)
}

fn failure(
    wire: WireApi,
    status: u16,
    code: &'static str,
    id: Option<Uuid>,
    issue: Option<HostedServiceIssue>,
) -> Response {
    // Claude exposes a diagnostic ID even when there is no accounting record.
    let diagnostic = (wire == WireApi::Messages).then(|| id.unwrap_or_else(Uuid::new_v4));
    let mut response = (
        StatusCode::from_u16(status).unwrap(),
        Json(error_payload(wire, status, code, diagnostic.or(id), issue)),
    )
        .into_response();
    if let Some(issue) = issue {
        response.extensions_mut().insert(issue);
    }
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
    issue: Option<HostedServiceIssue>,
) -> Value {
    let message = explanation(code, issue);
    // For Messages and GenerateContent the existing SDK contract uses
    // error.message as the service code. Keep it machine-readable.
    let mut payload = match wire {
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
        WireApi::GeminiInteractions => return json!({"error":{"code":code,"message":message}}),
        _ => return json!({"error":{"type":"relay_error","code":code,"message":message}}),
    };
    payload["error"]["relay_message"] = message.into();
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_capacity_before_reservation_gets_the_short_retry_hint() {
        let local = refusal(WireApi::Messages, 429, "relay_capacity", None);
        assert_eq!(local.headers()[header::RETRY_AFTER], "1");
        let reserved = refusal(
            WireApi::Messages,
            429,
            "relay_capacity",
            Some(Uuid::new_v4()),
        );
        assert!(!reserved.headers().contains_key(header::RETRY_AFTER));
    }

    #[test]
    fn messages_threads_require_the_thread_version_and_unambiguous_headers() {
        let valid = |headers: &HeaderMap| valid_version(WireApi::Messages, headers);
        let mut headers = HeaderMap::new();
        assert!(!valid(&headers));
        for version in [MESSAGES_DEFAULT_VERSION, MESSAGES_VERSION] {
            headers.insert("anthropic-version", HeaderValue::from_static(version));
            assert!(valid(&headers));
            headers.insert(
                "anthropic-beta",
                HeaderValue::from_static(MESSAGES_THREAD_BETA),
            );
            assert_eq!(valid(&headers), version == MESSAGES_VERSION);
            headers.append("anthropic-beta", HeaderValue::from_static("other"));
            assert!(!valid(&headers));
            headers.remove("anthropic-beta");
        }
        headers.append(
            "anthropic-version",
            HeaderValue::from_static(MESSAGES_VERSION),
        );
        assert!(!valid(&headers));
    }

    #[tokio::test]
    async fn service_issues_keep_uncertainty_and_never_blame_the_customer_key() {
        let id = Uuid::new_v4();
        for wire in [
            WireApi::Responses,
            WireApi::Messages,
            WireApi::ChatCompletions,
            WireApi::Gemini,
            WireApi::GeminiInteractions,
        ] {
            for (issue, reason) in [
                (HostedServiceIssue::Access, "denied access"),
                (HostedServiceIssue::Timeout, "timed out"),
                (HostedServiceIssue::Billing, "billing restriction"),
                (HostedServiceIssue::Budget, "spending limit"),
                (HostedServiceIssue::Daily, "daily quota"),
                (HostedServiceIssue::Limit, "request limit"),
            ] {
                let reply =
                    refusal_with_issue(wire, 503, "relay_outcome_pending", Some(id), Some(issue));
                assert_eq!(reply.status(), 503);
                assert_eq!(reply.headers()["x-should-retry"], "false");
                assert_eq!(reply.headers()["x-request-id"], id.to_string());
                assert_eq!(reply.extensions().get::<HostedServiceIssue>(), Some(&issue));
                let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let error = &body["error"];
                let field = if matches!(wire, WireApi::Messages | WireApi::Gemini) {
                    assert_eq!(error["message"], "relay_outcome_pending");
                    "relay_message"
                } else {
                    assert_eq!(error["code"], "relay_outcome_pending");
                    "message"
                };
                let text = error[field].as_str().unwrap();
                assert!(text.contains(reason) && text.contains("may have run"));
                assert!(!text.contains("your key"));
            }
        }
    }

    #[test]
    fn timeouts_distinguish_generation_from_token_counting() {
        for status in [408, 504] {
            let issue = HostedServiceIssue::from_status(status);
            assert_eq!(issue, Some(HostedServiceIssue::Timeout));
            let stream = explanation("relay_upstream_failed", issue);
            assert!(stream.contains("timed out") && stream.contains("partial"));
            assert_eq!(
                explanation("relay_count_upstream_failure", issue),
                "The wait for a response timed out."
            );
        }
    }

    #[test]
    fn image_refusals_describe_the_released_hold_not_a_guessed_input_error() {
        for status in [400, 401, 403, 404, 422, 429] {
            let issue = HostedServiceIssue::from_status(status);
            let message = explanation("relay_image_rejected", issue);
            assert!(message.contains("hold was released"));
            assert!(!message.contains("options"));
            if matches!(status, 401 | 403) {
                assert!(message.contains("denied access"));
            }
        }
    }

    #[tokio::test]
    async fn refusals_keep_machine_fields_and_explain_uncertain_execution() {
        let id = Uuid::new_v4();
        let code = "relay_outcome_pending";
        for wire in [
            WireApi::Responses,
            WireApi::ChatCompletions,
            WireApi::GeminiInteractions,
            WireApi::Messages,
            WireApi::Gemini,
        ] {
            let reply = refusal(wire, 503, code, Some(id));
            assert_eq!(reply.status(), 503);
            assert_eq!(reply.headers()["x-request-id"], id.to_string());
            assert_eq!(reply.headers()["x-should-retry"], "false");
            let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let error = &body["error"];
            let message = if matches!(wire, WireApi::Messages | WireApi::Gemini) {
                assert_eq!(error["message"], code);
                if wire == WireApi::Messages {
                    assert_eq!(body["request_id"], id.to_string());
                    assert!(error.get("details").is_none());
                } else {
                    assert_eq!(error["code"], 503);
                    assert_eq!(error["status"], "UNAVAILABLE");
                }
                &error["relay_message"]
            } else {
                assert_eq!(error["code"], code);
                &error["message"]
            };
            assert!(message.as_str().unwrap().contains("may have run"));
        }
    }
}
