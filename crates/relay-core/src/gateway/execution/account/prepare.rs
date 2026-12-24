use super::super::super::errors::AttemptFailure;
use super::super::super::request::{
    AccountEndpoint, RequestToolPolicy, ServiceTierPolicy, account_endpoint_url,
};
use super::super::super::response::route_error_origin;
use super::super::compatibility::basis_points_admission_error;
use super::super::preparation::{PreparationError, encode_body};
use super::super::state::RetryState;
use super::super::transport_policy::{
    prepare_siwc_body, prepare_siwc_compaction, responses_lite_header,
};
use crate::protocol::AdapterError;
use crate::runtime::{AccountTransport, AuthenticatedKey, ExecutorRoute, RouteAttemptContext};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::usage::{ReasoningEffortDiagnostics, RequestPreparationDiagnostics, ToolUseDiagnostics};
use crate::{ErrorOrigin, GatewayRuntime};
use axum::http::HeaderValue;
use serde_json::Value;
use std::borrow::Cow;

pub(super) struct PreparedAccountAttempt {
    pub(super) preparation: RequestPreparationDiagnostics,
    pub(super) route: ExecutorRoute,
    pub(super) route_responses_lite: Option<HeaderValue>,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) upstream_url: url::Url,
    pub(super) upstream_body: Value,
    pub(super) payload: AccountPayload,
    pub(super) reasoning_effort: ReasoningEffortDiagnostics,
    pub(super) tool_use: ToolUseDiagnostics,
}

pub(super) enum AccountPayload {
    Encoded(Vec<u8>),
    /// Encoded at dispatch after catalog preparation and image resolution.
    BasisPoints(super::super::basis_points::RequestCatalog),
}

pub(super) struct AccountPrepareInput<'a> {
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) request: &'a mut Value,
    pub(super) resolved_model: &'a str,
    pub(super) endpoint: AccountEndpoint,
    pub(super) responses_lite: &'a Option<HeaderValue>,
    pub(super) rewrite_model: bool,
    pub(super) service_tier_policy: &'a ServiceTierPolicy,
    pub(super) tool_policy: &'a mut RequestToolPolicy,
    pub(super) candidate_id: &'a str,
    pub(super) attempt: RouteAttemptContext,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) retry: &'a mut RetryState,
}

/// Turn one reserved account into a serialized upstream attempt. A route that
/// cannot carry this endpoint continues the loop; a client-shaped body returns
/// immediately.
pub(super) fn prepare_account_attempt(
    account_prepare_input: AccountPrepareInput<'_>,
) -> Result<Box<PreparedAccountAttempt>, PreparationError> {
    let AccountPrepareInput {
        runtime,
        key,
        request,
        resolved_model,
        endpoint,
        responses_lite,
        rewrite_model,
        service_tier_policy,
        tool_policy,
        candidate_id,
        attempt,
        budget,
        retry,
    } = account_prepare_input;
    let RetryState {
        last_failure,
        last_adapter_error,
        ..
    } = retry;
    let Some(mut route) = runtime.executor_route(
        candidate_id,
        resolved_model,
        &key.scope_snapshot(),
        &[crate::WireApi::Responses],
        false,
    ) else {
        return Err(PreparationError::NextCandidate);
    };
    if route.account_id.is_none() {
        return Err(PreparationError::NextCandidate);
    }
    runtime
        .validate_key_upstream_protocol(key, &route, request, crate::unix_time_ms())
        .map_err(|error| PreparationError::skip(error, last_adapter_error))?;
    let selected_service_tier = service_tier_policy
        .prepare_route(request, &mut route)
        .map_err(|error| PreparationError::skip(error, last_adapter_error))?;
    route.attempt = attempt;
    let basis_points_route = route.account_transport == AccountTransport::ExcelBasisPoints;
    let siwc_route = route.account_transport == AccountTransport::Siwc;
    if siwc_route && endpoint == AccountEndpoint::AlphaSearch {
        return Err(PreparationError::Reject(
            AdapterError::parameter_unsupported_for("endpoint"),
        ));
    }
    if basis_points_route
        && let Some(error) = basis_points_admission_error(
            request,
            service_tier_policy,
            selected_service_tier,
            endpoint != AccountEndpoint::Wake,
        )
    {
        return Err(PreparationError::skip(error, last_adapter_error));
    }
    let selected_error_origin = route_error_origin(&route);
    let upstream_url = account_upstream_url(&route, endpoint, basis_points_route, last_failure)
        .ok_or(PreparationError::NextCandidate)?;
    let route_responses_lite = responses_lite_header(&route, request, responses_lite.as_ref())
        .map_err(PreparationError::InvalidRequest)?;
    let mut upstream_body = prepare_account_upstream_body(
        request,
        &route.source_model,
        rewrite_model,
        endpoint,
        route_responses_lite.is_some(),
        basis_points_route,
    );
    if let Some(timezone) = runtime.request_timezone(candidate_id) {
        crate::request_timezone::rewrite_request_timezone(upstream_body.to_mut(), &timezone);
    }
    let siwc_summary = siwc_route && endpoint == AccountEndpoint::Compact;
    if siwc_summary {
        let fields = upstream_body
            .to_mut()
            .as_object_mut()
            .expect("validated account request");
        if !super::super::super::compaction::prepare_routed_compaction_request(fields) {
            return Err(PreparationError::Reject(AdapterError::invalid_request()));
        }
        let compaction = prepare_siwc_compaction(&upstream_body)
            .map_err(|error| PreparationError::from_adapter(error, last_adapter_error))?;
        upstream_body = Cow::Owned(compaction.request(&upstream_body).clone());
    }
    if !siwc_summary {
        tool_policy.capture_forwarded_catalog(&upstream_body);
    }
    let mut preparation = RequestPreparationDiagnostics::default();
    if siwc_route {
        preparation.siwc_output_limit_omitted = prepare_siwc_body(
            upstream_body.to_mut(),
            &mut route,
            &key.id,
            resolved_model,
            siwc_summary.then_some(budget),
        )
        .map_err(|error| {
            if error.parameter() == Some("previous_response_id") {
                PreparationError::Reject(error)
            } else {
                PreparationError::skip(error, last_adapter_error)
            }
        })?;
        if siwc_summary {
            tool_policy.capture_forwarded_catalog(&upstream_body);
        }
    }
    let (payload, reasoning_effort) = if basis_points_route {
        let mut catalog = super::super::basis_points::RequestCatalog::default();
        let prepared = super::super::basis_points::prepare_request_with_catalog(
            &upstream_body,
            &mut preparation.schema_validation_ms,
            tool_policy.diagnostics.client_context.is_some(),
            &mut catalog,
        )
        .map_err(|error| PreparationError::from_adapter(error, last_adapter_error))?;
        upstream_body = Cow::Owned(prepared);
        (
            AccountPayload::BasisPoints(catalog),
            ReasoningEffortDiagnostics::from_basis_points_bodies(
                request,
                &upstream_body,
                crate::WireApi::Responses,
            ),
        )
    } else {
        (
            AccountPayload::Encoded(encode_body(&upstream_body)?),
            ReasoningEffortDiagnostics::from_bodies(
                request,
                &upstream_body,
                crate::WireApi::Responses,
                crate::WireApi::Responses,
            ),
        )
    };
    let tool_use = tool_policy.diagnostics.clone();
    Ok(Box::new(PreparedAccountAttempt {
        preparation,
        route,
        route_responses_lite,
        selected_error_origin,
        upstream_url,
        upstream_body: upstream_body.into_owned(),
        payload,
        reasoning_effort,
        tool_use,
    }))
}

fn account_upstream_url(
    route: &ExecutorRoute,
    endpoint: AccountEndpoint,
    basis_points_route: bool,
    last_failure: &mut Option<AttemptFailure>,
) -> Option<url::Url> {
    if basis_points_route || route.account_transport == AccountTransport::Siwc {
        return Some(route.upstream_url.clone());
    }
    let upstream_url = account_endpoint_url(route.upstream_url.clone(), endpoint);
    if upstream_url.is_none() {
        *last_failure = Some(AttemptFailure::invalid_request());
    }
    upstream_url
}

fn prepare_account_upstream_body<'a>(
    request: &'a Value,
    source_model: &str,
    rewrite_model: bool,
    endpoint: AccountEndpoint,
    native_responses_lite: bool,
    basis_points_route: bool,
) -> Cow<'a, Value> {
    // BPS creates its own wire history. Borrow the client body until a real
    // route-specific rewrite needs ownership instead of cloning it twice.
    let mut upstream_body = if basis_points_route {
        Cow::Borrowed(request)
    } else {
        Cow::Owned(request.clone())
    };
    if rewrite_model && request["model"].as_str() != Some(source_model) {
        upstream_body
            .to_mut()
            .as_object_mut()
            .unwrap()
            .insert("model".to_string(), Value::String(source_model.to_string()));
    }
    if native_responses_lite {
        let object = upstream_body
            .to_mut()
            .as_object_mut()
            .expect("validated Responses Lite request");
        if endpoint == AccountEndpoint::Compact {
            crate::gateway::request::normalize_compact_account_request(object, true);
        } else {
            crate::gateway::request::normalize_account_request(object, true);
        }
    }
    // Empty context_management is omitted by BPS preparation itself.
    upstream_body
}

#[cfg(test)]
mod tests;
