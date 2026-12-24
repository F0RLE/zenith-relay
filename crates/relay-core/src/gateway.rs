use self::execution::{AccountExecution, execute_account_endpoint};
use self::request::AccountEndpoint;
use self::request::{
    alpha_search, chat_completions, gemini, messages, models, responses, responses_compact,
};
use crate::GatewayRuntime;
use crate::error_codes;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use axum::routing::{get, post};
use serde_json::json;
use std::sync::Arc;

pub use crate::diagnostics::CacheMemoryDiagnostics;
pub(crate) use crate::unix_time_ms as now_ms;
#[cfg(any(debug_assertions, test))]
pub(crate) use request::siwc_probe_contexts;
pub(crate) use response::proves_text_authorization_rejection;
pub(crate) use streaming::NativeReplayCapture;

mod auth;
mod buffers;
mod catalog;
mod compaction;
mod continuation;
pub(crate) use continuation::gemini::request_reference as gemini_request_reference;
mod errors;
mod execution;
pub mod hosted;
mod images;
mod protocol_http;
mod request;
mod request_body;
mod response;
mod served_model;
mod streaming;
mod terminal;
mod token_count;
mod turn_state;
pub(crate) mod websocket;

pub fn cache_memory_diagnostics() -> Vec<CacheMemoryDiagnostics> {
    execution::basis_points::cache_memory_diagnostics()
}

/// Nonblocking housekeeping for already-expired, reconstructible tool caches.
/// Live request-owned Arcs remain valid; no cache budget or TTL is reduced.
pub fn release_expired_cache_entries() {
    execution::basis_points::release_expired_cache_entries();
}

/// A scheduler-owned, non-streaming probe sent through one exact OAuth
/// account.  The request never enters the public listener; it reuses the
/// running [`GatewayRuntime`] so token refresh, cooldowns, leases, usage, and
/// diagnostics stay identical to ordinary account traffic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountWakeRequest {
    pub local_key_id: String,
    pub account_id: String,
    pub model_id: String,
    pub output_token_cap: u16,
}

#[derive(Clone, Copy)]
struct WakeNotDispatched;

/// The automation may retry only a transient refusal before any generation
/// dispatch. A response status or upstream header alone is not proof.
pub fn account_wake_retry_delay_ms(response: &Response<Body>) -> Option<u64> {
    if response.extensions().get::<WakeNotDispatched>().is_none()
        || !(response.status().is_server_error()
            || response.status() == StatusCode::TOO_MANY_REQUESTS)
    {
        return None;
    }
    let seconds = response
        .headers()
        .get(axum::http::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or_default();
    Some(seconds.saturating_mul(1_000))
}

/// Executes a scheduler-owned wake request against one account.  The returned
/// response is deliberately the same sanitized native Responses envelope used
/// by the account execution path; callers should inspect only status and
/// bounded usage fields and must not persist or log its body.
pub async fn execute_account_wake(
    runtime: Arc<GatewayRuntime>,
    request: AccountWakeRequest,
) -> Response<Body> {
    let local_key_id = request.local_key_id.trim();
    let account_id = request.account_id.trim();
    let model_id = request.model_id.trim();
    if local_key_id.is_empty()
        || account_id.is_empty()
        || !crate::is_valid_model_id(model_id)
        || !(1..=256).contains(&request.output_token_cap)
    {
        return errors::api_error(
            StatusCode::BAD_REQUEST,
            "invalid account wake request",
            error_codes::INVALID_REQUEST,
        );
    }
    let Some(key) = runtime.internal_account_key(local_key_id, account_id) else {
        return errors::api_error(
            StatusCode::NOT_FOUND,
            "account is not available in the managed pool",
            error_codes::NO_ELIGIBLE_SOURCE,
        );
    };
    // Scheduler-owned requests bypass the public Responses handler, which
    // normally refreshes the short-lived Basis Points access catalog before
    // model resolution and account selection.
    runtime.refresh_basis_points_access(&key).await;
    let Some(resolved_model) = runtime.resolve_configured_account_model(&key, model_id) else {
        return errors::api_error(
            StatusCode::NOT_FOUND,
            "model is not available for this account",
            error_codes::MODEL_NOT_FOUND,
        );
    };
    let request = json!({
        "model": model_id,
        "input": "Say OK.",
        "stream": false,
        "store": false,
        "max_output_tokens": request.output_token_cap,
    });
    execute_account_endpoint(AccountExecution {
        runtime,
        key,
        request,
        requested_model: model_id.to_string(),
        resolved_model,
        client_headers: HeaderMap::new(),
        endpoint: AccountEndpoint::Wake,
        responses_lite: None,
        rewrite_model: true,
        // A wake is a bounded background operation.  It must not hold a task
        // open indefinitely when this one account is cooling down.
        wait_for_candidate_availability: false,
        request_origin: Some(&crate::usage::workload::WAKE),
    })
    .await
}

/// Publish inference with one explicitly selected request key, never a management key.
/// The caller owns network admission; internal handlers retain their loopback Host policy.
pub fn network_router(runtime: Arc<GatewayRuntime>, key_id: &'static str) -> Router {
    router(runtime.clone()).layer(axum::middleware::from_fn(
        move |mut request: axum::extract::Request, next: axum::middleware::Next| {
            let runtime = runtime.clone();
            async move {
                let protocol = network_request_protocol(
                    request.method(),
                    request.uri().path(),
                    request.headers(),
                );
                let key = auth::authenticate_client(&runtime, request.headers(), protocol);
                if !key.is_some_and(|key| key.id == key_id) {
                    return protocol_http::native_error_response(
                        protocol,
                        auth::ClientAuthError::InvalidCredential.response(),
                    )
                    .await;
                }
                request.headers_mut().insert(
                    axum::http::header::HOST,
                    axum::http::HeaderValue::from_static("127.0.0.1"),
                );
                next.run(request).await
            }
        },
    ))
}

fn network_request_protocol(
    method: &axum::http::Method,
    path: &str,
    headers: &HeaderMap,
) -> crate::WireApi {
    use crate::WireApi;
    match path {
        "/v1/messages" | "/v1/messages/count_tokens" => WireApi::Messages,
        "/v1/interactions" | "/v1beta/interactions" => WireApi::GeminiInteractions,
        "/v1beta/models" => WireApi::Gemini,
        path if path.starts_with("/v1beta/models/")
            || path.starts_with("/v1/models/") && *method == axum::http::Method::POST =>
        {
            WireApi::Gemini
        }
        path if path == "/v1/models" || path.starts_with("/v1/models/") => {
            catalog::catalog_protocol(headers).unwrap_or(WireApi::Responses)
        }
        _ => WireApi::Responses,
    }
}

#[cfg(test)]
mod network_access_tests {
    use super::*;

    #[tokio::test]
    async fn network_router_accepts_only_its_selected_key_and_never_exposes_management() {
        for principal in ["lan", "local"] {
            let runtime = Arc::new(
                GatewayRuntime::new(
                    crate::ProviderSource {
                        id: "synthetic".into(),
                        name: "Synthetic".into(),
                        base_url: "http://127.0.0.1:9/v1".into(),
                        api_key: "synthetic-provider".into(),
                        wire_api: crate::WireApi::Responses,
                        models: vec!["synthetic-model".into()],
                        proxy_url: None,
                    },
                    crate::LocalGatewayKey {
                        id: principal.into(),
                        secret: "synthetic-key".into(),
                    },
                    Arc::new(|_| {}),
                )
                .unwrap(),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let router = network_router(runtime, "lan");
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap();
            for (path, expected) in [
                ("/v1/models", StatusCode::OK),
                ("/management/state", StatusCode::NOT_FOUND),
            ] {
                let response = client
                    .get(format!("http://{address}{path}"))
                    .header("host", "192.168.1.10")
                    .bearer_auth("synthetic-key")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    if principal == "lan" {
                        expected
                    } else {
                        StatusCode::UNAUTHORIZED
                    }
                );
            }
            for path in ["/v1/interactions", "/v1beta/interactions"] {
                // Valid auth must reach the request validator, not an upstream.
                let rejection = client
                    .post(format!("http://{address}{path}"))
                    .header("host", "192.168.1.10")
                    .header("x-goog-api-key", "synthetic-key")
                    .json(&json!({"agent":"synthetic","input":"Hi"}))
                    .send()
                    .await
                    .unwrap();
                let (status, code) = if principal == "lan" {
                    (StatusCode::BAD_REQUEST, "invalid_request")
                } else {
                    (StatusCode::UNAUTHORIZED, "authentication")
                };
                assert_eq!(rejection.status(), status);
                let body: serde_json::Value = rejection.json().await.unwrap();
                assert_eq!(body["error"]["code"], code);
            }
            let missing = client
                .get(format!("http://{address}/v1/models"))
                .header("host", "192.168.1.10")
                .send()
                .await
                .unwrap();
            assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
            server.abort();
            let _ = server.await;
        }
    }
}

/// Auxiliary loopback routes must not accept a user, LAN or another application's key.
pub fn allows_local_application(
    runtime: &GatewayRuntime,
    headers: &HeaderMap,
    application_key: &str,
) -> bool {
    !runtime.is_retired()
        && !headers.contains_key(axum::http::header::ORIGIN)
        && headers
            .get_all(axum::http::header::AUTHORIZATION)
            .iter()
            .count()
            == 1
        && auth::authorize_local_client(runtime, headers, crate::WireApi::Responses)
            .is_ok_and(|key| key.id == application_key)
}

pub fn router(runtime: Arc<GatewayRuntime>) -> Router {
    Router::new()
        .route("/v1/models", get(models))
        .route("/v1/responses", get(websocket::responses).post(responses))
        .route("/v1/responses/compact", post(responses_compact))
        .route("/v1/chat/completions/v1/responses", post(responses))
        .route(
            "/v1/chat/completions/v1/responses/compact",
            post(responses_compact),
        )
        .route("/v1/alpha/search", post(alpha_search))
        .route("/backend-api/codex/alpha/search", post(alpha_search))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/messages", post(messages))
        .route("/v1/messages/count_tokens", post(token_count::messages))
        .route("/v1beta/interactions", post(request::interactions))
        .route("/v1/interactions", post(request::interactions))
        .route("/v1beta/models", get(catalog::gemini_models))
        .route(
            "/v1beta/models/{*model_action}",
            get(catalog::native_model).post(gemini),
        )
        .route(
            "/v1/models/{*model_action}",
            get(catalog::native_model).post(gemini),
        )
        .route("/v1/images/generations", post(images::generations))
        .route("/v1/images/edits", post(images::edits))
        .fallback(route_not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(runtime)
}

async fn route_not_found() -> Response<Body> {
    errors::api_error(
        StatusCode::NOT_FOUND,
        "route not found",
        error_codes::ROUTE_NOT_FOUND,
    )
}

async fn method_not_allowed() -> Response<Body> {
    errors::api_error(
        StatusCode::METHOD_NOT_ALLOWED,
        "method is not allowed for this route",
        error_codes::METHOD_NOT_ALLOWED,
    )
}

#[cfg(test)]
pub(crate) mod test_support {
    pub(crate) fn basis_points_stream(body: &serde_json::Value) -> Vec<u8> {
        super::execution::basis_points::synthetic_stream(body).expect("synthetic test response")
    }
    use crate::runtime::DefaultServiceTier;
    use crate::{ToolUseDiagnostics, UsageEvent};

    /// A first delta is observable even when the millisecond clock cannot
    /// resolve the interval between it and the terminal frame.
    #[track_caller]
    pub(crate) fn assert_output_timing(event: &UsageEvent) -> u64 {
        let first = event.ttft_ms.expect("expected a measured first output");
        assert!(first <= event.latency_ms);
        let duration = event.latency_ms - first;
        assert_eq!(event.generation_ms, (duration != 0).then_some(duration));
        first
    }

    pub(crate) fn test_usage_event() -> UsageEvent {
        UsageEvent {
            request_id: "request".into(),
            attempt: 1,
            local_key_id: "key".into(),
            source_id: "source".into(),
            candidate_id: Some("source".into()),
            account_id: None,
            account_token_generation: None,
            account_token_revision: None,
            client_context_id: None,
            routing: None,
            requested_model: Some("model".into()),
            resolved_model: Some("model".into()),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: crate::WireApi::Responses,
            transport: crate::UsageTransport::Http,
            service_tier: DefaultServiceTier::Standard,
            applied_service_tier: None,
            success: true,
            http_status: 200,
            error_category: None,
            tool_use: ToolUseDiagnostics::default(),
            cooldown_scope: None,
            retry_at_ms: None,
            consecutive_failures: Some(0),
            latency_ms: 0,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: None,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_write_ttl: None,
            reasoning_tokens: None,
            output_tokens: None,
            total_tokens: None,
            upstream_error: None,
            quota_snapshot: None,
            image_usage: None,
        }
    }
}

#[cfg(test)]
mod route_error_tests {
    use super::*;
    use axum::body::to_bytes;
    use serde_json::Value;

    #[tokio::test]
    async fn route_and_method_error_bodies_identify_relay() {
        for (response, expected_code, expected_message) in [
            (
                route_not_found().await,
                error_codes::ROUTE_NOT_FOUND,
                "Relay: route not found",
            ),
            (
                method_not_allowed().await,
                error_codes::METHOD_NOT_ALLOWED,
                "Relay: method is not allowed for this route",
            ),
        ] {
            let response_bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let response_json: Value = serde_json::from_slice(&response_bytes).unwrap();
            assert_eq!(response_json["error"]["code"], expected_code);
            assert_eq!(response_json["error"]["message"], expected_message);
            assert_eq!(response_json["error"]["zenith_relay"]["origin"], "relay");
        }
    }
}
