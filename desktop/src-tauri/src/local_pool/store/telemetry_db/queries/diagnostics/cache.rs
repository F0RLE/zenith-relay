//! One pass over the same bounded evidence as the request summaries. All group
//! keys are protocol labels; nothing is keyed by a model, account or session.
use super::{DiagnosticRows, MAX_ATTEMPTS, UsageLog, support::is_discovery_step};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use zenith_relay_core::usage::{
    CacheContextBaseline, CacheContextDiagnostics, ConnectionResetReason, FullRequestReason,
    RequestPayloadDiagnostics, RequestPayloadMode, SocketHistoryRejection, SocketInputBoundary,
    SocketReplayItemKind, SocketRuntimeStart, SocketSettingsChange, codex_history_markers,
    observed_codex_task_origin,
};
use zenith_relay_core::{AttemptOutcome, error_codes};

mod transitions;

type Groups<T> = BTreeMap<&'static str, T>;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Breakdown {
    matched_attempts: u64,
    omitted_attempts: u64,
    local_only: u64,
    other_endpoints: u64,
    unknown_endpoint: u64,
    siwc: Counts,
    quota_refusals: BTreeMap<&'static str, u64>,
    by_workload: BTreeMap<&'static str, Workload>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Workload {
    total: Counts,
    by_mode: BTreeMap<&'static str, Counts>,
    continuation_cache: BTreeMap<&'static str, Counts>,
    continuation_pairs: transitions::ContinuationPairs,
    cache_drop_first_items: BTreeMap<SocketReplayItemKind, Counts>,
    catalog_disabled_continuations: Counts,
    full_reasons: BTreeMap<FullRequestReason, Counts>,
    physical_full_by_route: BTreeMap<&'static str, PhysicalFull>,
    catalog_changes: BTreeMap<&'static str, Counts>,
    catalog_addition_history: BTreeMap<&'static str, Counts>,
    connection_resets: BTreeMap<ConnectionResetReason, Counts>,
    catalog_removal_by_mode: BTreeMap<&'static str, Counts>,
    catalog_removal_search: BTreeMap<&'static str, Counts>,
    catalog_removal_input: BTreeMap<&'static str, Counts>,
    catalog_removal_transformations: BTreeMap<&'static str, Counts>,
    catalog_removal_controls: Groups<Groups<Counts>>,
    catalog_removal_suffix: Groups<Groups<Counts>>,
    catalog_result_plus_one: Groups<BTreeMap<SocketReplayItemKind, Counts>>,
    opening_preparation: BTreeMap<ConnectionResetReason, Groups<Counts>>,
    restored_catalog: Groups<Counts>,
    ordinary_prefix_mismatch: BTreeMap<&'static str, Counts>,
    catalog_removal_history: BTreeMap<SocketInputBoundary, Counts>,
    catalog_removal_rejections: BTreeMap<SocketHistoryRejection, Counts>,
    catalog_removal_first_items: BTreeMap<SocketReplayItemKind, Counts>,
    catalog_removal_blockers: BTreeMap<SocketReplayItemKind, Counts>,
    catalog_removal_patterns: BTreeMap<&'static str, Counts>,
    new_session_runtime: BTreeMap<SocketRuntimeStart, Counts>,
    new_session_evidence: BTreeMap<&'static str, Counts>,
    new_session_transitions: Groups<Groups<transitions::NewSessions>>,
}

/// Disjoint, unlike full_reasons and connection_resets. The route comparison
/// refers to the last completed request, not a guess about socket eviction.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PhysicalFull {
    reset: BTreeMap<ConnectionResetReason, Counts>,
    without_reset: BTreeMap<FullRequestReason, Counts>,
    unclassified: Counts,
}

fn route_comparison(context: Option<&CacheContextDiagnostics>) -> &'static str {
    use CacheContextBaseline::*;
    match context.map(|c| (c.baseline, c.candidate_changed)) {
        Some((CompletedRequest, Some(true))) => "changed_candidate",
        Some((CompletedRequest, Some(false))) => "same_candidate",
        Some((FirstObservation, None)) => "first_observation",
        _ => "unobserved",
    }
}

impl Breakdown {
    pub(super) fn observe(&mut self, rows: &DiagnosticRows, matched: &[u16]) {
        self.matched_attempts += matched.len() as u64;
        let mut omitted = matched.len();
        let retained = &rows.attempts[..rows.attempts.len().min(MAX_ATTEMPTS)];
        // The reader retains newest first. Only a matched physical predecessor
        // can explain a retry; never bridge a gap with the final projection.
        let mut previous = None;
        for row in retained.iter().rev() {
            if matched.binary_search(&row.attempt).is_ok() {
                self.add(row, false, previous);
                previous = Some(row);
                omitted -= 1;
            }
        }
        if let Some(row) = &rows.final_request
            && matched.binary_search(&row.attempt).is_ok()
            && !retained.iter().any(|send| send.attempt == row.attempt)
        {
            self.add(row, true, None);
            omitted -= 1;
        }
        self.omitted_attempts += omitted as u64;
    }

    fn add(&mut self, row: &UsageLog, projection: bool, previous: Option<&UsageLog>) {
        let marker = row.error_category.as_deref();
        if row.attempt == 0
            || marker.is_some_and(|code| {
                observed_codex_task_origin(code).is_none()
                    && codex_history_markers(None).any(|known| code == known)
            })
        {
            self.local_only += 1;
            return;
        }
        let Some(route) = row.routing.as_ref().filter(|r| r.endpoint_kind.is_some()) else {
            self.unknown_endpoint += 1;
            return;
        };
        if route.endpoint_kind.as_deref() != Some("chatgpt_siwc") {
            self.other_endpoints += 1;
            return;
        }
        if !projection && quota_refusal(row) {
            let label = match route.attempt_outcome {
                Some(AttemptOutcome::RetrySelection) => "retry_selection",
                Some(AttemptOutcome::ReturnedFailure) if after_discovery(row) => {
                    "returned_after_discovery"
                }
                _ => "other",
            };
            *self.quota_refusals.entry(label).or_default() += 1;
        }
        let origin = match (row.success, marker) {
            (true, None) => "conversation",
            (true, Some(marker)) => observed_codex_task_origin(marker).unwrap_or("unknown"),
            (false, _) if is_discovery_step(row) => "tool_discovery",
            (false, _) => "unknown",
        };
        self.siwc.add(row, projection);
        let group = self.by_workload.entry(origin).or_default();
        group.total.add(row, projection);
        let transport = route.transport.as_ref();
        let payload = transport.and_then(|t| t.request_payload.as_ref());
        let mode = match payload.map(|p| p.mode) {
            None => "unobserved",
            Some(RequestPayloadMode::Continuation) => "continuation",
            Some(RequestPayloadMode::Full) => "full",
        };
        group.by_mode.entry(mode).or_default().add(row, projection);
        if !projection
            && payload.is_some_and(|p| {
                p.socket_settings_changes
                    .contains(&SocketSettingsChange::CatalogRemoved)
            })
        {
            group
                .catalog_removal_by_mode
                .entry(mode)
                .or_default()
                .add(row, false);
        }
        if let Some(payload) = payload.filter(|p| p.mode == RequestPayloadMode::Continuation) {
            if payload.socket_catalog_disabled == Some(true) {
                group.catalog_disabled_continuations.add(row, projection);
            }
            if !projection
                && (row.success || is_discovery_step(row))
                && transport.is_some_and(|t| {
                    t.upstream == zenith_relay_core::UsageTransport::Websocket
                        && t.connection_reused == Some(true)
                })
            {
                group.observe_continuation(payload, row);
            }
        }
        if let Some(reset) = transport.and_then(|t| t.connection_reset_reason) {
            group
                .connection_resets
                .entry(reset)
                .or_default()
                .add(row, projection);
        }
        if let Some(payload) = payload.filter(|p| p.mode == RequestPayloadMode::Full) {
            let reset = transport.and_then(|t| t.connection_reset_reason);
            if !projection {
                let comparison = route_comparison(route.cache_context.as_ref());
                let full = group.physical_full_by_route.entry(comparison).or_default();
                let bucket = if let Some(reset) = reset {
                    full.reset.entry(reset).or_default()
                } else if let Some(reason) = payload.full_request_reason {
                    full.without_reset.entry(reason).or_default()
                } else {
                    &mut full.unclassified
                };
                bucket.add(row, false);
                if let Some(transport) = transport
                    && transport.upstream == zenith_relay_core::UsageTransport::Websocket
                {
                    if let Some(reason) = reset.filter(|r| {
                        matches!(
                            r,
                            ConnectionResetReason::NewSession
                                | ConnectionResetReason::CredentialChanged
                                | ConnectionResetReason::AuthorizationChanged
                        )
                    }) {
                        let preparation = match payload.socket_preparation_refreshed {
                            Some(true) => "refreshed",
                            Some(false) => "ready",
                            None => "unobserved",
                        };
                        group
                            .opening_preparation
                            .entry(reason)
                            .or_default()
                            .entry(preparation)
                            .or_default()
                            .add(row, false);
                    }
                    if payload.socket_restored_tools.is_some_and(|count| count > 0) {
                        let path = match transport.connection_reused {
                            Some(true) => "reused",
                            Some(false) => "opened",
                            None => "unobserved",
                        };
                        group
                            .restored_catalog
                            .entry(path)
                            .or_default()
                            .add(row, false);
                    }
                }
                if reset == Some(ConnectionResetReason::NewSession)
                    && transport
                        .is_some_and(|t| t.upstream == zenith_relay_core::UsageTransport::Websocket)
                {
                    group
                        .new_session_transitions
                        .entry(comparison)
                        .or_default()
                        .entry(transitions::predecessor(row, previous))
                        .or_default()
                        .observe(row);
                }
            }
            if reset == Some(ConnectionResetReason::NewSession)
                && let Some(runtime) = payload.socket_runtime
            {
                group
                    .new_session_runtime
                    .entry(runtime.start)
                    .or_default()
                    .add(row, projection);
                let evidence = match runtime.prior_session_generation {
                    Some(prior) if prior == runtime.generation => "same_graph",
                    Some(prior) if prior < runtime.generation => "earlier_graph",
                    _ => "unobserved",
                };
                group
                    .new_session_evidence
                    .entry(evidence)
                    .or_default()
                    .add(row, projection);
            }
            if let Some(reason) = payload.full_request_reason {
                group
                    .full_reasons
                    .entry(reason)
                    .or_default()
                    .add(row, projection);
            }
            for (change, label) in [
                (SocketSettingsChange::CatalogRemoved, "removed"),
                (SocketSettingsChange::CatalogAdded, "added"),
                (SocketSettingsChange::CatalogChanged, "changed"),
            ] {
                if payload.socket_settings_changes.contains(&change) {
                    if change == SocketSettingsChange::CatalogRemoved {
                        group.observe_removal(payload, row, projection);
                    } else if !projection && change == SocketSettingsChange::CatalogAdded {
                        group
                            .catalog_addition_history
                            .entry(addition_history(payload))
                            .or_default()
                            .add(row, false);
                    }
                    group
                        .catalog_changes
                        .entry(label)
                        .or_default()
                        .add(row, projection);
                }
            }
        }
    }
}

fn quota_refusal(row: &UsageLog) -> bool {
    !row.success
        && row.http_status == 429
        && row.error_category.as_deref() == Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED)
}

// A settings reset can hide an independent history mismatch. A matching
// prior input still says nothing about output, approval or tool authority.
fn addition_history(payload: &RequestPayloadDiagnostics) -> &'static str {
    let Some(input) = payload.socket_input_comparison.and_then(|c| c.public_input) else {
        return "unobserved";
    };
    match (
        input.current_items < input.previous_items,
        input.content_differences > 0,
    ) {
        (true, true) => "shorter_and_changed",
        (true, false) => "shorter",
        (false, true) => "content_changed",
        _ if input.marker_only_differences > 0 => "markers_only",
        _ if input.shared_items == input.previous_items => "prior_input_prefix",
        _ => "unobserved",
    }
}

fn removal_controls(payload: &RequestPayloadDiagnostics) -> &'static str {
    let Some(wire) = payload
        .socket_cache_baseline
        .as_ref()
        .and_then(|b| b.catalog_wire_changes)
    else {
        return "unobserved";
    };
    if wire.tools {
        return "tools_changed";
    }
    match (wire.tool_choice, wire.parallel_tool_calls) {
        (true, true) => "choice_and_parallel",
        (true, false) => "choice_only",
        (false, true) => "parallel_only",
        (false, false) => "unchanged",
    }
}

// This compares counts, not item identities. Only the exact socket parent
// can supply the baseline, even when another request completed more recently.
fn mismatch_trend(payload: &RequestPayloadDiagnostics, row: &UsageLog) -> &'static str {
    let before = payload
        .socket_cache_baseline
        .as_ref()
        .filter(|b| b.previous_cached_input_tokens <= b.previous_input_tokens)
        .and_then(|b| b.previous_prefix_mismatch_count);
    let after = row
        .routing
        .as_ref()
        .and_then(|r| r.cache_context.as_ref())
        .and_then(|c| c.reasoning_removals.as_ref())
        .and_then(|r| r.exact_prefix_mismatch_count());
    match (before, after) {
        (Some(0), Some(1..)) => "from_zero",
        (Some(a), Some(b)) if a < b => "increased",
        (Some(a), Some(b)) if a > b => "decreased",
        (Some(_), Some(_)) => "same_count",
        _ => "unobserved",
    }
}

// Require evidence on the rejected physical send itself. A retry number,
// a reused socket or a nearby request does not prove a completed lookup.
fn after_discovery(row: &UsageLog) -> bool {
    row.attempt > 1
        && row
            .tool_use
            .as_ref()
            .and_then(|tools| tools.basis_points_catalog.as_ref())
            .is_some_and(|catalog| {
                catalog.discovery_rounds > 0
                    && catalog.discovery_latency_ms.is_some()
                    && catalog.lookup.is_none()
            })
}

impl Workload {
    fn observe_continuation(&mut self, payload: &RequestPayloadDiagnostics, row: &UsageLog) {
        // Compare the transition itself, even when the parent has no usage.
        let removed = payload
            .socket_settings_changes
            .contains(&SocketSettingsChange::CatalogRemoved);
        let removal = row.success && payload.socket_catalog_disabled == Some(true) && removed;
        let ordinary = row.success
            && payload.socket_catalog_disabled != Some(true)
            && !removed
            && payload
                .socket_cache_baseline
                .as_ref()
                .is_some_and(|b| !b.lookup_round && !b.previous_lookup_round);
        let controls = if removal {
            removal_controls(payload)
        } else {
            "ordinary"
        };
        let trend = mismatch_trend(payload, row);
        if removal {
            let suffix = match payload.socket_cache_baseline.as_deref() {
                None => "unobserved",
                Some(parent)
                    if !matches!(
                        parent.first_suffix_kind,
                        SocketReplayItemKind::FunctionCallOutput
                            | SocketReplayItemKind::CustomToolCallOutput
                    ) =>
                {
                    "other_first_item"
                }
                Some(parent) => match parent.suffix_items {
                    0 => "unobserved",
                    1 => "result_only",
                    2 => "result_plus_one",
                    _ => "longer_result_suffix",
                },
            };
            self.catalog_removal_suffix
                .entry(controls)
                .or_default()
                .entry(suffix)
                .or_default()
                .add(row, false);
            if suffix == "result_plus_one"
                && let Some(second) = payload
                    .socket_cache_baseline
                    .as_ref()
                    .and_then(|parent| parent.second_suffix_kind)
            {
                self.catalog_result_plus_one
                    .entry(controls)
                    .or_default()
                    .entry(second)
                    .or_default()
                    .add(row, false);
            }
            self.catalog_removal_controls
                .entry(controls)
                .or_default()
                .entry(trend)
                .or_default()
                .add(row, false);
            let label = match (
                payload.socket_previous_web_search_declared,
                payload.web_search_declared,
            ) {
                (Some(true), Some(true)) => "retained",
                (Some(true), Some(false)) => "removed",
                (Some(false), Some(false)) => "absent",
                (Some(false), Some(true)) => "added",
                _ => "unobserved",
            };
            self.catalog_removal_search
                .entry(label)
                .or_default()
                .add(row, false);
            let removals = row
                .routing
                .as_ref()
                .and_then(|r| r.cache_context.as_ref())
                .and_then(|c| c.reasoning_removals.as_deref());
            let evidence = match removals {
                None => "unobserved",
                Some(r) if r.prefix_mismatch > 0 => "prefix_mismatch",
                Some(r) if !r.complete || r.unclassified > 0 => "inconclusive",
                Some(r)
                    if r.turn_boundary > 0
                        || r.organization_mismatch > 0
                        || r.end_user_mismatch > 0
                        || r.model_mismatch > 0 =>
                {
                    "other_removal"
                }
                Some(_) => "reported_empty",
            };
            self.catalog_removal_transformations
                .entry(evidence)
                .or_default()
                .add(row, false);
        } else if ordinary {
            self.ordinary_prefix_mismatch
                .entry(trend)
                .or_default()
                .add(row, false);
        }
        let (Some(parent), Some(input), Some(cached)) = (
            payload.socket_cache_baseline.as_deref(),
            row.input_tokens,
            row.cached_input_tokens,
        ) else {
            return;
        };
        if cached > input || parent.previous_cached_input_tokens > parent.previous_input_tokens {
            return;
        }
        if (ordinary || removal)
            && !parent.lookup_round
            && !parent.previous_lookup_round
            && input > 0
            && parent.previous_input_tokens > 0
        {
            self.continuation_pairs.observe(
                row,
                parent,
                payload.socket_prior_turn_omissions,
                controls,
                trend,
            );
        }
        if removal {
            let size = if input < parent.previous_input_tokens {
                "smaller"
            } else {
                "not_smaller"
            };
            self.catalog_removal_input
                .entry(size)
                .or_default()
                .add(row, false);
        }
        let label = if payload.socket_catalog_disabled == Some(true) {
            "catalog_disabled"
        } else if parent.lookup_round || parent.previous_lookup_round {
            "lookup_transition"
        } else if input < parent.previous_input_tokens {
            "smaller_input"
        } else if cached < parent.previous_cached_input_tokens {
            self.cache_drop_first_items
                .entry(parent.first_suffix_kind)
                .or_default()
                .add(row, false);
            "cached_decreased"
        } else if cached == parent.previous_cached_input_tokens {
            "cached_unchanged"
        } else {
            "cached_increased"
        };
        self.continuation_cache
            .entry(label)
            .or_default()
            .add(row, false);
    }

    fn observe_removal(
        &mut self,
        payload: &RequestPayloadDiagnostics,
        row: &UsageLog,
        projection: bool,
    ) {
        let Some(comparison) = payload.socket_input_comparison.as_ref() else {
            return;
        };
        if let Some(boundary) = comparison.boundary {
            self.catalog_removal_history
                .entry(boundary)
                .or_default()
                .add(row, projection);
        }
        let (Some(FullRequestReason::SocketHistoryChanged), Some(stage)) =
            (payload.full_request_reason, comparison.history_rejection)
        else {
            return;
        };
        self.catalog_removal_rejections
            .entry(stage)
            .or_default()
            .add(row, projection);
        if stage == SocketHistoryRejection::PriorInput
            && let Some(input) = comparison.public_input.as_ref()
            && let Some(first) = input.first_difference
        {
            self.catalog_removal_first_items
                .entry(first.previous_kind)
                .or_default()
                .add(row, projection);
            if let Some(blocker) = input.first_unverified_difference {
                self.catalog_removal_blockers
                    .entry(blocker.previous_kind)
                    .or_default()
                    .add(row, projection);
            }
            let pattern = if input.current_items < input.previous_items {
                "shorter"
            } else if input.content_differences > 0 {
                "content"
            } else if input.marker_only_differences > 0 {
                "markers_only"
            } else {
                "unclassified"
            };
            self.catalog_removal_patterns
                .entry(pattern)
                .or_default()
                .add(row, projection);
        }
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(into = "Value")]
struct Counts {
    sends: u64,
    failed: u64,
    projections: u64,
    missing: u64,
    inconsistent: u64,
    zero_cached: u64,
    input: u128,
    cached: u128,
    payloads: u64,
    json_bytes: u128,
    body_bytes: u128,
    frames: u64,
    frame_bytes: [u128; 4],
}

impl Counts {
    fn add(&mut self, row: &UsageLog, projection: bool) {
        self.sends += 1;
        self.failed += u64::from(!row.success && !is_discovery_step(row));
        self.projections += u64::from(projection);
        if !projection
            && let Some(transport) = row.routing.as_ref().and_then(|r| r.transport.as_ref())
            && let Some(payload) = transport.request_payload.as_ref()
            && payload.json_bytes > 0
            && payload.body_bytes > 0
        {
            self.payloads += 1;
            self.json_bytes += u128::from(payload.json_bytes);
            self.body_bytes += u128::from(payload.body_bytes);
            if transport.upstream == zenith_relay_core::UsageTransport::Websocket
                && let Some(frame) = payload.socket_frame_bytes
            {
                let parts =
                    [frame.tools, frame.input, frame.instructions, frame.other].map(u128::from);
                if parts.iter().sum::<u128>() == u128::from(payload.json_bytes) {
                    self.frames += 1;
                    for (total, bytes) in self.frame_bytes.iter_mut().zip(parts) {
                        *total += bytes;
                    }
                }
            }
        }
        match (row.input_tokens, row.cached_input_tokens) {
            (Some(input), Some(cached)) if cached <= input => {
                self.zero_cached += u64::from(input > 0 && cached == 0);
                self.input += u128::from(input);
                self.cached += u128::from(cached);
            }
            (Some(_), Some(_)) => self.inconsistent += 1,
            _ => self.missing += 1,
        }
    }
}

fn cache_hit_bps(cached: u128, input: u128) -> Option<u128> {
    cached.checked_mul(10_000)?.checked_div(input)
}

impl From<Counts> for Value {
    fn from(c: Counts) -> Self {
        let measured = c.sends - c.missing - c.inconsistent;
        let tokens = |n| u64::try_from(n).ok().filter(|_| measured > 0);
        let bytes = |n| u64::try_from(n).ok().filter(|_| c.payloads > 0);
        let mut totals = json!({
            "sends": c.sends, "failedSends": c.failed, "fromFinalProjection": c.projections,
            "measuredSends": measured, "missingCounters": c.missing,
            "inconsistentCounters": c.inconsistent, "zeroCachedSends": c.zero_cached,
            "measuredPayloads": c.payloads, "jsonBytes": bytes(c.json_bytes),
            "bodyBytes": bytes(c.body_bytes),
            "inputTokens": tokens(c.input), "cachedInputTokens": tokens(c.cached),
            "uncachedInputTokens": tokens(c.input - c.cached),
            "cacheHitBps": cache_hit_bps(c.cached, c.input),
        });
        if c.frames > 0 {
            let [tools, input, instructions, other] = c.frame_bytes.map(bytes);
            totals["socketFrameBytes"] = json!({
                "measuredFrames": c.frames, "tools": tools, "input": input,
                "instructions": instructions, "other": other,
            });
        }
        totals
    }
}
