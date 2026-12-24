use super::super::{
    AuthenticatedKey, GatewayFailure, RESPONSES_LITE_METADATA_KEY, WEBSOCKET_PROTOCOLS, WebSocket,
    now_ms, upstream::await_while_client_connected,
};
use crate::GatewayRuntime;
use crate::gateway::continuation;
use crate::gateway::execution::rejection::RejectedRequest;
use crate::gateway::request::{
    CodexCompactionIngress, RequestToolPolicy, ServiceTierPolicy, client_request_identity,
    codex_background_request_kind, is_managed_codex_client, normalize_codex_reasoning_placeholder,
    recover_siwc_codex_compaction,
};
use crate::strict_json::{self, ParseError};
use axum::http::HeaderMap;
use serde_json::Value;
use std::sync::Arc;
use tokio::time::Instant;

impl super::ClientRequest {
    pub(in crate::gateway::websocket) fn error_stream_id(request_bytes: &[u8]) -> Option<String> {
        super::RequestEnvelope::error_stream_id(request_bytes)
    }

    pub(in crate::gateway::websocket) async fn prepare_while_connected(
        downstream: &mut WebSocket,
        runtime: &Arc<GatewayRuntime>,
        key: &AuthenticatedKey,
        headers: &HeaderMap,
        request_bytes: &[u8],
        started: Instant,
    ) -> Result<Self, GatewayFailure> {
        let parse =
            || Self::parse_on_connection(runtime, key, headers, request_bytes, None, started);
        let parsed = parse();
        if Self::needs_model_discovery(&parsed) {
            let stream_id = Self::error_stream_id(request_bytes);
            await_while_client_connected(
                downstream,
                runtime.refresh_basis_points_access(key),
                stream_id.as_deref(),
            )
            .await?;
            return parse();
        }
        parsed
    }

    pub(in crate::gateway::websocket) fn needs_model_discovery(
        parsed: &Result<Self, GatewayFailure>,
    ) -> bool {
        parsed
            .as_ref()
            .is_err_and(|failure| failure.category == crate::error_codes::MODEL_NOT_FOUND)
    }

    #[cfg(test)]
    pub(in crate::gateway::websocket) fn parse(
        runtime: &GatewayRuntime,
        key: &AuthenticatedKey,
        headers: &HeaderMap,
        request_bytes: &[u8],
    ) -> Result<Self, GatewayFailure> {
        Self::parse_on_connection(runtime, key, headers, request_bytes, None, Instant::now())
    }

    pub(in crate::gateway::websocket) fn parse_on_connection(
        runtime: &GatewayRuntime,
        key: &AuthenticatedKey,
        headers: &HeaderMap,
        request_bytes: &[u8],
        connection_responses: Option<&super::super::connection_responses::ConnectionResponses>,
        started: Instant,
    ) -> Result<Self, GatewayFailure> {
        // Authentication belongs to the socket; the protocol preference belongs
        // to this response.create. Keep retries and continuations request-scoped.
        let key = runtime.snapshot_request_key(key);
        let key = &key;
        validate_request_size(request_bytes)?;
        let mut request_body = strict_json::parse_slice(request_bytes).map_err(invalid_json)?;
        let request_object = request_body
            .as_object_mut()
            .ok_or_else(|| GatewayFailure::invalid_request("request must be a JSON object"))?;
        match request_object.shift_remove("type") {
            None => {}
            Some(Value::String(kind)) if kind == "response.create" => {}
            Some(Value::String(_)) => {
                return Err(GatewayFailure::invalid_request(
                    "only response.create messages are supported",
                ));
            }
            Some(_) => return Err(GatewayFailure::invalid_request("invalid request type")),
        }
        let stream_id = match request_object.shift_remove("stream_id") {
            None => None,
            Some(Value::String(stream_id)) if valid_stream_id(&stream_id) => Some(stream_id),
            Some(_) => return Err(GatewayFailure::invalid_stream_id()),
        };
        if request_object
            .get("previous_response_id")
            .and_then(Value::as_str)
            .is_some_and(continuation::is_retired_response_id)
        {
            return Err(GatewayFailure::continuation_unavailable());
        }
        let requested_model = request_object
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .ok_or_else(|| GatewayFailure::invalid_request("model must be a non-empty string"))?
            .to_string();
        let mut tool_policy = RequestToolPolicy::for_responses(runtime, &request_body);
        normalize_codex_reasoning_placeholder(runtime, key, headers, &mut request_body);
        runtime
            .agent_message_context(&key.id)
            .restore_request(&mut request_body)
            .map_err(GatewayFailure::adapter)?;
        let mut service_tier_policy = if is_managed_codex_client(headers) {
            ServiceTierPolicy::pool_owned(&request_body)
        } else {
            ServiceTierPolicy::client_owned(&request_body)
        };
        let background_kind = codex_background_request_kind(headers, &request_body);
        let request_id = crate::gateway::request::request_id();
        if let Some(kind) = background_kind {
            runtime.mark_request_origin(&request_id, kind.usage_task());
            // A disabled memory stage must fail even without a routable model.
            if let Some(failure) = GatewayFailure::blocked_memory(kind)
                && runtime.block_codex_background_if_disabled(
                    &request_id,
                    &key.id,
                    &requested_model,
                    crate::UsageTransport::Websocket,
                    kind,
                )
            {
                return Err(failure);
            }
        }
        let client_identity = client_request_identity(headers, &request_body)
            .with_history_fallback(&key.id, &request_body);
        let client_context_id = client_identity.context_id.as_deref();
        if background_kind.is_none() {
            tool_policy.capture_cache_context(
                runtime,
                &request_body,
                &key.id,
                &request_id,
                client_context_id,
            );
        }
        let resolved_model = runtime
            .resolve_visible_model(key, &requested_model, WEBSOCKET_PROTOCOLS, now_ms())
            .or_else(|| {
                runtime.resolve_retained_continuation_model(
                    key,
                    &requested_model,
                    WEBSOCKET_PROTOCOLS,
                    &request_body,
                    now_ms(),
                )
            })
            .or_else(|| {
                runtime
                    .route_recovery_enabled()
                    .then(|| {
                        runtime.resolve_configured_model(key, &requested_model, WEBSOCKET_PROTOCOLS)
                    })
                    .flatten()
            })
            .ok_or_else(GatewayFailure::model_not_found)?;
        service_tier_policy.capture_pool_default(
            runtime,
            &resolved_model,
            &runtime.client_service_tiers(key, &resolved_model, crate::WireApi::Responses),
        );
        let responses_lite = headers
            .contains_key(crate::gateway::request::CODEX_RESPONSES_LITE_HEADER)
            || metadata_flag(&request_body, RESPONSES_LITE_METADATA_KEY);
        // Validate the client field here; only the selected native account
        // transport may default an omitted Lite policy later.
        if responses_lite {
            crate::gateway::request::validate_responses_lite_parallel_tool_calls(
                request_body.get("parallel_tool_calls"),
                false,
            )
            .map_err(GatewayFailure::invalid_request)?;
        }
        if background_kind.is_none() {
            recover_siwc_codex_compaction(
                runtime,
                key,
                &resolved_model,
                headers,
                &mut request_body,
                CodexCompactionIngress::WebSocket,
            )
            .map_err(GatewayFailure::adapter)?;
        }
        let connection_affinity_key = request_body
            .get("previous_response_id")
            .and_then(Value::as_str)
            .and_then(|id| connection_responses?.transient_affinity(id));
        let ownership = continuation::prepare_response_continuation(
            runtime,
            &key.id,
            &mut request_body,
            now_ms(),
            connection_affinity_key,
        )
        .map_err(|()| {
            RejectedRequest {
                request_id: &request_id,
                attempt: 0,
                local_key_id: &key.id,
                requested_model: &requested_model,
                resolved_model: Some(&resolved_model),
                client_context_id,
                wire_api: crate::WireApi::Responses,
                transport: crate::UsageTransport::Websocket,
                service_tier: service_tier_policy.selected_tier(),
            }
            .record_continuation(runtime, started.into_std());
            GatewayFailure::continuation_unavailable()
        })?;
        let prompt_affinity_key =
            client_identity.prompt_affinity_key(runtime, &key.id, &resolved_model, &request_body);
        let mut budget = runtime.text_request_budget(crate::WireApi::Responses);
        budget.mark_websocket_ingress(started);
        budget.reasoning =
            crate::gateway::request::latency_reasoning(&request_body, crate::WireApi::Responses);
        Ok(Self {
            local_key_id: key.id.clone(),
            upstream_protocol: key.upstream_protocol,
            tool_policy,
            request_id,
            budget,
            request_body,
            requested_model,
            resolved_model,
            stream_id,
            responses_lite,
            service_tier_policy,
            ownership,
            prompt_affinity_key,
            client_identity,
            background_kind,
            websocket_authorization: None,
        })
    }
}

pub(super) fn validate_request_size(bytes: &[u8]) -> Result<(), GatewayFailure> {
    if bytes.len() > super::super::MAX_WEBSOCKET_MESSAGE_BYTES {
        return Err(GatewayFailure::invalid_request(
            "WebSocket request is too large",
        ));
    }
    Ok(())
}

pub(super) fn invalid_json(error: ParseError) -> GatewayFailure {
    GatewayFailure::invalid_request(match error {
        ParseError::DuplicateField => crate::gateway::request_body::DUPLICATE_JSON_FIELDS,
        ParseError::Invalid => "request must be valid JSON",
    })
}

pub(super) fn valid_stream_id(stream_id: &str) -> bool {
    !stream_id.is_empty()
        && stream_id.len() <= 256
        && stream_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn metadata_flag(request_body: &Value, key: &str) -> bool {
    request_body
        .get("client_metadata")
        .and_then(|metadata| metadata.get(key))
        .is_some_and(|metadata_flag| match metadata_flag {
            Value::Bool(flag) => *flag,
            Value::String(flag_text) => flag_text.eq_ignore_ascii_case("true"),
            _ => false,
        })
}
