use super::super::auth::authorize_local_client;
use super::super::continuation::{
    RESPONSE_CONTINUATION_UNAVAILABLE_CODE, RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
    is_retired_response_id,
};
use super::super::errors::api_error;
use super::super::execution::{
    AccountExecution, RoutedCompactionRequest, execute_account_endpoint,
    execute_routed_responses_request,
};
use super::super::request_body::{JsonInput, read_json_object};
use super::CODEX_RESPONSES_LITE_HEADER;
use super::normalization::{
    normalize_compact_account_request, validate_responses_lite_parallel_tool_calls,
};
use crate::error_codes;
use crate::runtime::AuthenticatedKey;
use crate::{GatewayRuntime, WireApi};
use axum::body::Body;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use serde_json::{Map, Value};
use std::sync::Arc;

pub(in crate::gateway) async fn responses_compact(
    State(runtime): State<Arc<GatewayRuntime>>,
    request: Request<Body>,
) -> Response<Body> {
    let (headers, key, (mut request_fields, _charge)) =
        match read_account_request(&runtime, request).await {
            Ok(request_fields) => request_fields,
            Err(error_response) => return *error_response,
        };
    if request_fields
        .get("previous_response_id")
        .and_then(Value::as_str)
        .is_some_and(is_retired_response_id)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
            RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
        );
    }
    if request_fields
        .get("stream")
        .is_some_and(|stream| stream != false)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "streaming is not supported for compact responses",
            error_codes::INVALID_REQUEST,
        );
    }
    let Some(requested_model) = request_fields
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(str::to_string)
    else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "model must be a non-empty string",
            error_codes::INVALID_REQUEST,
        );
    };
    let resolved_model = resolved_account_model(&runtime, &key, &requested_model);
    let Some(resolved_model) = resolved_model else {
        return execute_routed_compaction(runtime, headers, request_fields).await;
    };
    let responses_lite = headers.get(CODEX_RESPONSES_LITE_HEADER).cloned();
    if responses_lite.is_some()
        && let Err(message) = validate_responses_lite_parallel_tool_calls(
            request_fields.get("parallel_tool_calls"),
            false,
        )
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            message,
            error_codes::INVALID_REQUEST,
        );
    }
    // The endpoint is ChatGPT-specific. Keep eligibility with the request and
    // read the mutable retry setting in the execution loop.
    let wait_for_candidate_availability = true;
    normalize_compact_account_request(&mut request_fields, responses_lite.is_some());
    execute_account_endpoint(AccountExecution {
        runtime,
        key,
        request: Value::Object(request_fields),
        requested_model,
        resolved_model,
        client_headers: headers,
        endpoint: AccountEndpoint::Compact,
        responses_lite,
        rewrite_model: true,
        wait_for_candidate_availability,
        request_origin: None,
    })
    .await
}

/// Compact for every non-account model. ChatGPT accounts keep their native
/// endpoint above. A bridged route turns the trigger into a text summary and
/// a Relay checkpoint; a native Responses route receives the trigger itself.
async fn execute_routed_compaction(
    runtime: Arc<GatewayRuntime>,
    headers: HeaderMap,
    mut request_fields: Map<String, Value>,
) -> Response<Body> {
    if !super::super::compaction::prepare_routed_compaction_request(&mut request_fields) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "input must be a string, item, or array",
            error_codes::INVALID_REQUEST,
        );
    }
    let mut http_request = Request::new(request_fields);
    *http_request.headers_mut() = headers;
    http_request
        .extensions_mut()
        .insert(RoutedCompactionRequest);
    let upstream_response = execute_routed_responses_request(runtime, http_request, None).await;
    routed_compaction_response(upstream_response).await
}

async fn routed_compaction_response(upstream_response: Response<Body>) -> Response<Body> {
    use super::super::buffers::{DESKTOP_BUFFERS, MAX_BUFFERED_REPLY, undeliverable};
    if !upstream_response.status().is_success() {
        return upstream_response;
    }
    let response_bytes =
        axum::body::to_bytes(upstream_response.into_body(), MAX_BUFFERED_REPLY).await;
    let Ok(response_bytes) = response_bytes else {
        return compaction_invalid();
    };
    let mut buffer = DESKTOP_BUFFERS.charge();
    if buffer
        .reserve_reply(&response_bytes, response_bytes.len(), 0)
        .is_err()
    {
        return undeliverable();
    }
    let Ok(response_json) = serde_json::from_slice::<Value>(&response_bytes) else {
        return compaction_invalid();
    };
    drop(response_bytes);
    let Ok(document) = super::super::compaction::encode_compaction_document(response_json) else {
        return compaction_invalid();
    };
    let Ok(body) = buffer.into_body(document) else {
        return undeliverable();
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .expect("compaction response")
}

fn compaction_invalid() -> Response<Body> {
    api_error(
        StatusCode::BAD_GATEWAY,
        "upstream compaction did not finish with a valid encrypted result; request was not replayed",
        error_codes::COMPACTION_RESPONSE_INVALID,
    )
}

pub(in crate::gateway) async fn alpha_search(
    State(runtime): State<Arc<GatewayRuntime>>,
    request: Request<Body>,
) -> Response<Body> {
    let (mut headers, key, (mut request_fields, _charge)) =
        match read_account_request(&runtime, request).await {
            Ok(request_fields) => request_fields,
            Err(error_response) => return *error_response,
        };
    let model_was_provided = request_fields
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|model| !model.trim().is_empty());
    let requested_model = request_fields
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(str::to_string)
        .or_else(|| runtime.visible_account_models(&key).into_iter().next());
    let Some(requested_model) = requested_model else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no OAuth account model is available for search",
            error_codes::NO_ELIGIBLE_SOURCE,
        );
    };
    let resolved_model = resolved_account_model(&runtime, &key, &requested_model);
    let Some(resolved_model) = resolved_model else {
        return api_error(
            StatusCode::NOT_FOUND,
            "model is not available in this managed pool",
            error_codes::MODEL_NOT_FOUND,
        );
    };
    if !model_was_provided {
        request_fields.remove("model");
    }
    // The endpoint is ChatGPT-specific. Keep eligibility with the request and
    // read the mutable retry setting in the execution loop.
    let wait_for_candidate_availability = true;
    request_fields.remove("prompt_cache_key");
    request_fields.remove("prompt_cache_retention");
    if let Some(session_id) = request_fields
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|account_id| !account_id.is_empty() && account_id.len() <= 256)
        .and_then(|account_id| HeaderValue::from_str(account_id).ok())
    {
        if !headers.contains_key("x-session-id") {
            headers.insert("x-session-id", session_id.clone());
        }
        if !headers.contains_key("session_id") {
            headers.insert("session_id", session_id);
        }
    }
    execute_account_endpoint(AccountExecution {
        runtime,
        key,
        request: Value::Object(request_fields),
        requested_model,
        resolved_model,
        client_headers: headers,
        endpoint: AccountEndpoint::AlphaSearch,
        responses_lite: None,
        rewrite_model: model_was_provided,
        wait_for_candidate_availability,
        request_origin: None,
    })
    .await
}

async fn read_account_request(
    runtime: &Arc<GatewayRuntime>,
    request: Request<Body>,
) -> Result<(HeaderMap, AuthenticatedKey, JsonInput), Box<Response<Body>>> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let key = authorize_local_client(runtime, &headers, WireApi::Responses)
        .map_err(|error| Box::new(error.response()))?;
    let request_fields = read_json_object(&headers, body).await?;
    runtime.refresh_basis_points_access(&key).await;
    Ok((headers, key, request_fields))
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::gateway) enum AccountEndpoint {
    Compact,
    AlphaSearch,
    /// Native Responses endpoint used by scheduler-owned account wake probes.
    /// The account route already points at `/backend-api/codex/responses`, so
    /// this variant intentionally leaves the URL unchanged.
    Wake,
}

pub(in crate::gateway) fn account_endpoint_url(
    mut responses_url: url::Url,
    endpoint: AccountEndpoint,
) -> Option<url::Url> {
    if endpoint == AccountEndpoint::Wake {
        return Some(responses_url);
    }
    let mut segments = responses_url.path_segments_mut().ok()?;
    segments.pop_if_empty().pop();
    match endpoint {
        AccountEndpoint::Compact => {
            segments.push("responses").push("compact");
        }
        AccountEndpoint::AlphaSearch => {
            segments.push("alpha").push("search");
        }
        AccountEndpoint::Wake => unreachable!("wake endpoint returned before path mutation"),
    }
    drop(segments);
    Some(responses_url)
}

fn resolved_account_model(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    requested_model: &str,
) -> Option<String> {
    runtime
        .resolve_visible_account_model(key, requested_model)
        .or_else(|| {
            runtime
                .route_recovery_enabled()
                .then(|| runtime.resolve_configured_account_model(key, requested_model))
                .flatten()
        })
}
