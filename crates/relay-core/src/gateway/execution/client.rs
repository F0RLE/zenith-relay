use super::super::auth::authorize_local_client;
use super::super::continuation::prepare_response_continuation;
use super::super::errors::api_error;
use super::super::now_ms;
use super::super::request::{
    CODEX_MEMORY_DISABLED_MESSAGE, CODEX_RESPONSES_LITE_HEADER, ClientRequestIdentity,
    CodexCompactionIngress, GROK_CACHE_HEADER, RequestToolPolicy, ServiceTierPolicy,
    candidate_protocols, chat_request_has_supported_content, client_request_identity,
    codex_background_request_kind, forwarded_codex_headers, forwarded_messages_headers,
    grok_cache_header, is_managed_codex_client, normalize_codex_page_context,
    normalize_codex_reasoning_placeholder, recover_siwc_codex_compaction, request_id,
};
use super::rejection::{RejectedRequest, adapter_error_response};
use super::request::{RequestExecution, ReservedCandidate, execute_request};
use super::state::{AttemptState, ContinuationRecovery};
use crate::error_codes;
use crate::runtime::CodexBackgroundTask;
use crate::scheduler::rotation::SharedRequestBudget;
use crate::{AdapterError, GatewayRuntime, UsageTransport, WireApi};
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Request, Response, StatusCode};
use serde_json::{Map, Value};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// A transport handoff retains the original client hints and dispatch budget.
#[derive(Clone)]
pub(in crate::gateway) struct RoutedRequestIdentity {
    pub(in crate::gateway) request_id: String,
    pub(in crate::gateway) budget: SharedRequestBudget,
    pub(in crate::gateway) transport: UsageTransport,
    pub(in crate::gateway) transport_fallback: Option<crate::usage::TransportFallbackReason>,
    pub(in crate::gateway) siwc_socket_context: Option<String>,
    pub(in crate::gateway) service_tier_policy: ServiceTierPolicy,
    pub(in crate::gateway) recovery: Option<ContinuationRecovery>,
    pub(in crate::gateway) background_kind: Option<CodexBackgroundTask>,
    pub(in crate::gateway) client_identity: ClientRequestIdentity,
}

/// Internal compact-to-Responses dispatch is not an ordinary conversation turn.
#[derive(Clone, Copy)]
pub(in crate::gateway) struct RoutedCompactionRequest;

enum ClientRequestBody {
    Incoming(Body),
    RoutedResponses(Map<String, Value>),
}

pub(in crate::gateway) async fn execute_client_request(
    runtime: Arc<GatewayRuntime>,
    http_request: Request<Body>,
    client_wire_api: WireApi,
) -> Response<Body> {
    Box::pin(execute_client_request_inner(
        runtime,
        http_request.map(ClientRequestBody::Incoming),
        client_wire_api,
        None,
        false,
        None,
    ))
    .await
}

pub(in crate::gateway) fn execute_routed_responses_request(
    runtime: Arc<GatewayRuntime>,
    request: Request<Map<String, Value>>,
    reserved_candidate: Option<ReservedCandidate>,
) -> impl Future<Output = Response<Body>> {
    // Keep the HTTP executor off the already nested WebSocket stack.
    Box::pin(execute_client_request_inner(
        runtime,
        request.map(ClientRequestBody::RoutedResponses),
        WireApi::Responses,
        None,
        false,
        reserved_candidate,
    ))
}

pub(in crate::gateway) async fn execute_gemini_client_request(
    runtime: Arc<GatewayRuntime>,
    http_request: Request<Body>,
    model: String,
    force_stream: bool,
) -> Response<Body> {
    execute_client_request_inner(
        runtime,
        http_request.map(ClientRequestBody::Incoming),
        WireApi::Gemini,
        Some(model),
        force_stream,
        None,
    )
    .await
}

async fn execute_client_request_inner(
    runtime: Arc<GatewayRuntime>,
    http_request: Request<ClientRequestBody>,
    client_wire_api: WireApi,
    path_model: Option<String>,
    force_stream: bool,
    reserved_candidate: Option<ReservedCandidate>,
) -> Response<Body> {
    // A WebSocket turn may already have waited for a route before handoff.
    let request_started = http_request
        .extensions()
        .get::<RoutedRequestIdentity>()
        .and_then(|identity| identity.budget.websocket_ingress())
        .unwrap_or_else(tokio::time::Instant::now);
    let started = request_started.into_std();
    let (mut parts, request_body) = http_request.into_parts();
    let headers = parts.headers;
    let mut key = match authorize_local_client(&runtime, &headers, client_wire_api) {
        Ok(key) => key,
        Err(error) => return error.response(),
    };
    // A WebSocket-to-HTTP handoff belongs to the already admitted request.
    // Reauthenticate permissions without replacing its protocol snapshot.
    if let Some(policy) = parts.extensions.get::<crate::UpstreamProtocolPolicy>() {
        key.upstream_protocol = *policy;
    }
    let detailed = runtime.diagnostics_enabled();
    let body_started = (detailed && matches!(&request_body, ClientRequestBody::Incoming(_)))
        .then(std::time::Instant::now);
    let request_fields = match request_body {
        ClientRequestBody::Incoming(body) if client_wire_api == WireApi::Responses => {
            super::super::request_body::read_responses_json_object(&headers, body).await
        }
        ClientRequestBody::Incoming(body) => {
            super::super::request_body::read_json_object(&headers, body).await
        }
        ClientRequestBody::RoutedResponses(mut fields) => {
            normalize_codex_page_context(&mut fields);
            // Internal compaction retains the original HTTP admission.
            let mut charge = super::super::buffers::DESKTOP_BUFFERS.charge();
            if parts.extensions.get::<RoutedCompactionRequest>().is_none() {
                let bytes = super::super::request_body::retained_object_bytes(&fields);
                if let Err(error) =
                    charge.resize(super::super::request_body::request_working_set_bytes(bytes))
                {
                    return *error.rejection();
                }
            }
            Ok((fields, charge))
        }
    };
    let mut ingress_timing = crate::runtime::RequestIngressTiming {
        body_read_and_parse_ms: body_started.map(|start| start.elapsed().as_millis() as u64),
        ..Default::default()
    };
    let (mut request_json, _charge) = match request_fields {
        Ok((request_object, charge)) => (Value::Object(request_object), charge),
        Err(error_response) => return *error_response,
    };
    if client_wire_api == WireApi::GeminiInteractions
        && let Err(message) = crate::protocol::interactions::validate_request(&request_json)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            message,
            error_codes::INVALID_REQUEST,
        );
    }
    if client_wire_api == WireApi::Responses
        && let Err(error) = runtime
            .agent_message_context(&key.id)
            .restore_request(&mut request_json)
    {
        return adapter_error_response(error, None);
    }
    let mut tool_policy = parts
        .extensions
        .remove::<RequestToolPolicy>()
        .unwrap_or_else(|| {
            if client_wire_api == WireApi::Responses {
                RequestToolPolicy::for_responses(&runtime, &request_json)
            } else {
                RequestToolPolicy::new(&runtime, &request_json)
            }
        });
    let managed_codex_client = is_managed_codex_client(&headers);
    if client_wire_api == WireApi::Responses {
        normalize_codex_reasoning_placeholder(&runtime, &key, &headers, &mut request_json);
    }
    let captured_tier_policy = parts
        .extensions
        .get::<RoutedRequestIdentity>()
        .map(|identity| identity.service_tier_policy.clone());
    let capture_pool_tier = captured_tier_policy.is_none();
    let mut service_tier_policy = captured_tier_policy.unwrap_or_else(|| {
        if managed_codex_client {
            ServiceTierPolicy::pool_owned(&request_json)
        } else {
            ServiceTierPolicy::client_owned(&request_json)
        }
    });
    if client_wire_api == WireApi::ChatCompletions
        && !chat_request_has_supported_content(&request_json)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Chat Completions supports text, image and file content only",
            error_codes::CHAT_FEATURE_NOT_SUPPORTED,
        );
    }
    let body_model = request_json
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(str::to_string);
    if let (Some(path_model), Some(body_model)) = (path_model.as_deref(), body_model.as_deref())
        && !path_model.eq_ignore_ascii_case(body_model)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "model in the path must match model in the request body",
            error_codes::INVALID_REQUEST,
        );
    }
    let Some(requested_model) = path_model.or(body_model) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "model must be a non-empty string",
            error_codes::INVALID_REQUEST,
        );
    };
    let message_thread = if client_wire_api == WireApi::Messages {
        match crate::protocol::message_threads::MessageThread::parse(
            &request_json,
            &headers,
            &key.id,
            &requested_model,
        ) {
            Ok(thread) => thread,
            Err(message) => {
                return super::super::continuation::messages::error_response(
                    StatusCode::BAD_REQUEST,
                    message,
                    None,
                    None,
                );
            }
        }
    } else {
        None
    };
    if client_wire_api == WireApi::Gemini {
        // Bind path-only continuations to their public model; native encoding removes this field.
        request_json["model"] = Value::String(requested_model.clone());
    }
    let mut identity = parts.extensions.remove::<RoutedRequestIdentity>();
    let is_transport_handoff = identity.is_some();
    let background_kind = match &identity {
        Some(routed) => routed.background_kind,
        None if client_wire_api == WireApi::Responses => {
            codex_background_request_kind(&headers, &request_json)
        }
        None => None,
    };
    let recovery = identity
        .as_mut()
        .and_then(|identity| identity.recovery.take());
    let transport = identity
        .as_ref()
        .map(|identity| identity.transport)
        .unwrap_or(UsageTransport::Http);
    let transport_fallback = identity
        .as_ref()
        .and_then(|identity| identity.transport_fallback);
    let (request_id, budget, siwc_socket_context, routed_client_identity) = identity.map_or_else(
        || {
            (
                request_id(),
                runtime.text_request_budget(client_wire_api),
                None,
                None,
            )
        },
        |identity| {
            (
                identity.request_id,
                identity.budget,
                identity.siwc_socket_context,
                Some(identity.client_identity),
            )
        },
    );
    let stream = match request_json.get("stream") {
        Some(Value::Bool(stream)) => *stream,
        Some(_) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "stream must be a boolean",
                error_codes::INVALID_REQUEST,
            );
        }
        None => false,
    } || force_stream;
    if let Some(kind) = background_kind {
        if !is_transport_handoff {
            runtime.mark_request_origin(&request_id, kind.usage_task());
        }
        if runtime.block_codex_background_if_disabled(
            &request_id,
            &key.id,
            &requested_model,
            transport,
            kind,
        ) {
            return blocked_background_response(stream, &request_id, kind);
        }
    }
    let use_prompt_affinity = message_thread
        .as_ref()
        .is_none_or(|thread| thread.previous().is_none());
    let client_identity = routed_client_identity.unwrap_or_else(|| {
        let identity = client_request_identity(&headers, &request_json);
        if use_prompt_affinity {
            identity.with_history_fallback(&key.id, &request_json)
        } else {
            identity
        }
    });
    if client_wire_api == WireApi::Responses
        && !is_transport_handoff
        && background_kind.is_none()
        && parts.extensions.get::<RoutedCompactionRequest>().is_none()
    {
        let cache_started = detailed.then(std::time::Instant::now);
        tool_policy.capture_cache_context(
            &runtime,
            &request_json,
            &key.id,
            &request_id,
            client_identity.context_id.as_deref(),
        );
        ingress_timing.cache_context_ms =
            cache_started.map(|start| start.elapsed().as_millis() as u64);
    }
    let continuation = match client_wire_api {
        WireApi::GeminiInteractions => crate::gateway::continuation::interactions::prepare(
            &runtime,
            &key.id,
            &request_json,
            now_ms(),
        ),
        WireApi::Responses => {
            prepare_response_continuation(&runtime, &key.id, &mut request_json, now_ms(), None)
        }
        WireApi::Gemini => crate::gateway::continuation::gemini::prepare(
            &runtime,
            &key.id,
            &request_json,
            now_ms(),
        ),
        WireApi::ChatCompletions | WireApi::Messages => Ok(Default::default()),
    };
    let continuation = match continuation {
        Ok(continuation) => continuation,
        Err(()) => {
            return RejectedRequest {
                request_id: &request_id,
                attempt: 0,
                local_key_id: &key.id,
                requested_model: &requested_model,
                resolved_model: None,
                client_context_id: client_identity.context_id.as_deref(),
                wire_api: client_wire_api,
                transport,
                service_tier: service_tier_policy.selected_tier(),
            }
            .respond_continuation(&runtime, started);
        }
    };

    let protocols = candidate_protocols(client_wire_api);
    let resolved_model = if message_thread.is_some() {
        // Thread admission checks the exact Messages owner after resolving
        // model permissions, independent of preference or temporary health.
        runtime.resolve_configured_model(&key, &requested_model, protocols)
    } else {
        let access_started = detailed.then(std::time::Instant::now);
        let access_owner = continuation
            .affinity_key
            .as_deref()
            .filter(|_| continuation.requires_owner)
            .and_then(|affinity| runtime.response_affinity_candidate(affinity, now_ms()));
        runtime
            .refresh_basis_points_access_for_request(
                &key,
                &requested_model,
                protocols,
                access_owner.as_deref(),
            )
            .await;
        ingress_timing.bps_access_refresh_ms =
            access_started.map(|start| start.elapsed().as_millis() as u64);
        runtime
            .resolve_visible_model(&key, &requested_model, protocols, now_ms())
            .or_else(|| {
                runtime.resolve_retained_continuation_model(
                    &key,
                    &requested_model,
                    protocols,
                    &request_json,
                    now_ms(),
                )
            })
            .or_else(|| {
                let resolved =
                    runtime.resolve_configured_model(&key, &requested_model, protocols)?;
                (runtime.route_recovery_enabled()
                    || runtime.basis_points_access_failed_for_model(&key, &resolved, protocols))
                .then_some(resolved)
            })
    };
    let Some(resolved_model) = resolved_model else {
        if message_thread
            .as_ref()
            .is_some_and(|thread| thread.previous().is_some())
        {
            return adapter_error_response(
                AdapterError::message_thread_unavailable(true),
                Some(&request_id),
            );
        }
        return api_error(
            StatusCode::NOT_FOUND,
            "model is not available in this managed pool",
            error_codes::MODEL_NOT_FOUND,
        );
    };
    if capture_pool_tier {
        service_tier_policy.capture_pool_default(
            &runtime,
            &resolved_model,
            &runtime.client_service_tiers(&key, &resolved_model, client_wire_api),
        );
    }
    if client_wire_api == WireApi::Responses
        && !is_transport_handoff
        && background_kind.is_none()
        && let Err(error) = recover_siwc_codex_compaction(
            &runtime,
            &key,
            &resolved_model,
            &headers,
            &mut request_json,
            CodexCompactionIngress::Http { stream },
        )
    {
        return adapter_error_response(error, Some(&request_id));
    }
    // Scope the captured hint to the model admitted for this transport.
    let prompt_affinity_key = if use_prompt_affinity {
        client_identity.prompt_affinity_key(&runtime, &key.id, &resolved_model, &request_json)
    } else {
        None
    };
    let responses_lite = (client_wire_api == WireApi::Responses)
        .then(|| headers.get(CODEX_RESPONSES_LITE_HEADER).cloned())
        .flatten();
    let forwarded_headers = match client_wire_api {
        WireApi::Messages => forwarded_messages_headers(&headers),
        WireApi::Responses | WireApi::ChatCompletions => {
            let mut forwarded = forwarded_codex_headers(&headers, &request_id);
            if let Some(cache_key) = grok_cache_header(&headers) {
                // Retain the hint until dispatch can qualify the exact endpoint.
                forwarded.insert(GROK_CACHE_HEADER, cache_key);
            }
            forwarded
        }
        WireApi::Gemini | WireApi::GeminiInteractions => {
            super::super::request::forwarded_bridge_gemini_headers(&headers)
        }
    };
    let (state, allow_previous_response_reset) = match recovery {
        Some(recovery) => recovery.into_state(u16::from(budget.dispatches())),
        None => (AttemptState::from_prepared(continuation), true),
    };
    execute_request(RequestExecution {
        started: request_started,
        ingress_timing,
        tool_policy,
        runtime: runtime.clone(),
        key,
        request: request_json,
        service_tier_policy,
        requested_model,
        resolved_model,
        stream,
        request_id,
        forwarded_headers,
        explicit_dialog: client_identity.explicit_dialog,
        client_context_id: client_identity.context_id,
        prompt_affinity_key,
        siwc_socket_context,
        state,
        client_wire_api,
        message_thread,
        responses_lite,
        allow_previous_response_reset,
        budget,
        transport,
        transport_fallback,
        reserved_candidate,
    })
    .await
}

fn blocked_background_response(
    stream: bool,
    request_id: &str,
    kind: CodexBackgroundTask,
) -> Response<Body> {
    let status = kind.blocked_status();
    if !status.is_success() {
        return api_error(status, CODEX_MEMORY_DISABLED_MESSAGE, kind.blocked_code());
    }
    let response_body = if stream {
        format!(
            "event: response.completed\ndata: {}\n\n",
            kind.blocked_completion(request_id, None)
        )
    } else {
        kind.blocked_response(request_id).to_string()
    };
    Response::builder()
        .status(status)
        .header(
            CONTENT_TYPE,
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .body(Body::from(response_body))
        .expect("blocked response builder is valid")
}
