use super::auth::{ClientAuthError, authenticate_local_client, authorize_local_client};
use super::errors::api_error;
use crate::runtime::AuthenticatedKey;
use crate::{GatewayRuntime, WireApi, error_codes};
use axum::{
    Json,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Response, StatusCode, Uri},
    response::IntoResponse,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const OPENAI_CATALOG_PROTOCOLS: &[WireApi] =
    &[WireApi::Responses, WireApi::ChatCompletions];

pub(super) fn allowed_catalog_protocols(
    key: &AuthenticatedKey,
    protocols: &[WireApi],
) -> Vec<WireApi> {
    protocols
        .iter()
        .copied()
        .filter(|&protocol| key.allows_client_protocol(protocol))
        .collect()
}

pub(super) fn catalog_protocol(headers: &HeaderMap) -> Option<WireApi> {
    if headers.contains_key("x-goog-api-key") {
        Some(WireApi::Gemini)
    } else if headers.contains_key("x-api-key") || headers.contains_key("anthropic-version") {
        Some(WireApi::Messages)
    } else {
        None
    }
}

pub(super) async fn native_catalog(
    runtime: &Arc<GatewayRuntime>,
    headers: &HeaderMap,
    protocol: WireApi,
    model: Option<&str>,
) -> Response<Body> {
    super::protocol_http::native_error_response(
        protocol,
        catalog_response(runtime, headers, protocol, model).await,
    )
    .await
}

async fn catalog_response(
    runtime: &Arc<GatewayRuntime>,
    headers: &HeaderMap,
    protocol: WireApi,
    model: Option<&str>,
) -> Response<Body> {
    let key = match authorize_local_client(runtime, headers, protocol) {
        Ok(key) => key,
        Err(error) => return error.response(),
    };
    runtime.refresh_basis_points_access(&key).await;
    let models = runtime.visible_models(&key, &[protocol], super::now_ms());
    let build_catalog_entry = |model_id: &str| -> Value {
        if protocol == WireApi::Gemini {
            let resolved_model = runtime
                .resolve_model(&key, model_id)
                .unwrap_or_else(|| model_id.into());
            let streaming = !runtime
                .configured_executor_routes(&key, &resolved_model, &[protocol], true)
                .is_empty();
            let mut methods = vec!["generateContent"];
            if streaming {
                methods.push("streamGenerateContent");
            }
            json!({"name":format!("models/{model_id}"),"displayName":model_id,"supportedGenerationMethods":methods})
        } else {
            json!({"id":model_id,"display_name":model_id,"type":"model"})
        }
    };
    if let Some(model) = model {
        return match models
            .iter()
            .find(|model_id| model_id.eq_ignore_ascii_case(model))
        {
            Some(model_id) => Json(build_catalog_entry(model_id)).into_response(),
            None => api_error(
                StatusCode::NOT_FOUND,
                "model is not available in this managed pool",
                error_codes::MODEL_NOT_FOUND,
            ),
        };
    }
    if protocol == WireApi::Gemini {
        Json(json!({"models":models.iter().map(|model_id| build_catalog_entry(model_id)).collect::<Vec<_>>()}))
            .into_response()
    } else {
        Json(json!({"data":models.iter().map(|model_id| build_catalog_entry(model_id)).collect::<Vec<_>>(),"has_more":false,"first_id":models.first(),"last_id":models.last()})).into_response()
    }
}

pub(super) async fn gemini_models(
    State(runtime): State<Arc<GatewayRuntime>>,
    headers: HeaderMap,
) -> Response<Body> {
    native_catalog(&runtime, &headers, WireApi::Gemini, None).await
}

pub(super) async fn native_model(
    State(runtime): State<Arc<GatewayRuntime>>,
    headers: HeaderMap,
    Path(model): Path<String>,
    uri: Uri,
) -> Response<Body> {
    if uri.path().starts_with("/v1beta/") {
        return native_catalog(&runtime, &headers, WireApi::Gemini, Some(&model)).await;
    }
    if let Some(protocol) = catalog_protocol(&headers) {
        return native_catalog(&runtime, &headers, protocol, Some(&model)).await;
    }
    let key = match authenticate_local_client(&runtime, &headers, WireApi::Responses) {
        Ok(key) => key,
        Err(error) => return error.response(),
    };
    let protocols = allowed_catalog_protocols(&key, OPENAI_CATALOG_PROTOCOLS);
    if protocols.is_empty() {
        return ClientAuthError::ForbiddenProtocol.response();
    }
    runtime.refresh_basis_points_access(&key).await;
    if runtime
        .visible_models(&key, &protocols, super::now_ms())
        .iter()
        .any(|model_id| model_id.eq_ignore_ascii_case(&model))
    {
        Json(json!({"id": model, "object":"model", "owned_by":"zenith-relay"})).into_response()
    } else {
        api_error(
            StatusCode::NOT_FOUND,
            "model is not available in this managed pool",
            error_codes::MODEL_NOT_FOUND,
        )
    }
}
