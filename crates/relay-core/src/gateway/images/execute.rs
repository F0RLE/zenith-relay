use super::super::errors::{AttemptFailure, cooldown_error};
use super::super::execution::attempt_error_response;
use super::super::now_ms;
use super::super::request::request_id;
use super::{IMAGE_PROTOCOLS, ImageEndpoint, PreparedImageRequest};
use crate::runtime::{AdmissionRoute, AuthenticatedKey, RouteAttemptContext};
use crate::scheduler::rotation::RotationOperation;
use crate::{ErrorOrigin, GatewayRuntime};
use attempt::SelectedImageRoute;
use attempt::run_selected_attempt;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use std::collections::HashSet;
use std::sync::Arc;

mod attempt;
mod response;
mod stream;

const INCOMPLETE_IMAGE: &str =
    "The image response was incomplete. Check the result and usage before resending.";

pub(super) enum ImageAttemptStep {
    Retry(AttemptFailure),
    Respond(Response<Body>),
}

pub(super) async fn execute_prepared(
    runtime: Arc<GatewayRuntime>,
    key: AuthenticatedKey,
    prepared: PreparedImageRequest,
    endpoint: ImageEndpoint,
    started: tokio::time::Instant,
    ingress: crate::runtime::RequestIngressTiming,
) -> Response<Body> {
    let request_id = request_id();
    let mut budget = crate::scheduler::rotation::SharedRequestBudget::for_incoming_request(
        runtime.request_dispatch_budget(),
    );
    let retained = prepared.retained_request_bytes();
    budget.retain_input_bytes(retained);
    budget.work = crate::scheduler::rotation::WorkEstimate::new(retained, 0);
    let scope = runtime.track_request_usage_from(&request_id, &budget, started, ingress);
    let response =
        execute_attempts(&runtime, &key, &prepared, endpoint, &request_id, &budget).await;
    let streaming = response.status().is_success()
        && crate::transport::has_event_stream_content_type(response.headers());
    scope.finish(response.status().as_u16(), streaming);
    response
}

async fn execute_attempts(
    runtime: &Arc<GatewayRuntime>,
    key: &AuthenticatedKey,
    prepared: &PreparedImageRequest,
    endpoint: ImageEndpoint,
    request_id: &str,
    budget: &crate::scheduler::rotation::SharedRequestBudget,
) -> Response<Body> {
    let route = AdmissionRoute {
        key,
        model: &prepared.resolved_model,
        protocols: IMAGE_PROTOCOLS,
        tried: &HashSet::new(),
        response_affinity: None,
        operation: RotationOperation::Image,
    };
    let mut tried = HashSet::new();
    let mut last_failure = None;
    let mut last_failure_origin = ErrorOrigin::Relay;

    loop {
        budget.configure_retry_window(runtime.route_recovery_window_ms(), false);
        if !budget.can_dispatch() {
            break;
        }
        let selection_started = runtime.diagnostics_enabled().then(std::time::Instant::now);
        let Some((selected, lease)) = runtime
            .select_and_reserve_route(
                AdmissionRoute {
                    tried: &tried,
                    ..route
                },
                None,
                now_ms(),
                budget,
            )
            .await
        else {
            break;
        };
        tried.insert(selected.candidate_id.clone());
        let Some(mut route) = runtime.image_executor_route(
            &selected.candidate_id,
            &prepared.resolved_model,
            &key.scope_snapshot(),
            IMAGE_PROTOCOLS,
        ) else {
            continue;
        };
        route.attempt = RouteAttemptContext::selected(
            selected.half_open_probe,
            selected.diagnostics,
            crate::UsageTransport::Http,
            prepared.client_context_id.as_deref(),
        );
        if let Some(started) = selection_started {
            runtime.record_request_selection(request_id, started, None, None);
        }
        let lease = Arc::new(lease);
        let route_origin = super::super::response::route_error_origin(&route);
        match run_selected_attempt(SelectedImageRoute {
            runtime,
            key,
            prepared,
            endpoint,
            request_id,
            budget,
            lease: &lease,
            route,
        })
        .await
        {
            ImageAttemptStep::Retry(failure) => {
                last_failure = Some(failure);
                last_failure_origin = route_origin;
            }
            ImageAttemptStep::Respond(response) => return response,
        }
    }

    if let Some(error) = super::super::errors::admission_error(budget) {
        return error;
    }
    let failure = last_failure.unwrap_or_else(AttemptFailure::no_candidate);
    if let Some((retry_at, reason)) = runtime.all_applicable_cooldown(route, now_ms())
        && (failure.status == StatusCode::TOO_MANY_REQUESTS || reason.blocking_category().is_some())
    {
        return cooldown_error(
            retry_at,
            Some(&failure),
            reason,
            last_failure_origin,
            Some(request_id),
        );
    }
    let origin = last_failure_origin.for_category(failure.category);
    attempt_error_response(failure, None, origin, request_id)
}
