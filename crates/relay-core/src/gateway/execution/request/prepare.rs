use super::super::super::request::ServiceTierPolicy;
use super::super::basis_points::discovery::native::CatalogRequest;
use super::super::compatibility::basis_points_admission_error;
use super::super::preparation::{PreparationError, encode_body};
use super::super::state::RetryState;
use super::super::transport_policy::{
    prepare_siwc_body, prepare_siwc_compaction, responses_lite_header,
};
use super::prelude::*;
use crate::protocol::BridgedCompaction;
use crate::runtime::{ExecutorRoute, RouteAttemptContext};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::usage::{RequestPreparationDiagnostics, ToolUseDiagnostics};

pub(super) struct PreparedRequestAttempt {
    pub(super) preparation: RequestPreparationDiagnostics,
    pub(super) route: ExecutorRoute,
    pub(super) source_model: String,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) account_route: bool,
    pub(super) basis_points_route: bool,
    pub(super) route_responses_lite: Option<HeaderValue>,
    pub(super) client_stream: bool,
    pub(super) stream: bool,
    pub(super) summarize: bool,
    pub(super) adapter_request: PreparedAdapterRequest,
    pub(super) basis_points_request: Option<super::super::basis_points::PreparedClientRequest>,
    pub(super) siwc_catalog_request: Option<CatalogRequest>,
    pub(super) reasoning_effort: ReasoningEffortDiagnostics,
    pub(super) adapter_is_passthrough: bool,
    /// BPS is encoded only after catalog preparation and image resolution.
    pub(super) request_body: Option<Vec<u8>>,
    pub(super) tool_use: ToolUseDiagnostics,
}

pub(super) struct RequestPrepareInput<'a> {
    pub(super) route: ExecutorRoute,
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) request: &'a mut Value,
    pub(super) resolved_model: &'a str,
    pub(super) request_id: &'a str,
    pub(super) client_wire_api: WireApi,
    pub(super) stream: bool,
    pub(super) responses_lite: &'a Option<HeaderValue>,
    pub(super) service_tier_policy: &'a ServiceTierPolicy,
    pub(super) tool_policy: &'a mut RequestToolPolicy,
    pub(super) candidate_id: &'a str,
    pub(super) attempt: RouteAttemptContext,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) retry: &'a mut RetryState,
}

/// Build the upstream body for one reserved route. An incompatible route
/// continues the attempt loop; a client-shaped body returns immediately.
pub(super) fn prepare_request_attempt(
    request_prepare_input: RequestPrepareInput<'_>,
) -> Result<Box<PreparedRequestAttempt>, PreparationError> {
    let RequestPrepareInput {
        mut route,
        runtime,
        key,
        request,
        resolved_model,
        request_id,
        client_wire_api,
        stream,
        responses_lite,
        service_tier_policy,
        tool_policy,
        candidate_id,
        attempt,
        budget,
        retry,
    } = request_prepare_input;
    let RetryState {
        last_adapter_error, ..
    } = retry;
    debug_assert_eq!(client_wire_api, route.client_wire_api);
    let selected_service_tier = service_tier_policy
        .prepare_route(request, &mut route)
        .map_err(|error| PreparationError::skip(error, last_adapter_error))?;
    route.attempt = attempt;
    let selected_error_origin = route_error_origin(&route);
    let source_model = route.source_model.clone();
    let account_route = route.account_id.is_some();
    let basis_points_route = route.account_transport == AccountTransport::ExcelBasisPoints;
    let siwc_route = route.account_transport == AccountTransport::Siwc;
    if basis_points_route
        && let Some(error) =
            basis_points_admission_error(request, service_tier_policy, selected_service_tier, false)
    {
        return Err(PreparationError::skip(error, last_adapter_error));
    }
    let route_responses_lite = responses_lite_header(&route, request, responses_lite.as_ref())
        .map_err(PreparationError::InvalidRequest)?;
    let previous_continuation = load_prepared_continuation(runtime, &route, &key.id, request)
        .map_err(PreparationError::Reject)?;
    let client_stream = stream;
    // Never mutate the original: another candidate may support the search tool.
    let adjusted = route
        .profile_request(request)
        .map_err(|error| PreparationError::skip(error, last_adapter_error))?;
    let filtered = crate::gateway::request::profile::filtered_count(request, &adjusted);
    let request = adjusted.as_ref();
    let compaction_plan =
        prepare_attempt_compaction(client_wire_api, &route, request, last_adapter_error)?;
    let should_summarize = compaction_plan.summarize();
    let upstream_stream = if should_summarize { false } else { stream };
    if should_summarize && client_stream {
        runtime.set_route_streaming(&mut route, false);
    }
    let mut adapter_request = translate_prepared_request(
        runtime,
        &route,
        client_wire_api,
        &compaction_plan,
        request,
        &source_model,
        upstream_stream,
        previous_continuation,
        request_id,
        last_adapter_error,
    )?;
    carry_public_cache_key(&mut adapter_request, request, &route);
    if account_route && !siwc_route {
        normalize_prepared_account_body(
            &mut adapter_request,
            route_responses_lite.is_some(),
            &key.id,
            resolved_model,
            route.attempt.client_context_id.as_deref(),
        );
    }
    if account_route {
        runtime.apply_request_timezone(candidate_id, adapter_request.upstream_body_mut());
    }
    let siwc_catalog_request = if siwc_route && !should_summarize {
        // Include the hosted clock before discovery snapshots the root tools.
        if client_wire_api == WireApi::Responses
            && crate::gateway::request::prepare_siwc_codex_persistent(
                adapter_request.upstream_body_mut(),
                &source_model,
            )
        {
            runtime.bind_siwc_persistent(&mut route);
        }
        CatalogRequest::select(adapter_request.upstream_body(), budget)
    } else {
        None
    };
    if !siwc_route {
        tool_policy.capture_forwarded_catalog(adapter_request.upstream_body());
    }
    let mut preparation = RequestPreparationDiagnostics::default();
    if route.diagnostics_enabled
        && let PreparedAdapterRequest::Translated { request } = &adapter_request
    {
        preparation.conversion = Some(request.diagnostics());
    }
    if siwc_route {
        preparation.siwc_summary = route.diagnostics_enabled.then_some(should_summarize);
        preparation.siwc_output_limit_omitted = prepare_siwc_body(
            adapter_request.upstream_body_mut(),
            &mut route,
            &key.id,
            resolved_model,
            should_summarize.then_some(budget),
        )
        .map_err(|error| {
            if error.parameter() == Some("previous_response_id") {
                PreparationError::Reject(error)
            } else {
                PreparationError::from_adapter(error, last_adapter_error)
            }
        })?;
        if siwc_catalog_request.is_none() {
            tool_policy.capture_forwarded_catalog(adapter_request.upstream_body());
        }
    }
    let basis_points_request = if basis_points_route {
        let original = rewrite_basis_points_body(
            &mut adapter_request,
            &mut preparation.schema_validation_ms,
            tool_policy.diagnostics.client_context.is_some(),
        )
        .map_err(|error| PreparationError::from_adapter(error, last_adapter_error))?;
        route.cache_context_relay_prefix = original.relay_prefix();
        Some(original.with_agent_messages(runtime.agent_message_context(&key.id)))
    } else {
        None
    };
    let reasoning_effort = if basis_points_route {
        ReasoningEffortDiagnostics::from_basis_points_bodies(
            request,
            adapter_request.upstream_body(),
            client_wire_api,
        )
    } else {
        ReasoningEffortDiagnostics::from_bodies(
            request,
            adapter_request.upstream_body(),
            client_wire_api,
            route.adapter.upstream_protocol(client_wire_api).wire_api(),
        )
    };
    let adapter_is_passthrough = adapter_request.is_passthrough();
    // Discovery observes and encodes the final wire body at dispatch.
    let request_body = if siwc_catalog_request.is_none() {
        tool_policy.observe_cache_context(runtime, &mut route, adapter_request.upstream_body_mut());
        (!basis_points_route)
            .then(|| encode_body(adapter_request.upstream_body()))
            .transpose()?
    } else {
        None
    };
    let mut tool_use = tool_policy.diagnostics.clone();
    tool_use.filtered_tool_count = filtered;
    Ok(Box::new(PreparedRequestAttempt {
        preparation,
        route,
        source_model,
        selected_error_origin,
        account_route,
        basis_points_route,
        route_responses_lite,
        client_stream,
        stream: upstream_stream,
        summarize: should_summarize,
        adapter_request,
        basis_points_request,
        siwc_catalog_request,
        reasoning_effort,
        adapter_is_passthrough,
        request_body,
        tool_use,
    }))
}

fn carry_public_cache_key(
    adapter: &mut PreparedAdapterRequest,
    request: &Value,
    route: &ExecutorRoute,
) {
    use crate::sources::TextCacheContract;

    if route.account_id.is_none()
        && matches!(
            (
                route.client_wire_api,
                route
                    .adapter
                    .upstream_protocol(route.client_wire_api)
                    .wire_api()
            ),
            (WireApi::Responses, WireApi::ChatCompletions)
                | (WireApi::ChatCompletions, WireApi::Responses)
        )
        && TextCacheContract::for_endpoint(&route.upstream_url).is_some()
        && let Some(key) = request
            .get("prompt_cache_key")
            .filter(|value| value.is_string())
    {
        adapter.upstream_body_mut()["prompt_cache_key"] = key.clone();
    }
}

#[allow(clippy::result_large_err)]
fn load_prepared_continuation(
    runtime: &GatewayRuntime,
    route: &ExecutorRoute,
    key_id: &str,
    request: &Value,
) -> Result<Option<crate::AdapterContinuationState>, AdapterError> {
    if !route.adapter.uses_local_continuation_state() {
        return Ok(None);
    }
    runtime.load_adapter_continuation(route, key_id, request, now_ms())
}

fn prepare_attempt_compaction(
    client_wire_api: WireApi,
    route: &ExecutorRoute,
    request: &Value,
    last_adapter_error: &mut Option<AdapterError>,
) -> Result<BridgedCompaction, PreparationError> {
    let siwc_route = route.account_transport == AccountTransport::Siwc;
    if client_wire_api != WireApi::Responses || (route.adapter.is_passthrough() && !siwc_route) {
        return Ok(BridgedCompaction::Unchanged);
    }
    if siwc_route {
        prepare_siwc_compaction(request).map_err(PreparationError::Reject)
    } else {
        crate::protocol::prepare_bridged_compaction(request)
            .map_err(|error| PreparationError::from_adapter(error, last_adapter_error))
    }
}

#[allow(clippy::too_many_arguments)]
fn translate_prepared_request(
    runtime: &GatewayRuntime,
    route: &ExecutorRoute,
    client_wire_api: WireApi,
    compaction: &BridgedCompaction,
    request: &Value,
    source_model: &str,
    stream: bool,
    previous_bridge_state: Option<crate::AdapterContinuationState>,
    request_id: &str,
    last_adapter_error: &mut Option<AdapterError>,
) -> Result<PreparedAdapterRequest, PreparationError> {
    let capabilities = route
        .projection(runtime.reference_catalog_snapshot().as_deref())
        .capabilities;
    route
        .adapter
        .prepare_request_with_capabilities(
            AdapterRequestContext {
                client_wire_api,
                request: compaction.request(request),
                model: source_model,
                stream,
                reasoning_mode: route.reasoning_mode,
                cache_write_ttl: route.cache_write_ttl,
                previous: previous_bridge_state,
                response_scope: &route.candidate_id,
                response_id_seed: request_id,
            },
            &capabilities,
        )
        .map_err(|error| PreparationError::from_adapter(error, last_adapter_error))
}

fn normalize_prepared_account_body(
    adapter_request: &mut PreparedAdapterRequest,
    responses_lite: bool,
    local_key_id: &str,
    model: &str,
    client_context_id: Option<&str>,
) {
    let upstream_body = adapter_request.upstream_body_mut();
    let Value::Object(upstream_fields) = upstream_body else {
        unreachable!("request object was validated before execution")
    };
    normalize_account_request(upstream_fields, responses_lite);
    crate::gateway::request::apply_account_prompt_cache_key(
        upstream_fields,
        local_key_id,
        model,
        client_context_id,
    );
}

fn rewrite_basis_points_body(
    adapter_request: &mut PreparedAdapterRequest,
    schema_validation_ms: &mut Option<u64>,
    diagnostics_enabled: bool,
) -> Result<super::super::basis_points::PreparedClientRequest, AdapterError> {
    // The original is needed by response validation, but need not be copied.
    let original = std::mem::take(adapter_request.upstream_body_mut());
    let (original, prepared) = super::super::basis_points::PreparedClientRequest::prepare(
        original,
        schema_validation_ms,
        diagnostics_enabled,
    )?;
    *adapter_request.upstream_body_mut() = prepared;
    Ok(original)
}
