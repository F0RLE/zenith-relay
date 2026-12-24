//! Support evidence is a new allowlisted projection, never a dump of stored JSON.
//! Unknown fields, provider messages, names, URLs and payloads cannot enter it.
use super::UsageLog;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zenith_relay_core::usage::{TransportMode, observed_codex_task_origin};

const DIAGNOSTIC_SCHEMA_VERSION: u8 = 4;
const USAGE_EXPORT_SCHEMA_VERSION: u8 = 2;
const MAX_REPORT_BYTES: usize = 256 * 1024;
pub(super) mod reasoning;
mod summary;
mod tools;
mod transport;

pub(super) fn is_discovery_step(row: &UsageLog) -> bool {
    !row.success
        && (200..300).contains(&row.http_status)
        && row.error_category.is_none()
        && row.error_origin.is_none()
        && row.upstream_error.is_none()
        && row.routing.as_ref().and_then(|r| r.attempt_outcome)
            == Some(zenith_relay_core::AttemptOutcome::ToolDiscovery)
}

pub(super) struct ExportContext {
    reference_seed: uuid::Uuid,
    header: Value,
    body_budget: usize,
}

impl ExportContext {
    pub(super) fn new() -> Self {
        let header = standalone_header();
        // Merging two nonempty pretty-printed objects saves two bytes. Keep the
        // same standalone size limit when the shared header is stored elsewhere.
        let header_overhead = serde_json::to_vec_pretty(&header)
            .expect("diagnostic header serializes")
            .len()
            - b"{}".len();
        Self {
            reference_seed: uuid::Uuid::new_v4(),
            header,
            body_budget: MAX_REPORT_BYTES - header_overhead,
        }
    }

    pub(super) fn usage_header(&self) -> Value {
        let mut header = self.header.clone();
        header["schemaVersion"] = json!(USAGE_EXPORT_SCHEMA_VERSION);
        header["diagnosticSchemaVersion"] = json!(DIAGNOSTIC_SCHEMA_VERSION);
        header
    }

    pub(super) fn standalone(self, body: Value) -> Value {
        let mut report = self.header;
        let Value::Object(fields) = body else {
            unreachable!("diagnostic body is an object");
        };
        report
            .as_object_mut()
            .expect("diagnostic header is an object")
            .extend(fields);
        report
    }

    fn reference(&self, kind: &str, value: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(kind.as_bytes());
        digest.update([0]);
        digest.update(value.as_bytes());
        digest.update(self.reference_seed.as_bytes());
        format!("ref_{}", hex::encode(&digest.finalize()[..8]))
    }
}

#[cfg(test)]
pub(super) fn document(
    final_request: Option<&UsageLog>,
    attempts: &[UsageLog],
    truncated: bool,
) -> Value {
    let export = ExportContext::new();
    let body = document_with_comparison(&export, final_request, attempts, truncated, None);
    export.standalone(body)
}

pub(super) fn document_with_comparison(
    export: &ExportContext,
    final_request: Option<&UsageLog>,
    attempts: &[UsageLog],
    truncated: bool,
    comparison: Option<Value>,
) -> Value {
    let summary = summary::summarize(final_request, attempts, truncated);
    let mut sends = attempts
        .iter()
        .map(|row| observation(row, export))
        .collect::<Vec<_>>();
    let mut local_observation = None;
    let final_request = final_request.map(|row| {
        let observed = observation(row, export);
        let latest_attempt = (row.attempt > 0).then_some(row.attempt);
        let usage = summary["consumption"]
            .as_object()
            .expect("consumption object")
            .iter()
            .map(|(key, counter)| (key.clone(), counter["observedTotal"].clone()))
            .collect::<serde_json::Map<_, _>>();
        let final_row = json!({
            "requestRef": observed["requestRef"],
            "outcome": observed["outcome"],
            "httpStatus": observed["httpStatus"],
            "errorOrigin": observed["errorOrigin"],
            "errorCode": observed["errorCode"],
            "errorCategoryRef": observed["errorCategoryRef"],
            "requestOrigin": observed["requestOrigin"],
            "latestAttempt": latest_attempt,
            "latencyMs": row.latency_ms,
            "generationMs": row.generation_ms,
            "usage": usage,
        });
        if let Some(number) = latest_attempt {
            if let Some(attempt) = sends
                .iter_mut()
                .find(|attempt| attempt["attempt"] == number)
            {
                let mut detail = projection_details(observed);
                detail.retain(|key, value| attempt.get(key.as_str()) != Some(value));
                if !detail.is_empty() {
                    attempt["finalObservation"] = Value::Object(detail);
                }
            } else {
                // Retention and older databases may leave only the projection.
                let mut attempt = observed;
                attempt["fromFinalProjection"] = json!(true);
                sends.push(attempt);
                sends.sort_by_key(|attempt| attempt["attempt"].as_u64());
            }
        } else {
            local_observation = Some(Value::Object(projection_details(observed)));
        }
        final_row
    });
    let retained_attempt_count = sends.len();
    let mut report = json!({
        "reasoningLatencyComparison": comparison,
        "summary": summary,
        "availability": {
            "finalRequestMissing": final_request.is_none(),
            "attemptHistoryMissing": attempts.is_empty()
                && final_request.as_ref().is_none_or(|row| !row["latestAttempt"].is_null()),
            "attemptsTruncated": truncated,
            "exportedAttemptRows": retained_attempt_count,
            "summaryIncludesOmittedAttempts": false,
            "rawProviderUsage": "not_retained_separately",
            "configuration": "not_exported",
        },
        "finalRequest": final_request,
        "localObservation": local_observation,
        "attempts": sends,
    });
    while serde_json::to_vec_pretty(&report).map_or(usize::MAX, |bytes| bytes.len())
        > export.body_budget
    {
        let rows = report["attempts"]
            .as_array_mut()
            .expect("report attempts are an array");
        if !rows.is_empty() {
            let omitted = rows.remove(0);
            let exported_rows = rows.len();
            if report["finalRequest"]["latestAttempt"].is_number()
                && omitted["attempt"] == report["finalRequest"]["latestAttempt"]
            {
                report["availability"]["omittedLatestAttempt"] = omitted["attempt"].clone();
                report["finalRequest"]["latestAttempt"] = Value::Null;
            }
            report["availability"]["attemptsTruncated"] = json!(true);
            report["availability"]["exportedAttemptRows"] = json!(exported_rows);
            report["availability"]["summaryIncludesOmittedAttempts"] = json!(true);
        } else if !report["localObservation"].is_null() {
            report["localObservation"] = Value::Null;
            report["availability"]["localObservationTruncated"] = json!(true);
        } else {
            report["reasoningLatencyComparison"] = Value::Null;
            break;
        }
    }
    report
}

fn standalone_header() -> Value {
    // Expand the glossary separately to keep json! below the recursion limit.
    fn semantics() -> Value {
        let mut terms = json!({
            "attempts": "Physical sends, including discovery and retries. If the send row is missing, fromFinalProjection marks reconstructed evidence; its timing is logical. finalObservation stores only differing detail fields from the final projection.",
            "finalRequest": "Logical outcome; latestAttempt references an exported attempt number. Usage sums observed physical sends; coverage is in summary.consumption. localObservation holds details of a request rejected without a send.",
            "consumption": "Each retained send is counted once; the final projection is used only if its send is missing. Unknown counters stay null. complete measures observation coverage.",
            "timestamps": "observedAt is the database update time in UTC, with second precision.",
            "timings": "Milliseconds. preAttemptMs ends at the first executor start; priorAttemptsMs spans from the first to the latest start. Discovery rounds can share a clock. Older retry records have only legacyPreFinalAttemptMs. bpsAccessRefreshMs measures the ingress access check, not token renewal alone. SIWC handshakeMs and sessionWaitMs are within the attempt clock. Output excludes lifecycle events.",
            "discoveryTiming": "websocketSendToTerminalMs measures one SIWC send from writing its frame to observing its terminal event; it excludes earlier rounds and socket setup. Follow-up requestPreparationMs runs from local lookup handling to the built request, excluding transport dispatch. routeCompatibilityMs and routeReservationMs are within candidateSelectionMs; a reused reservation has no new reservation timer.",
            "reservation": "routeReservation breaks down routeReservationMs. Admission includes queue lock wait, reservation attempts, activity publication and owner refresh. ownerStore is part of refresh; connectionWaitMs and committed phases (writeUs, commitUs) are inside durationMs. Times can overlap request waits.",
            "socketPlanning": "socketParseMs includes validation and history fingerprints. socketPlanMs includes continuation checks and frame encoding. socketSettingsChanges compares normalized settings and the local discovery contract. socketInputComparison counts prefix items before and after excluding only Relay's catalog headers. boundary labels the first difference after those headers; matchingAfterBoundary counts later same-position matches, not cached tokens. siwcSummary identifies Relay's summary bridge only.",
            "socketInputComparison": "historyRejection is the failed check. publicInput excludes private lookups, Relay headers and recorded declarations. firstDifference and laterContentDifference describe aligned changes at zero-based prepared positions. On catalog replay or removal, firstUnverifiedDifference identifies the first blocker after skipping verified omissions. socketPriorTurnOmissions counts accepted duplicate traces even if another item requires full history.",
            "socketRuntime": "On new_session, start, generation and ageMs describe the Desktop routing graph. priorSessionGeneration is the previous observed setup of this exact lane. priorTurnParked reports a parked non-prewarm turn at replacement, not proof of reusability. Missing means unknown.",
            "socketCatalogDisabled": "This verified continuation forbids all calls with tool_choice none. An inert web_search declaration can remain. socketPreviousWebSearchDeclared and webSearchDeclared describe the prior checkpoint and written frame, not execution or cache reuse.",
            "socketCacheBaseline": "Previous counts belong to the completed parent on this socket. ageMs ends at delta planning. comparisonMatchesCheckpoint checks the diagnostic reference, not a hit. outputTurnOmissions counts omitted traces from the parent's public output, separate from older input. At catalog removal, catalogWireChanges compares the sent controls with the parent; catalogFrameRewrites compares them with the prepared request. socketMaterializedTurns counts newly verified output positions in the full input or sent suffix, not unique turns.",
            "timingCoverage": "Coverage describes retained request phases, not the current debug setting. recordedTtftMs is the saved request TTFT. latestAttempt timings use the retained send's clock. outsideLatestAttemptMs is total minus that send's latency, not retry time.",
            "toolTiming": "Summary milestones use request ingress. clientFirstSseChunkMs is the first pre-settlement HTTP SSE body chunk yielded by Relay, including lifecycle events and keepalives; absent if none was observed. clientFirstOutputMs excludes them. Tool intervals compare milestones, not matched calls or batches. None measures client receipt.",
            "streamTermination": "For client_cancelled, 499 is internal telemetry, not a sent status or proof of intent. clientCancellationPhase marks a drop before handoff or before/after the HTTP SSE body's first yield, not delivery. websocketStreamFailure and websocketStreamDetail classify an observed interruption, not a retry decision.",
            "settlement": "postAttemptMs starts at the latest latency milestone. postAttemptBeforeClientReadyMs is the part up to readiness when both clocks are ordered. streamSettlementMs measures the local stream completion callback before usage emission. promptAffinityMs includes prompt lock and scheduler phases. A joint write runs inside routeStoreMs, part of routeAffinityMs. promptBatchFailed marks joint rollback and separate local retries; promptStore measures a separate prompt write. routeStoreWaitMs covers reported connection waits. routeStoreRows excludes prompt rows and retries.",
            "routeStorePhases": "Committed Desktop route batches only. writeUs includes transaction setup and writes after acquiring the connection; commitUs measures commit. firstBusyWriter samples the first observed contention, not the cause of the entire wait.",
            "lookupIssues": "lookup.invalidReasons counts one reason per rejected local catalog call. Missing reasons in older records are unknown. unknown_name means an exact name was absent from the request's catalog; noMatchCalls counts valid searches with no results.",
            "warmRoutes": "cacheAffinity.warmAlternatives counts projected successful spillovers, excluding the primary. readyWarmAlternatives counts those ready before load, resource and health ranking, excluding recovery probes. Neither proves a live socket or provider cache hit.",
            "preparation": "schemaValidationMs is part of bodyMs. cacheContextMs measures SIWC cache-context work; older catalogMs may include it. In discovery follow-ups, catalogMs is local lookup handling, contextAccountingMs is updated context measurement, and serializationMs is JSON encoding.",
            "generation": "Average speed uses all outputTokens including reasoning over full elapsed time. Attempt generationMs spans first output to completion. For new logical records with socket observations, generationMs spans first to last text delta and is absent without a measurable text stream. Output speed is an estimate, not model compute speed.",
            "codexServerTiming": "Provider-reported WebSocket metrics for the active response are not additive. A missing event is not observed on WebSocket and unsupported on HTTP. Late or uncorrelated events cannot be used.",
            "sessionWait": "sessionWaitMs measures local SIWC lane acquisition before dispatch, separately from provider TTFT. parallel_extraction isolates a concurrent memory extraction without waiting. session_wait_timeout means the retained lane stayed busy; session_capacity_exceeded means no retained slot was available. Historical session_unavailable combines these causes.",
            "tools": "clientWebSearchDeclared checks the incoming request; requestPayload.webSearchDeclared checks the written SIWC frame, not inherited history or execution. policyCatalog counts declarations in the prepared body, not the active catalog. BPS schemas are prompt text; SIWC loads native additional_tools. instructionPlacement measures BPS input instruction bytes, not cached tokens. loadedToolCount counts available contracts; renderedSchemaBytes counts parameter schemas. lookup reports only the consumed SIWC lookup round on this send. upstreamToolCallCount counts native calls before filtering; toolCallCount counts client calls after translation and batch expansion.",
            "history": "clientHistory and upstreamHistory compare with the prior completed request; relayHistory compares two sides of one request. leadingContextAlignment skips leading developer/system messages and proven Relay wrappers. Prefix length stops at the first difference even when later items match.",
            "contextSizes": "Whole body and section sizes count serialized JSON bytes. Sections exclude structural overhead and other fields. New observations do not count additional_tools as instructions; older sizes are retained as recorded.",
            "cache": "cachedInputTokens and cacheWriteInputTokens are subsets of inputTokens; reasoningTokens are a subset of outputTokens. BPS inputCacheAccounting subtracts reported read and write from input for each send. It cannot identify the source of the remainder or explain a cache miss. History alignment measures structure, not provider cache usage.",
            "cacheBreakdown": "Usage export only. SIWC sends matching the filters, before byte trimming. omittedAttempts counts matches outside the retained summary window. Valid intermediate tool_discovery sends are not failures. Unmarked successes are conversation. Only valid observed input/cached pairs contribute tokens and cacheHitBps (10000 x total cached / total input, rounded down). Uncached input is not a debit or a saving. Full reasons, catalog changes and resets can overlap. newSessionRuntime groups observed graph starts.",
            "physicalFullByRoute": "One bucket per physical full send: reset reason first, otherwise planner reason or unclassified. Candidate changes compare with the last completed request in scope. First observation does not prove a new conversation. catalogAdditionHistory groups full sends adding a catalog by public input overlap; a matching prefix alone does not prove reuse.",
            "catalogRemovalEvidence": "For catalogRemovalSearch deltas, catalogRemovalInput compares input size to the socket parent. catalogRemovalTransformations prioritizes prefix_mismatch. reasoningRemovals counts up to 1024 entries; complete measures scan coverage. catalogRemovalControls groups actual changes to tools, choice and parallel controls by prefixMismatch trend vs previousPrefixMismatchCount on that socket. ordinaryPrefixMismatch excludes disabled and lookup transitions. Missing, incomplete or unclassified reports cannot establish a trend or cause.",
            "continuationCache": "Measured WS deltas only. Tool-disabled turns, lookup transitions and smaller inputs are separated before comparing cached token counts. A decrease is not a cause. Only current counters contribute to totals. measuredPayloads counts observed JSON/body byte pairs on physical sends, independent of token coverage.",
            "catalogRemoval": "catalogRemovalByMode compares physical sends at removal. catalogRemovalSearch groups successful, tool-disabled deltas on reused sockets by change in the web search declaration, not by tool use. zeroCachedSends requires positive input and observed zero cached tokens. Full sends: catalogRemovalHistory groups header-only boundaries, catalogRemovalRejections groups failed checks. For rejected prior input, catalogRemovalFirstItems groups first differences, catalogRemovalBlockers only confirmed blockers. catalogRemovalPatterns groups shorter, content, then markers. Views overlap.",
            "quotaRefusals": "Physical SIWC quota 429s: retry_selection records reselection, not eventual success; returned_after_discovery requires a returned failure with prior lookup evidence. Other cases stay separate.",
            "providerBackoff": "Observed provider deadline and scope, with Unix-millisecond times and file-local model references. Missing evidence stays null. Runtime readiness, credential ownership and admission are evaluated separately.",
            "reasoningLatency": "protocol.requestedReasoningEffort and effectiveReasoningEffort are requested and Relay-mapped settings. reasoningLatencyComparison summarizes retained same-route observations. The first reasoning event does not measure provider-internal reasoning duration.",
            "payload": "jsonBytes measures JSON; bodyBytes measures encoded payload, excluding framing/TLS, and is not an acknowledgement. socketOutputReconciled marks allowlisted replay normalization. authorizationMs covers credential/access preparation. Subsequent setup: socketDispatchPreparationMs includes parse, lane wait, handshake and planning; httpDispatchPreparationMs includes compressionUs (legacy compressionMs) and blocking-pool scheduling. httpSendToHeadersMs starts at HTTP execute. Phases overlap headers/TTFT. connectionReused is native WebSocket only.",
            "missing": "Null means unavailable, unobserved or privacy-excluded; never zero. Historical observations cannot reconstruct current settings or provider payloads.",
            "imageDiagnostics": "Opt-in routing.images separates requested, sent and provider-reported options. Only known public model names and option values are retained. Dimensions use bounded raster headers; sentSizeMatches compares exact sent dimensions. Preview frames are excluded and URLs are never fetched. Serving-model identity remains unverified; resizing and replay require separate authorization.",
            "images": "imageUsage records rendering modality subsets, cachedInputTokens and separate svgUsage authoring counters. Rendering/SVG counters enter totals once when reported; missing components and absent SVG cache coverage stay unknown. generatedImages counts completed images. Actual account debits are tracked separately. Mixed image/text inputs and multi-model requests remain unpriced without applicable rates.",
        });
        terms["recoveryProbe"] = json!(
            "Circuit trial at admission, including on a first send or a pinned owner. Legacy reason fallback_attempt meant recovery, not a confirmed retry."
        );
        terms["attemptTransition"] = json!(
            "Compared with the preceding observed send in this request: route_switch changes candidate, same_route_retry keeps it, discovery_followup continues a tool lookup. Absent on first sends or incomplete evidence."
        );
        terms["socketFrameBytes"] = json!(
            "JSON bytes after history trimming. Tools includes additional_tools items; instructions includes other system/developer items. Input is the rest of the array. Other includes keys, syntax and controls. They sum to jsonBytes per send, not compressed bodyBytes. socketRepeatedToolsBytes is the unchanged root tools subset on continuations. Cache totals cover only measuredFrames."
        );
        terms["continuationMismatch"] = json!(
            "reason identifies the reported failed check, not every candidate. runtimeRetired describes that graph at rejection, not the cause or permission to resend."
        );
        terms["catalogRemovalSuffix"] = json!(
            "Successful physical catalog-removal deltas by wire changes and new input shape. catalogResultPlusOne splits two-item result suffixes by the observed second item kind only."
        );
        terms["openingPreparation"] = json!(
            "Physical SIWC full sends by socket reset and OAuth preparation. Ready does not rule out an earlier or concurrent refresh. Neither status proves a sign-out."
        );
        terms["restoredCatalog"] = json!(
            "Full WebSocket sends rebuilding approved definitions from the current catalog. socketRestoredTools counts definitions, not calls or avoided lookups."
        );
        terms["nativeReplayPressure"] = json!(
            "Estimated excess after discounting superseded snapshots. packedHeads counts older heads. reclaimedBytes includes incomingSavedBytes from last-resort packing. byteBudgetEvictions counts live heads actually lost to the byte limit during insertion, not later misses."
        );
        terms["latencyOverride"] = json!(
            "A recent measured cache read kept the preferred route past the first-output latency cutoff. Check selection and reason for the final choice after load and quota. This does not prove another cache hit."
        );
        terms["latencyMargin"] = json!(
            "Older records used a bounded extraMs allowance. passed applied only to the latency cutoff."
        );
        terms["warmRanking"] = json!(
            "Counts alternatives, not requests. measured counts ready spares with their own recent qualifying cache read. removedBy fields count the first excluding filter. latencyOverrides counts spares protected from latency alone; passedWithMargin counts the older bounded allowance. Neither implies selection or a hit. On newSessionTransitions, observedSends counts sends with these counters; missing is not zero."
        );
        terms["waiting"] = json!(
            "Cumulative admission waits from the final request projection only. totalMs is elapsed time. lastRecoveryDelayMs was proposed when parking; skippedQuotaDelayMs was proposed but did not fit the SIWC quota window. Neither delay is elapsed time or a raw Retry-After."
        );
        terms["reasoningRejection"] = json!(
            "Local admission only. reason identifies the reported check; effort is the normalized explicit control (other for unknown values). codexMode requires a recognized turn signature."
        );
        terms["nativeReplayMiss"] = json!(
            "Last observed loss of this scoped predecessor before dispatch. Unobserved is not proof of eviction or restart."
        );
        terms["clientWebsocketAgeMs"] = json!(
            "Age of the physical Desktop client connection at usage emission, not upstream socketAgeMs or a disconnect cause. Admission stops at 58 minutes; the hard limit is 60 minutes."
        );
        terms["clientWebsocketLimitReached"] = json!(
            "True only when the local hard deadline triggered teardown before cancellation settlement. False does not identify who closed the connection."
        );
        terms["sessionEvicted"] = json!(
            "SIWC session_evicted denotes capacity pressure; session_expired denotes idle expiry. A new_session without prior evidence does not prove first use."
        );
        terms["newSessionTransitions"] = json!(
            "Physical new_session WS sends by route comparison and preceding matched attempt in the same request. after_quota_refusal requires an adjacent SIWC quota 429 with retry_selection. A filtered or missing predecessor is unobserved. affinityReasons and healthFilters count only reported admission evidence, not provider errors."
        );
        terms["responseRateLimits"] = json!(
            "Selected HTTP response counters. observedAtMs and resetAtMs are Unix milliseconds. fiveHour and sevenDay report independent windows; usedBasisPoints is rounded (10000 = 100%). Neither rounded utilization nor a zero counter establishes account balance, subscription exhaustion or permission to spend."
        );
        terms["continuationPairs"] = json!(
            "Successful public WS deltas with positive measured input on both sides, excluding lookup transitions. Groups: ordinary or changed removal controls, omitted duplicate traces (older input vs parent output), then parent cache share (90% threshold). parent is context only. prefixMismatch counts trends, not causes."
        );
        terms
    }

    json!({
        "schemaVersion": DIAGNOSTIC_SCHEMA_VERSION,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "exportedAt": chrono::Utc::now().to_rfc3339(),
        "privacy": "No prompts, tool arguments, provider messages, credentials, URLs or raw identifiers. References are scoped to this file and identifier kind, and regenerated for each export.",
        "semantics": semantics(),
    })
}

fn projection_details(observed: Value) -> serde_json::Map<String, Value> {
    let Value::Object(mut detail) = observed else {
        unreachable!("observation object");
    };
    for key in [
        "requestRef",
        "attempt",
        "outcome",
        "httpStatus",
        "errorOrigin",
        "errorCode",
        "errorCategoryRef",
        "requestOrigin",
        "latencyMs",
        "ttftMs",
        "generationMs",
    ] {
        detail.remove(key);
    }
    detail
}

fn bps_input_cache_accounting(row: &UsageLog) -> Value {
    let (status, remainder) = match (
        row.input_tokens,
        row.cached_input_tokens,
        row.cache_write_input_tokens,
    ) {
        (Some(input), Some(read), Some(write)) => match input
            .checked_sub(read)
            .and_then(|unread| unread.checked_sub(write))
        {
            Some(remainder) => ("derived", Some(remainder)),
            None => ("inconsistent_counters", None),
        },
        _ => ("missing_counters", None),
    };
    json!({"status": status, "outsideReportedCacheTokens": remainder})
}

fn observation(row: &UsageLog, export: &ExportContext) -> Value {
    let category = row.error_category.as_deref();
    let request_origin = category
        .filter(|_| row.success)
        .and_then(observed_codex_task_origin);
    let error_category = category.filter(|_| request_origin.is_none());
    let model_ref = |value: &str| export.reference("model", value);
    let protocol = json!({
        "wireApi": (["responses", "chat_completions", "messages", "gemini", "gemini_interactions"].contains(&row.wire_api.as_str()).then_some(row.wire_api.as_str())),
        "clientTransport": (["http", "websocket"].contains(&row.transport.as_str()).then_some(row.transport.as_str())),
        "requestedServiceTier": row.service_tier,
        "appliedServiceTier": row.applied_service_tier.as_deref().filter(|tier| ["auto", "default", "flex", "priority", "scale", "standard"].contains(tier)),
        "appliedServiceTierRef": row.applied_service_tier.as_deref().map(|value| export.reference("serviceTier", value)),
        "requestedReasoningEffort": row.requested_reasoning_effort.as_deref().and_then(zenith_relay_core::normalize_reasoning_effort),
        "effectiveReasoningEffort": row.effective_reasoning_effort.as_deref().and_then(zenith_relay_core::normalize_reasoning_effort),
    });
    let mut usage = json!({
        "inputTokens": row.input_tokens, "cachedInputTokens": row.cached_input_tokens,
        "cacheWriteInputTokens": row.cache_write_input_tokens, "reasoningTokens": row.reasoning_tokens,
        "outputTokens": row.output_tokens, "totalTokens": row.total_tokens,
        "imageUsage": row.image_usage,
        "cacheWriteTtl": row.cache_write_ttl.as_deref().and_then(zenith_relay_core::usage::normalize_reported_cache_ttls),
    });
    if row.attempt > 0
        && row
            .routing
            .as_ref()
            .and_then(|routing| routing.transport.as_ref())
            .is_some_and(|transport| transport.mode == TransportMode::BasisPoints)
    {
        usage["inputCacheAccounting"] = bps_input_cache_accounting(row);
    }
    let routing = row.routing.as_ref().map(|routing| {
        json!({
            "reason": routing.reason, "eligibleCandidates": routing.eligible_candidates,
            "recoveryProbe": routing.recovery_probe, "attemptTransition": routing.attempt_transition,
            "connector": routing.connector, "connectionMethod": routing.connection_method,
            "quotaOrigin": routing.quota_origin, "quotaFreshness": routing.quota_freshness,
            "quotaRemainingBasisPoints": routing.quota_remaining_basis_points,
            "inFlightBefore": routing.in_flight_before, "attemptOutcome": routing.attempt_outcome,
            "transport": routing.transport.as_ref().map(transport::document),
            "cacheContext": routing.cache_context.as_ref().map(transport::cache_context),
            "cacheAffinity": routing.cache_affinity,
            "images": routing.images.as_ref().map(zenith_relay_core::usage::ImageDiagnostics::sanitized),
            "providerBackoff": routing.provider_backoff.as_ref().map(|backoff| json!({
                "scope": if backoff.scope == "*" { "candidate" } else { "model" },
                "modelRef": (backoff.scope != "*").then(|| model_ref(&backoff.scope)),
                "notBeforeMs": backoff.not_before_ms,
                "observedAtMs": backoff.observed_at_ms,
            })),
        })
    });
    let mut observation = json!({
        "requestRef": export.reference("request", &row.request_id),
        "attempt": row.attempt,
        "observedAt": chrono::DateTime::parse_from_rfc3339(&row.created_at).ok().map(|time| time.to_utc().to_rfc3339()),
        "atMs": chrono::DateTime::parse_from_rfc3339(&row.created_at).ok().map(|time| time.timestamp_millis()),
        "sourceRef": export.reference("source", &row.source_id),
        "candidateRef": row.candidate_id.as_deref().map(|value| export.reference("candidate", value)),
        "accountRef": row.account_id.as_deref().map(|value| export.reference("account", value)),
        "requestedModelRef": row.requested_model.as_deref().map(model_ref),
        "resolvedModelRef": row.resolved_model.as_deref().map(model_ref),
        "outcome": summary::outcome(row),
        "httpStatus": row.http_status, "errorOrigin": row.error_origin,
        "errorCode": error_category.and_then(zenith_relay_core::error_codes::definition).map(|definition| definition.code),
        "errorCategoryRef": error_category.map(|value| export.reference("errorCategory", value)),
        "requestOrigin": request_origin,
        "protocol": protocol,
        "latencyMs": row.latency_ms, "ttftMs": row.ttft_ms, "generationMs": row.generation_ms,
        "usage": usage, "routing": routing,
        "tools": row.tool_use.as_ref().map(tools::document),
    });
    if let Some(error) = row.upstream_error.as_ref()
        && let Some(failure) = error.websocket_stream_failure
    {
        observation["websocketStreamFailure"] = json!(failure);
        if let Some(detail) = error.websocket_stream_detail {
            observation["websocketStreamDetail"] = json!(detail);
        }
    }
    if row.attempt == 0
        && error_category == Some(zenith_relay_core::error_codes::ADAPTER_CONTINUATION_MISMATCH)
        && let Some(mismatch) = row
            .upstream_error
            .as_ref()
            .and_then(|error| error.continuation_mismatch)
    {
        observation["continuationMismatch"] = json!(mismatch);
    }
    if row.attempt == 0
        && error_category == Some(zenith_relay_core::error_codes::ADAPTER_CONTINUATION_MISSING)
        && let Some(reason) = row
            .upstream_error
            .as_ref()
            .and_then(|error| error.native_replay_miss)
    {
        observation["nativeReplayMiss"] = json!(reason);
    }
    if row.attempt == 0
        && error_category == Some(zenith_relay_core::error_codes::ADAPTER_REASONING_UNSUPPORTED)
        && let Some(rejection) = row
            .upstream_error
            .as_ref()
            .and_then(|error| error.reasoning_rejection)
    {
        observation["reasoningRejection"] = json!(rejection);
    }
    observation
}
