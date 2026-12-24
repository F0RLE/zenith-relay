use super::super::*;
use super::ConnectTrace;

pub(in crate::gateway::websocket) fn settle_and_record_connect_failure(
    trace: &ConnectTrace<'_>,
    failure: &GatewayFailure,
    headers: Option<&HeaderMap>,
) {
    settle_and_record_connect_failure_with_hint(
        trace,
        failure,
        headers,
        RateLimitBodyHint::default(),
    );
}

pub(super) fn settle_and_record_connect_failure_with_hint(
    trace: &ConnectTrace<'_>,
    failure: &GatewayFailure,
    headers: Option<&HeaderMap>,
    hint: RateLimitBodyHint,
) {
    let failure_state = settle_classified_failure(
        trace.runtime,
        trace.lease,
        &trace.route.source_model,
        failure.status,
        failure.category,
        headers.unwrap_or(&HeaderMap::new()),
        hint,
    );
    record_connect_rejection(trace, failure, None, Some(failure_state));
}

pub(super) fn record_connect_affinity_miss(trace: &ConnectTrace<'_>, status: StatusCode) {
    let event = connect_usage(
        trace,
        status.as_u16(),
        error_codes::RESPONSE_AFFINITY_MISS,
        Some(crate::AttemptOutcome::RetryRepair),
    );
    emit_usage(trace.runtime, event);
}

pub(super) fn record_connect_repair(trace: &ConnectTrace<'_>, failure: &GatewayFailure) {
    record_connect_rejection(
        trace,
        failure,
        Some(crate::AttemptOutcome::RetryRepair),
        None,
    );
}

pub(super) fn record_connect_returned_failure(trace: &ConnectTrace<'_>, failure: &GatewayFailure) {
    record_connect_rejection(
        trace,
        failure,
        Some(crate::AttemptOutcome::ReturnedFailure),
        None,
    );
}

pub(in crate::gateway::websocket) fn record_connect_rejection(
    trace: &ConnectTrace<'_>,
    failure: &GatewayFailure,
    outcome: Option<crate::AttemptOutcome>,
    settled: Option<FailureState>,
) {
    let mut event = connect_usage(trace, failure.status.as_u16(), failure.category, outcome);
    event.upstream_error = failure.upstream_error.as_deref().cloned();
    if let Some(state) = settled {
        apply_failure_state(&mut event, state);
    }
    emit_usage(trace.runtime, event);
}

pub(super) fn record_identifier_repair(trace: &ConnectTrace<'_>) {
    let event = connect_usage(
        trace,
        400,
        error_codes::UPSTREAM_INVALID_REQUEST,
        Some(crate::AttemptOutcome::RetryRepair),
    );
    emit_usage(trace.runtime, event);
}

fn connect_usage(
    trace: &ConnectTrace<'_>,
    status: u16,
    category: &str,
    outcome: Option<crate::AttemptOutcome>,
) -> UsageEvent {
    let category = Some(category.to_owned());
    let mut event = if let Some(event) = trace.event {
        let mut event = event.clone();
        event.success = false;
        event.http_status = status;
        event.error_category = category;
        event.latency_ms = trace.started.elapsed().as_millis() as u64;
        event
    } else {
        let reasoning = trace.request.reasoning_effort_for(trace.route);
        usage_event(
            UsageAttempt {
                request_id: &trace.request.request_id,
                attempt: trace.attempt,
                local_key_id: &trace.key.id,
                route: trace.route,
                reasoning_effort: Some(&reasoning),
                requested_model: &trace.request.requested_model,
                tool_use: trace.request.tool_use_for(trace.route),
            },
            false,
            status,
            category,
            trace.started.elapsed().as_millis() as u64,
        )
    };
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = outcome;
    }
    event
}
