use super::super::fallback::websocket_transport_fallback_status;
use super::super::*;
use super::recovery::{ContinuationRejection, ContinuationRepair};
use super::telemetry::{
    record_connect_affinity_miss, record_connect_repair, record_connect_returned_failure,
    settle_and_record_connect_failure_with_hint,
};
use super::{ConnectProgress, ConnectScope};
use crate::gateway::errors::{
    RejectionBody, blocks_rejection_repair, previous_response_not_found_value,
    prompt_cache_write_rejected, retryable_failure,
};

pub(super) enum UpgradeAction {
    ContinueCandidates,
    Break,
    Fail(GatewayFailure),
}

pub(super) async fn handle_upgrade_rejection(
    upgrade: super::super::transport::UpgradeResponse,
    status: StatusCode,
    response_headers: &HeaderMap,
    prepared: &crate::runtime::PreparedAuthorization,
    scope: &mut ConnectScope<'_>,
    progress: &mut ConnectProgress<'_>,
) -> Result<UpgradeAction, GatewayFailure> {
    let runtime = scope.runtime;
    let route = scope.route;
    let lease = scope.lease;
    let source_error_origin = scope.source_error_origin;
    let upgrade_response = upgrade.into_inner();
    let error_body = timeout(
        UPSTREAM_CONNECT_TIMEOUT,
        crate::transport::collect_limited(upgrade_response, MAX_WEBSOCKET_ERROR_BYTES),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let body = RejectionBody::from_optional(error_body.as_deref());
    let failure = GatewayFailure::upstream_rejection(
        status,
        &body,
        Some(response_headers),
        source_error_origin,
    )
    .apply_degraded_route_policy(runtime);
    if blocks_rejection_repair(failure.category) {
        record_connect_returned_failure(&scope.trace(), &failure);
        return Ok(UpgradeAction::Fail(failure));
    }
    if error_body.as_deref().is_some_and(|body| {
        scope
            .request
            .repair_legacy_tool_links(progress.repairs, body)
    }) {
        reopen_reserved_candidate(progress, lease);
        return Ok(UpgradeAction::ContinueCandidates);
    }
    if websocket_transport_fallback_status(status) {
        runtime.mark_websocket_http_only(
            &GatewayRuntime::websocket_capability_scope(route, prepared),
            &scope.request.resolved_model,
            &prepared.incarnation(),
            now_ms(),
        );
        *progress.http_fallback_origin = Some(source_error_origin);
        *progress.last_failure = Some(GatewayFailure::websocket_http_fallback(source_error_origin));
        return Ok(UpgradeAction::ContinueCandidates);
    }
    let rejection = ContinuationRejection::new(
        status,
        failure.category,
        body.bytes(),
        body.json().is_some_and(previous_response_not_found_value),
        scope.request,
    );
    if let Some(repair) = rejection.try_repair(scope, progress.repairs)? {
        match repair {
            ContinuationRepair::MissingParent => {
                record_connect_affinity_miss(&scope.trace(), status);
                reopen_reserved_candidate(progress, lease);
            }
            ContinuationRepair::StaleToolHistory => record_connect_repair(&scope.trace(), &failure),
            ContinuationRepair::ModelSwitch => {}
        }
        *progress.last_failure = Some(failure);
        return Ok(UpgradeAction::ContinueCandidates);
    }
    if prompt_cache_write_rejected(body.bytes()) {
        runtime.reject_prompt_affinity(lease);
        settle_and_record_connect_failure_with_hint(
            &scope.trace(),
            &failure,
            Some(response_headers),
            body.retry_hint(),
        );
        *progress.last_failure = Some(failure);
        return Ok(UpgradeAction::ContinueCandidates);
    }
    if rejection.affinity_miss {
        rejection.record_missing_parent(scope, progress);
        *progress.last_failure = Some(failure);
        if scope.response_affinity_hit {
            return Ok(UpgradeAction::Break);
        }
        return Ok(UpgradeAction::ContinueCandidates);
    }
    if retryable_failure(
        status,
        failure.category,
        scope.request.has_previous_response_id(),
    ) {
        settle_and_record_connect_failure_with_hint(
            &scope.trace(),
            &failure,
            Some(response_headers),
            body.retry_hint(),
        );
        if scope.response_affinity_hit
            && !scope.request.requires_affinity_owner
            && !lease.has_transient_retry()
        {
            scope.request.response_affinity_key = None;
        }
        *progress.last_failure = Some(failure);
        return Ok(UpgradeAction::ContinueCandidates);
    }
    record_connect_returned_failure(&scope.trace(), &failure);
    Ok(UpgradeAction::Fail(failure))
}

fn reopen_reserved_candidate(progress: &mut ConnectProgress<'_>, lease: &CandidateLease) {
    progress.tried.remove(lease.candidate_id());
    lease.allow_rotation_repair();
}
