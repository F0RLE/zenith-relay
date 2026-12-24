use super::UsageLog;
use serde_json::{Value, json};
use zenith_relay_core::AttemptOutcome;

fn classification(row: &UsageLog) -> (&'static str, &'static str, bool) {
    match row
        .routing
        .as_ref()
        .and_then(|routing| routing.attempt_outcome)
    {
        Some(AttemptOutcome::ToolDiscovery) if super::is_discovery_step(row) => {
            ("intermediate", "Intermediate tool-discovery step.", false)
        }
        Some(AttemptOutcome::ToolDiscovery) => (
            "inconsistent",
            "The tool-discovery stage conflicts with success/error evidence; inspect this observation.",
            false,
        ),
        Some(
            AttemptOutcome::RetrySelection
            | AttemptOutcome::RetryRepair
            | AttemptOutcome::RetryAuthorization,
        ) => ("retrying", "Intermediate attempt; Relay continued.", false),
        Some(AttemptOutcome::ExecutionUncertain) => (
            "execution_uncertain",
            "Execution may have started; completion is unknown. Automatic retry is unsafe.",
            true,
        ),
        Some(AttemptOutcome::ClientDisconnected) => (
            "client_disconnected",
            "Client disconnected; provider completion is unknown.",
            true,
        ),
        Some(AttemptOutcome::ReturnedFailure) => {
            ("failed", "Relay returned a failure for this request.", true)
        }
        _ if row.success => (
            "succeeded",
            "Relay completed the request successfully.",
            true,
        ),
        Some(AttemptOutcome::Completed) => (
            "inconsistent",
            "A completed outcome has a false success flag; inspect the retained evidence.",
            false,
        ),
        None if row.http_status >= 400 || row.error_category.is_some() => (
            "failed",
            "The retained observation records a failure.",
            true,
        ),
        None => ("unknown", "Terminal outcome unavailable.", false),
    }
}

pub(super) fn outcome(row: &UsageLog) -> Value {
    let (status, description, terminal) = classification(row);
    json!({
        "status": status, "description": description, "terminal": terminal,
        "stage": row.routing.as_ref().and_then(|routing| routing.attempt_outcome),
        "recordedSuccessFlag": row.success,
    })
}

fn reported_timing(final_request: Option<&UsageLog>, latest_attempt: Option<&UsageLog>) -> Value {
    let duration_ms = final_request.map(|row| row.latency_ms);
    let recorded_ttft_ms = final_request.and_then(|row| row.ttft_ms);
    let latest_attempt_latency_ms = latest_attempt.map(|row| row.latency_ms);
    let routing = final_request.and_then(|row| row.routing.as_ref());
    let transport = routing.and_then(|routing| routing.transport.as_ref());
    let timing = routing.and_then(|routing| routing.request_timing.as_ref());
    let phases = timing.and_then(|timing| timing.phases.as_ref());
    let projected_send = final_request.filter(|row| row.attempt > 0);
    let executor_offset = projected_send.and_then(|_| phases?.executor_offset_ms());
    let from_ingress = |elapsed_ms: Option<u64>| {
        let absolute_ms = executor_offset?.checked_add(elapsed_ms?)?;
        (absolute_ms <= duration_ms?).then_some(absolute_ms)
    };
    let stream = transport.and_then(|transport| transport.stream_response.as_ref());
    let upstream_tool_first_ms =
        from_ingress(stream.and_then(|stream| stream.upstream_tool_first_ms));
    let upstream_tool_first_complete_ms =
        from_ingress(stream.and_then(|stream| stream.upstream_tool_first_complete_ms));
    let client_tool_calls_ready_ms =
        from_ingress(projected_send.and_then(|row| row.tool_use.as_ref()?.tool_calls_ready_ms));
    let post_attempt_ms = phases.and_then(|phases| phases.post_attempt_ms);
    let after_client_ready_ms = phases.and_then(|phases| phases.after_client_ready_ms);
    let elapsed = |start: Option<u64>, end: Option<u64>| end?.checked_sub(start?);
    let first_attempt_phases = phases.filter(|phases| {
        phases.prior_attempts_ms.is_some() || final_request.is_some_and(|row| row.attempt <= 1)
    });
    let request_preparation_ms = first_attempt_phases.and_then(|phases| {
        if phases.prior_attempts_ms.is_some() {
            phases.request_preparation_ms
        } else {
            transport?.request_preparation_ms
        }
    });
    let pre_attempt_unattributed_ms = first_attempt_phases.and_then(|phases| {
        let mut measured = [
            phases.body_read_and_parse_ms,
            phases.bps_access_refresh_ms,
            phases.cache_context_ms,
            phases.candidate_selection_ms,
            request_preparation_ms,
        ]
        .into_iter()
        .flatten();
        let first = measured.next()?;
        let observed = measured.try_fold(first, u64::checked_add)?;
        phases.pre_attempt_ms.checked_sub(observed)
    });
    json!({
        "source": "latest_request_projection_not_sum_of_attempts",
        "coverage": match (final_request, phases) {
            (None, _) => "unavailable",
            (_, Some(_)) => "detailed",
            _ => "basic",
        },
        "durationMs": duration_ms,
        "waiting": timing.and_then(|timing| timing.waiting.as_ref()),
        "upstreamTtftMs": phases.and_then(|phases| phases.upstream_ttft_ms),
        "upstreamReasoningFirstMs": from_ingress(stream.and_then(|stream| stream.upstream_reasoning_first_ms)),
        "upstreamToolFirstMs": upstream_tool_first_ms,
        "upstreamToolFirstCompleteMs": upstream_tool_first_complete_ms,
        "clientToolCallsReadyMs": client_tool_calls_ready_ms,
        "upstreamToolFirstToCompleteMs": elapsed(upstream_tool_first_ms, upstream_tool_first_complete_ms),
        "firstToolCompleteToClientReadyMs": elapsed(upstream_tool_first_complete_ms, client_tool_calls_ready_ms),
        "clientFirstOutputMs": phases.and_then(|phases| phases.client_first_output_ms),
        "clientFirstSseChunkMs": from_ingress(transport.and_then(|transport| transport.client_first_sse_chunk_ms)),
        "clientResponseReadyMs": from_ingress(transport.and_then(|transport| transport.client_response_ready_ms)),
        "recordedTtftMs": recorded_ttft_ms,
        "legacyTtftMs": recorded_ttft_ms.filter(|_| phases.is_none()),
        "latestAttemptLatencyMs": latest_attempt_latency_ms,
        "latestAttemptTtftMs": latest_attempt.and_then(|row| row.ttft_ms),
        "outsideLatestAttemptMs": duration_ms.zip(latest_attempt_latency_ms)
            .and_then(|(duration, attempt)| duration.checked_sub(attempt)),
        "preAttemptMs": first_attempt_phases.map(|phases| phases.pre_attempt_ms),
        "priorAttemptsMs": phases.and_then(|phases| phases.prior_attempts_ms),
        "legacyPreFinalAttemptMs": phases.filter(|_| first_attempt_phases.is_none()).map(|phases| phases.pre_attempt_ms),
        "postAttemptMs": post_attempt_ms,
        "postAttemptBeforeClientReadyMs": post_attempt_ms
            .and_then(|post| post.checked_sub(after_client_ready_ms?)),
        "afterClientReadyMs": after_client_ready_ms,
        "bodyReadAndParseMs": phases.and_then(|phases| phases.body_read_and_parse_ms),
        "bpsAccessRefreshMs": phases.and_then(|phases| phases.bps_access_refresh_ms),
        "cacheContextMs": phases.and_then(|phases| phases.cache_context_ms),
        "candidateSelectionMs": first_attempt_phases.and_then(|phases| phases.candidate_selection_ms),
        "routeCompatibilityMs": first_attempt_phases.and_then(|phases| phases.route_compatibility_ms),
        "routeReservationMs": first_attempt_phases.and_then(|phases| phases.route_reservation_ms),
        "routeReservation": first_attempt_phases.and_then(|phases| phases.route_reservation.as_deref()),
        "requestPreparationMs": request_preparation_ms,
        "preAttemptUnattributedMs": pre_attempt_unattributed_ms,
        "generationMs": final_request.and_then(|row| row.generation_ms),
    })
}

pub(super) fn summarize(
    final_request: Option<&UsageLog>,
    attempts: &[UsageLog],
    truncated: bool,
) -> Value {
    let latest_attempt = final_request
        .filter(|row| row.attempt > 0)
        .and_then(|last| attempts.iter().find(|row| row.attempt == last.attempt));
    let mut sends = attempts.iter().collect::<Vec<_>>();
    let final_send_missing =
        final_request.is_some_and(|last| last.attempt > 0 && latest_attempt.is_none());
    if let Some(last) = final_request.filter(|_| final_send_missing) {
        sends.push(last);
    }
    sends.sort_by_key(|row| row.attempt);
    sends.dedup_by_key(|row| row.attempt);
    let sequence_complete = !truncated
        && final_request.is_some_and(|last| {
            (last.attempt == 0 || !attempts.is_empty())
                && sends.len() == usize::from(last.attempt)
                && sends
                    .iter()
                    .enumerate()
                    .all(|(index, row)| usize::from(row.attempt) == index + 1)
        });
    let count = |status| {
        sends
            .iter()
            .filter(|row| classification(row).0 == status)
            .count()
    };
    let counter = |read: fn(&UsageLog) -> Option<u64>| {
        let mut sum = Some(0_u64);
        let mut observed = 0_usize;
        for row in &sends {
            if let Some(value) = read(row) {
                observed += 1;
                sum = sum.and_then(|sum| sum.checked_add(value));
            }
        }
        json!({
            "observedTotal": (observed > 0).then_some(sum).flatten(),
            "observedSends": observed, "includedSends": sends.len(),
            "complete": sequence_complete && observed == sends.len() && sum.is_some(),
            "overflow": sum.is_none(),
        })
    };
    json!({
        "outcome": final_request.map(outcome),
        "scope": "retained_sends_before_export_detail_size_limit",
        "logicalRequests": 1, "retainedAttemptRows": attempts.len(), "includedSends": sends.len(),
        "finalSendAddedFromProjection": final_send_missing,
        "attemptSequenceCompleteThroughLatest": sequence_complete,
        "steps": { "completed": count("succeeded"), "toolDiscovery": count("intermediate"),
            "retrying": count("retrying"), "returnedFailures": count("failed"),
            "executionUncertain": count("execution_uncertain"), "clientDisconnected": count("client_disconnected"),
            "unknown": count("unknown"), "inconsistent": count("inconsistent") },
        "reportedTiming": reported_timing(final_request, latest_attempt),
        "consumption": {
            "inputTokens": counter(|row| row.input_tokens),
            "cachedInputTokens": counter(|row| row.cached_input_tokens),
            "cacheWriteInputTokens": counter(|row| row.cache_write_input_tokens),
            "reasoningTokens": counter(|row| row.reasoning_tokens),
            "outputTokens": counter(|row| row.output_tokens),
            "totalTokens": counter(|row| row.total_tokens),
        },
    })
}
