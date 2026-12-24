use super::super::errors::{RateLimitBodyHint, native_request_id};
use super::emit_usage;
use crate::error_codes;
use crate::runtime::ExecutorRoute;
use crate::transport::{is_connection_header, is_credential_header, single_header};
use crate::{ErrorOrigin, GatewayRuntime, UsageEvent};
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use std::sync::Arc;
use std::time::Instant;
pub(in crate::gateway) type CompletionCallback =
    Arc<dyn Fn(&mut UsageEvent, Option<&str>, RateLimitBodyHint) + Send + Sync>;

pub(in crate::gateway) fn upstream_body_error_response(
    runtime: &GatewayRuntime,
    mut event: UsageEvent,
    started: Instant,
) -> Response<Body> {
    event.success = false;
    event.http_status = StatusCode::BAD_GATEWAY.as_u16();
    event.error_category = Some(error_codes::UPSTREAM_BODY.to_string());
    event.latency_ms = started.elapsed().as_millis() as u64;
    let origin = event.error_origin().unwrap_or(ErrorOrigin::Relay);
    let request_id = event.request_id.clone();
    emit_usage(runtime, event);
    let mut response = super::super::errors::api_error_with_origin_and_category(
        StatusCode::BAD_GATEWAY,
        error_codes::upstream_message(error_codes::UPSTREAM_BODY),
        error_codes::UPSTREAM_ERROR,
        error_codes::UPSTREAM_BODY,
        origin,
        Some(&request_id),
    );
    attach_retry_advice(&mut response, Some(false));
    response
}

pub(in crate::gateway) fn proxy_response(
    status: reqwest::StatusCode,
    upstream_headers: &reqwest::header::HeaderMap,
    response_body: Body,
) -> Response<Body> {
    let mut proxied_response = Response::builder()
        .status(status)
        .body(response_body)
        .unwrap();
    copy_safe_upstream_headers(proxied_response.headers_mut(), upstream_headers, true);
    proxied_response
}

pub(in crate::gateway) fn proxy_error_response(
    status: reqwest::StatusCode,
    upstream_headers: &reqwest::header::HeaderMap,
    error_body: &[u8],
    origin: ErrorOrigin,
    category: &str,
    request_id: Option<&str>,
    retry_advice: Option<bool>,
) -> Response<Body> {
    let origin = origin.for_category(category);
    let body = super::super::errors::prefix_error_body(error_body, origin);
    let mut proxied_response = if let Some(body) = body {
        let mut response = proxy_json_response(status, upstream_headers, Body::from(body));
        attach_error_diagnostics(&mut response, origin, category, request_id);
        response
    } else {
        let message = error_codes::definition(category)
            .and_then(|definition| definition.upstream)
            .map_or(
                "The upstream service returned an unreadable error.",
                |(_, text)| text,
            );
        let mut response = super::super::errors::api_error_with_origin_and_category(
            status, message, category, category, origin, request_id,
        );
        copy_safe_upstream_headers(response.headers_mut(), upstream_headers, false);
        response
    };
    let headers = proxied_response.headers_mut();
    for name in ["request-id", "x-request-id"] {
        if headers
            .get(name)
            .is_some_and(|value| !value.to_str().is_ok_and(native_request_id))
        {
            headers.remove(name);
        }
    }
    if headers.get("retry-after").is_some_and(|value| {
        !value.to_str().is_ok_and(|v| {
            let v = v.trim();
            (!v.is_empty() && v.bytes().all(|byte| byte.is_ascii_digit()))
                || httpdate::parse_http_date(v).is_ok()
        })
    }) {
        headers.remove("retry-after");
    }
    // Positive advice is only safe when confirmed by the execution policy.
    if headers.get("x-should-retry").is_some_and(|v| v != "false") {
        headers.remove("x-should-retry");
    }
    attach_retry_advice(&mut proxied_response, retry_advice);
    proxied_response
}

pub(in crate::gateway) fn attach_retry_advice(response: &mut Response<Body>, retry: Option<bool>) {
    if let Some(retry) = retry {
        response.headers_mut().insert(
            "x-should-retry",
            HeaderValue::from_static(if retry { "true" } else { "false" }),
        );
    }
}

pub(in crate::gateway) fn attach_error_diagnostics(
    outgoing_response: &mut Response<Body>,
    origin: ErrorOrigin,
    category: &str,
    request_id: Option<&str>,
) {
    let origin = origin.for_category(category);
    outgoing_response.headers_mut().insert(
        "x-zenith-relay-error-origin",
        HeaderValue::from_static(origin.as_str()),
    );
    if let Ok(category_header) = HeaderValue::from_str(category) {
        outgoing_response
            .headers_mut()
            .insert("x-zenith-relay-error-category", category_header);
    }
    if let Some(request_id) = request_id {
        attach_request_id(outgoing_response, request_id);
    }
}

pub(in crate::gateway) fn attach_stream_diagnostics(
    outgoing_response: &mut Response<Body>,
    origin: ErrorOrigin,
    request_id: &str,
) {
    outgoing_response.headers_mut().insert(
        "x-zenith-relay-upstream-origin",
        HeaderValue::from_static(origin.as_str()),
    );
    attach_request_id(outgoing_response, request_id);
}

pub(in crate::gateway) fn attach_request_id(
    outgoing_response: &mut Response<Body>,
    request_id: &str,
) {
    if let Some(request_id) = safe_request_id(request_id)
        && let Ok(request_id_header) = HeaderValue::from_str(request_id)
    {
        outgoing_response
            .headers_mut()
            .insert("x-zenith-relay-request-id", request_id_header);
    }
}

fn safe_request_id(request_id: &str) -> Option<&str> {
    let trimmed_request_id = request_id.trim();
    (!trimmed_request_id.is_empty()
        && trimmed_request_id.len() <= 128
        && trimmed_request_id.is_ascii()
        && !trimmed_request_id.chars().any(char::is_control))
    .then_some(trimmed_request_id)
}

pub(in crate::gateway) fn route_error_origin(route: &ExecutorRoute) -> ErrorOrigin {
    if route.account_id.is_some() {
        ErrorOrigin::Account
    } else {
        ErrorOrigin::Provider
    }
}

pub(in crate::gateway) fn proxy_sse_response(
    status: reqwest::StatusCode,
    upstream_headers: &reqwest::header::HeaderMap,
    stream_body: Body,
) -> Response<Body> {
    let mut proxied_response = Response::builder()
        .status(status)
        .body(stream_body)
        .unwrap();
    proxied_response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    copy_safe_upstream_headers(proxied_response.headers_mut(), upstream_headers, false);
    proxied_response
}

pub(in crate::gateway) fn proxy_json_response(
    status: reqwest::StatusCode,
    upstream_headers: &reqwest::header::HeaderMap,
    json_body: Body,
) -> Response<Body> {
    let mut proxied_response = Response::builder().status(status).body(json_body).unwrap();
    proxied_response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    copy_safe_upstream_headers(proxied_response.headers_mut(), upstream_headers, false);
    proxied_response
}

/// Copies only response metadata that a native client can safely use for
/// retries and diagnostics. Credentials, cookies, transport headers, and
/// provider server details are never reflected to the local client.
fn copy_safe_upstream_headers(
    target: &mut HeaderMap,
    upstream_headers: &reqwest::header::HeaderMap,
    include_content_type: bool,
) {
    for header_name in upstream_headers.keys() {
        let name = header_name.as_str();
        let allowed = (include_content_type && name == CONTENT_TYPE.as_str())
            || matches!(
                name,
                "cache-control"
                    | "retry-after"
                    | "request-id"
                    | "x-request-id"
                    | "x-should-retry"
                    | "openai-processing-ms"
            )
            || (name.starts_with("anthropic-ratelimit-")
                && !name.starts_with("anthropic-ratelimit-unified-"))
            || name.starts_with("x-ratelimit-");
        if !allowed || is_credential_header(name) || is_connection_header(upstream_headers, name) {
            continue;
        }
        let singleton = matches!(
            name,
            "content-type"
                | "retry-after"
                | "request-id"
                | "x-request-id"
                | "x-should-retry"
                | "openai-processing-ms"
        );
        if singleton && single_header(upstream_headers, name).is_none() {
            continue;
        }
        for value in upstream_headers.get_all(header_name) {
            target.append(header_name.clone(), value.clone());
        }
    }
}

#[cfg(test)]
#[test]
fn subscription_window_headers_do_not_leave_the_local_proxy() {
    let mut upstream = HeaderMap::new();
    upstream.insert(
        "anthropic-ratelimit-requests-limit",
        HeaderValue::from_static("42"),
    );
    upstream.insert(
        "anthropic-ratelimit-unified-5h-utilization",
        HeaderValue::from_static("0.6"),
    );
    upstream.insert(
        "anthropic-ratelimit-unified-overage-status",
        HeaderValue::from_static("private"),
    );
    for stream in [false, true] {
        let mut target = HeaderMap::new();
        copy_safe_upstream_headers(&mut target, &upstream, stream);
        assert_eq!(target.len(), 1);
        assert_eq!(target["anthropic-ratelimit-requests-limit"], "42");
    }
}
