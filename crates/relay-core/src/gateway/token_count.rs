//! Native, non-generating token counts on routes with tokenizer support.

use super::auth::authorize_local_client;
use super::errors::{api_error, api_error_with_origin_and_category};
use crate::protocol::token_counts::{native_input_token_count, native_input_token_count_url};
use crate::runtime::{
    AdmissionRoute, AuthenticatedKey, AuthorizationDispatch, AuthorizationIdentityPolicy,
    ExecutorRoute,
};
use crate::scheduler::rotation::{
    AttemptObservation, ExecutionObservation, HealthObservation, RotationOperation,
    SharedRequestBudget,
};
use crate::transport::{is_connection_header, single_header};
use crate::{GatewayRuntime, WireApi, error_codes};
use axum::body::Body;
use axum::extract::State;
use axum::http::{
    HeaderMap, Request, Response, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER},
};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const MAX_COUNT_RESPONSE_BYTES: usize = 256 * 1024;
const COUNT_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(test)]
mod tests;

pub(super) async fn messages(
    State(runtime): State<Arc<GatewayRuntime>>,
    request: Request<Body>,
) -> Response<Body> {
    super::protocol_http::native_error_response(
        WireApi::Messages,
        count(runtime, request, WireApi::Messages, None).await,
    )
    .await
}

pub(super) async fn gemini(
    runtime: Arc<GatewayRuntime>,
    request: Request<Body>,
    model: &str,
) -> Response<Body> {
    super::protocol_http::native_error_response(
        WireApi::Gemini,
        count(
            runtime,
            request,
            WireApi::Gemini,
            Some(model.strip_prefix("models/").unwrap_or(model)),
        )
        .await,
    )
    .await
}

async fn count(
    runtime: Arc<GatewayRuntime>,
    request: Request<Body>,
    protocol: WireApi,
    path_model: Option<&str>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let key = match authorize_local_client(&runtime, &parts.headers, protocol) {
        Ok(key) => key,
        Err(error) => return error.response(),
    };
    let (body, _charge) = match super::request_body::read_json_object(&parts.headers, body).await {
        Ok((body, charge)) => (Value::Object(body), charge),
        Err(error) => return *error,
    };
    if protocol == WireApi::Messages && body.get("thread").is_some_and(|value| !value.is_null()) {
        return invalid_request("count_tokens requires the full conversation without thread");
    }
    let model = path_model.or_else(|| body.get("model").and_then(Value::as_str));
    let Some(model) = model.filter(|model| crate::is_valid_model_id(model)) else {
        return invalid_request("model must be a valid non-empty identifier");
    };
    if body.get("stream").is_some()
        || body
            .get("model")
            .is_some_and(|value| value.as_str().is_none_or(|value| !same_model(value, model)))
        || (protocol == WireApi::Gemini
            && body
                .pointer("/generateContentRequest/model")
                .is_some_and(|value| value.as_str().is_none_or(|value| !same_model(value, model))))
    {
        return invalid_request(
            "token counting is non-streaming and all supplied models must match the requested model",
        );
    }
    if protocol == WireApi::Gemini
        && (body
            .get("generateContentRequest")
            .is_some_and(|value| !value.is_object())
            || (body.get("generateContentRequest").is_some() && body.get("contents").is_some()))
    {
        return invalid_request("use contents or an object generateContentRequest, not both");
    }
    let Some(resolved_model) = runtime.resolve_model(&key, model) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "model is not available in this managed pool",
            error_codes::MODEL_NOT_FOUND,
        );
    };
    match tokio::time::timeout(
        COUNT_TIMEOUT,
        execute(
            &runtime,
            &key,
            protocol,
            &resolved_model,
            body,
            &parts.headers,
        ),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => api_error(
            StatusCode::GATEWAY_TIMEOUT,
            "token counting timed out",
            error_codes::UPSTREAM_GATEWAY_TIMEOUT,
        ),
    }
}

fn same_model(value: &str, model: &str) -> bool {
    value
        .strip_prefix("models/")
        .unwrap_or(value)
        .eq_ignore_ascii_case(model)
}

fn invalid_request(message: &str) -> Response<Body> {
    api_error(
        StatusCode::BAD_REQUEST,
        message,
        error_codes::INVALID_REQUEST,
    )
}

fn upstream_error(status: StatusCode, message: &str, code: &str) -> Response<Body> {
    api_error_with_origin_and_category(
        status,
        message,
        code,
        code,
        crate::ErrorOrigin::Provider,
        None,
    )
}

fn native_route(route: &ExecutorRoute, protocol: WireApi) -> bool {
    route.account_id.is_none()
        && route.client_wire_api == protocol
        && route.adapter.is_passthrough()
}

fn count_url(route: &ExecutorRoute, protocol: WireApi) -> Option<url::Url> {
    native_input_token_count_url(protocol, route.upstream_url.clone())
}

async fn execute(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    protocol: WireApi,
    model: &str,
    mut body: Value,
    headers: &HeaderMap,
) -> Response<Body> {
    let routes = runtime.configured_executor_routes(key, model, &[protocol], false);
    let eligible: HashSet<_> = routes
        .iter()
        .filter(|route| native_route(route, protocol) && count_url(route, protocol).is_some())
        .map(|route| route.candidate_id.clone())
        .collect();
    if eligible.is_empty() {
        return api_error(
            StatusCode::NOT_IMPLEMENTED,
            "token counting requires a native API source with the requested counting endpoint; account transports and cross-protocol estimates are not supported",
            error_codes::TOKEN_COUNT_UNSUPPORTED,
        );
    }
    let excluded: HashSet<_> = routes
        .into_iter()
        .map(|route| route.candidate_id)
        .filter(|id| !eligible.contains(id))
        .collect();
    let budget = SharedRequestBudget::for_incoming_request(runtime.request_dispatch_budget());
    let Some((_, lease)) = runtime
        .select_and_reserve_route(
            AdmissionRoute {
                key,
                model,
                protocols: &[protocol],
                tried: &excluded,
                response_affinity: None,
                operation: RotationOperation::Metadata,
            },
            None,
            super::now_ms(),
            &budget,
        )
        .await
    else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no native token-counting source is currently available",
            error_codes::NO_ELIGIBLE_SOURCE,
        );
    };
    let route = runtime
        .executor_routes(
            lease.candidate_id(),
            model,
            &key.scope_snapshot(),
            &[protocol],
            false,
        )
        .into_iter()
        .find(|route| native_route(route, protocol));
    let Some(route) = route else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "token-counting source is no longer available",
            error_codes::NO_ELIGIBLE_SOURCE,
        );
    };
    let Some(url) = count_url(&route, protocol) else {
        return api_error(
            StatusCode::NOT_IMPLEMENTED,
            "token-counting endpoint is unavailable",
            error_codes::TOKEN_COUNT_UNSUPPORTED,
        );
    };
    if protocol == WireApi::Messages {
        body["model"] = Value::String(route.source_model.clone());
    } else {
        body.as_object_mut()
            .expect("validated object")
            .remove("model");
        if let Some(request) = body.get_mut("generateContentRequest") {
            request["model"] = Value::String(format!("models/{}", route.source_model));
        }
    }
    let mut forwarded = if protocol == WireApi::Messages {
        super::request::forwarded_messages_headers(headers)
    } else {
        super::request::forwarded_bridge_gemini_headers(headers)
    };
    if crate::providers::claude::is_messages_endpoint(&route.upstream_url) {
        crate::providers::claude::Generation::for_count(&body).apply(&mut forwarded);
    }
    let request = runtime
        .request_client(&route.candidate_id)
        .post(url)
        .headers(route.upstream_headers.clone())
        .headers(forwarded)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .body(serde_json::to_vec(&body).expect("validated JSON"));
    let upstream = runtime
        .send_authorized_request_for_route(
            &route,
            key,
            request,
            AuthorizationDispatch {
                client_version: None,
                identity_policy: AuthorizationIdentityPolicy::PreserveUpstream,
                turn_scope: None,
                budget: Some(&budget),
                lease: Some(&lease),
                usage_event: None,
            },
            None,
        )
        .await;
    let response = match upstream {
        Ok(upstream) => response(upstream.response, protocol).await,
        Err(crate::runtime::AuthorizedRequestError::UnsupportedPartnerRequest) => {
            invalid_request("unsupported native token-counting request")
        }
        Err(_) => upstream_error(
            StatusCode::BAD_GATEWAY,
            "token-counting upstream request failed",
            error_codes::UPSTREAM_ERROR,
        ),
    };
    if lease.has_dispatched() {
        let _ = lease.settle_rotation(
            AttemptObservation {
                execution: if response.status().is_success() {
                    ExecutionObservation::committed()
                } else {
                    ExecutionObservation::unknown()
                },
                // Tokenizer and generation health are separate observations.
                health: HealthObservation::Unknown,
            },
            super::now_ms(),
        );
    }
    // No generation usage event, continuation binding or health success is created.
    response
}

async fn response(upstream: reqwest::Response, protocol: WireApi) -> Response<Body> {
    let status = upstream.status();
    let headers = upstream.headers().clone();
    if !status.is_success() {
        // Never echo an upstream error body: it can contain prompt text or credentials.
        let (category, body_delay) = if status == StatusCode::TOO_MANY_REQUESTS {
            let body = super::errors::read_error_body(upstream).await;
            (
                body.as_ref()
                    .and_then(super::errors::limit_category)
                    .unwrap_or(error_codes::UPSTREAM_RATE_LIMITED),
                body.as_ref().and_then(super::errors::google_retry_ms),
            )
        } else if status == StatusCode::GATEWAY_TIMEOUT
            || status == StatusCode::INTERNAL_SERVER_ERROR
                && super::errors::read_error_body(upstream)
                    .await
                    .as_ref()
                    .and_then(super::errors::event_service_category)
                    == Some(error_codes::UPSTREAM_GATEWAY_TIMEOUT)
        {
            (error_codes::UPSTREAM_GATEWAY_TIMEOUT, None)
        } else if status == StatusCode::REQUEST_TIMEOUT {
            (error_codes::UPSTREAM_REQUEST_TIMEOUT, None)
        } else {
            (error_codes::UPSTREAM_ERROR, None)
        };
        let mut response = if matches!(
            category,
            error_codes::UPSTREAM_REQUEST_TIMEOUT | error_codes::UPSTREAM_GATEWAY_TIMEOUT
        ) {
            upstream_error(status, "Token counting timed out.", category)
        } else if category == error_codes::UPSTREAM_ERROR {
            upstream_error(
                status,
                if status.is_server_error() {
                    "The token counting service failed."
                } else {
                    "The service rejected the token count request."
                },
                category,
            )
        } else {
            upstream_error(
                super::errors::upstream_failure_status(category),
                error_codes::upstream_message(category),
                category,
            )
        };
        if let Some(retry_after) = single_header(&headers, RETRY_AFTER.as_str())
            .filter(|_| !is_connection_header(&headers, RETRY_AFTER.as_str()))
            .filter(|_| {
                crate::transport::retry_after_ms(&headers, std::time::SystemTime::now()).is_some()
            })
        {
            response
                .headers_mut()
                .insert(RETRY_AFTER, retry_after.clone());
        }
        if let Some(delay) = body_delay
            && crate::transport::retry_after_ms(response.headers(), std::time::SystemTime::now())
                .is_none_or(|header| header < delay)
        {
            response
                .headers_mut()
                .insert(RETRY_AFTER, delay.div_ceil(1000).into());
        }
        return response;
    }
    match crate::catalog_io::response_json(upstream, MAX_COUNT_RESPONSE_BYTES).await {
        Ok(body) if native_input_token_count(protocol, &body).is_some() => {
            super::response::proxy_response(
                status,
                &headers,
                Body::from(serde_json::to_vec(&body).expect("validated JSON")),
            )
        }
        _ => upstream_error(
            StatusCode::BAD_GATEWAY,
            "upstream returned an invalid token count",
            error_codes::TOKEN_COUNT_RESPONSE_INVALID,
        ),
    }
}
