import type {
  DefaultServiceTier,
  ObservedServiceTier,
  ToolPolicyMode,
} from "./common";
import type { ApiEquivalentBreakdown, ApiEquivalentSummary, PricingMetadata } from "./pricing";
import type { SourceWireApi } from "./source";
import type recoveryGroups from "@relay/request-recovery";

/** Local prefix comparisons and, when reported, separate provider diagnostics. */
export type CacheContextDiagnostics = {
  baseline: "first_observation" | "completed_request" | "overlapping_requests" | "unavailable" | "size_limit";
  scope: "client_session" | "cache_key" | "unavailable";
  clientChanges: CacheContextSection[];
  upstreamChanges: CacheContextSection[];
  relayChanges: CacheContextSection[];
  clientHistory: CacheHistoryDiagnostics;
  upstreamHistory: CacheHistoryDiagnostics;
  relayHistory: CacheHistoryDiagnostics;
  clientPolicy?: CachePolicyDiagnostics | null;
  upstreamPolicy?: CachePolicyDiagnostics | null;
  candidateChanged: boolean | null;
  previousCompletedAgeMs: number | null;
  provider?: { type: "cache_hit" | "comparison_response_not_found" | "unavailable" }
    | { type: "cache_miss"; reason: "model_changed" | "prompt_cache_key_changed" | "service_tier_changed"
      | "tools_changed" | "text_format_changed" | "reasoning_effort_changed" | "verbosity_changed"
      | "context_compacted" | "input_changed"; cache_missed_tokens: number; comparison_reusable_tokens?: number } | null;
};

/** Observed controls only; omitted does not infer a model-specific default. */
export type CachePolicyDiagnostics = {
  mode: "omitted" | "implicit" | "explicit" | "other";
  ttl: "omitted" | "30m" | "12h" | "other";
  prewarm: "omitted" | "enabled" | "disabled" | "other";
  key: "omitted" | "present" | "empty" | "other";
  breakpoints: {
    explicit: number;
    ttlOverrides: number;
    other: number;
    /** One-based input item, not a token offset. */
    lastInputItem: number | null;
    complete: boolean;
  };
};

export type CacheContextSection =
  | "model" | "tools" | "instructions" | "reasoning" | "output_format" | "verbosity"
  | "tool_choice" | "parallel_tool_calls" | "cache_key" | "cache_policy" | "service_tier"
  | "context_management" | "truncation";

export type CacheHistoryDiagnostics = {
  comparison: "not_compared" | "unchanged" | "appended" | "rewritten" | "truncated" | "continuation";
  inputItems: number | null;
  /** Compact JSON bytes, not tokens. */
  inputBytes: number | null;
  sharedPrefixItems: number | null;
  firstChangedItemKind: "developer" | "user" | "assistant" | "tool_result" | "tool_call"
    | "reasoning" | "compaction" | "additional_tools" | "configuration_update" | "other" | null;
  /** Body alignment within the same request. */
  leadingContextAlignment?: {
    skippedClientItems: number;
    skippedUpstreamItems: number;
    skippedUpstreamRelayItems?: number | null;
    sharedPrefixItems: number;
    comparison: CacheHistoryDiagnostics["comparison"];
  } | null;
};

export type CacheAffinityMember = {
  quotaRemainingBasisPoints: number | null;
  providerCreditsMicroUnits: number | null;
  providerCreditsUnlimited: boolean;
  inFlight: number;
  effectiveCapacity: number;
};

/** Local admission evidence, not a provider cache-hit or cache-miss verdict. */
export type CacheAffinityDiagnostics = {
  selection: "preferred" | "warm_alternative" | "other";
  reason: "retained" | "no_binding" | "routing_policy" | "response_owner" | "owner_unavailable" | "recovery_probe" | "parallel_load" | "quota_headroom" | "provider_credits" | "health";
  healthFilter?: "failure_score" | "first_output_latency" | null;
  warmAlternatives?: number | null;
  readyWarmAlternatives?: number | null;
  /** Candidate counts, not request counts or provider cache hits. */
  warmRanking?: {
    measured: number;
    removedByFailure: number;
    removedByLatency: number;
    latencyOverrides?: number | null;
    passedWithMargin: number;
    removedByLoad: number;
    removedByResources: number;
  } | null;
  /** Cache evidence defeated the latency cutoff, not necessarily load or quota. */
  latencyOverride?: {
    readUnits: number;
    bestMs: number;
    preferredMs: number;
  } | null;
  /** Older records used a bounded latency margin. */
  latencyMargin?: {
    readUnits: number;
    bestMs: number;
    preferredMs: number;
    extraMs: number;
    passed: boolean;
  } | null;
  ownerBlockReason?: "already_tried" | "not_allowed" | "owner_mismatch" | "disabled" | "draining" | "route_unavailable" | "model_unavailable" | "operation_unavailable" | "auth_required" | "auth_blocked" | "quota_exhausted" | "linked_quota_exhausted" | "account_quota_limit" | "rate_limited" | "circuit_open" | "recovery_busy" | "capacity_busy" | null;
  preferred: CacheAffinityMember | null;
  selected: CacheAffinityMember;
  bestQuotaRemainingBasisPoints: number | null;
  bestProviderCreditsMicroUnits: number | null;
  bestProviderCreditsUnlimited: boolean;
  quotaLowWaterBasisPoints?: number | null;
  quotaSwitchMarginBasisPoints: number;
  providerCreditSwitchMarginMicroUnits: number;
  loadAllowanceRequests: number;
};

export type RouteLatencyDiagnostics = {
  state: "unknown" | "insufficient" | "ready" | "stale";
  sampleCount: number;
  unknownCount: number;
  minimumSamples: number;
  windowMs: number;
  asOfMs: number;
  lastObservedAtMs: number | null;
  p50Ms: number | null;
  p90Ms: number | null;
  p95Ms: number | null;
};

type SocketToolChanges = {
  tools: boolean;
  toolChoice: boolean;
  parallelToolCalls: boolean;
};

export type RoutingDiagnostics = {
  reason: "response_affinity" | "prompt_cache_affinity" | "only_eligible" | "routing_tier" | "source_role" | "parallel_load" | "source_load" | "pool_policy" | "quota_headroom" | "provider_credits" | "subscription_expiry" | "subscription_plan" | "resource_pace" | "stability" | "purchase_cost" | "fair_rotation" | "recovery_probe" | "fallback_attempt" | "manual_priority" | "stable_tie_break";
  recoveryProbe?: "circuit" | "siwc_internal_close" | null;
  attemptTransition?: "route_switch" | "same_route_retry" | "discovery_followup" | null;
  eligibleCandidates: number;
  quotaRemainingBasisPoints: number | null;
  inFlightBefore: number;
  dispatchesBefore: number;
  endpointKind?: string | null;
  /** Upstream declaration, not independently verified model identity. */
  upstreamResponseModel?: string | null;
  transport?: {
    upstreamHttpStatus?: number | null;
    downstreamHttpStatus?: number | null;
    failureKind?: "connection" | "upstream" | "local" | null;
    upstream: "http" | "websocket";
    mode: "native" | "protocol_conversion" | "bps" | "basis_points";
    fallbackReason?: "basis_points_http" | "protocol_conversion" | "websocket_disabled" | "websocket_unavailable" | "websocket_slow_handshake" | "existing_http_bridge" | null;
    responseFormat?: "json" | "sse" | "websocket_frames" | null;
    handshakeMs?: number | null;
    connectionReused?: boolean | null;
    connectionResetReason?: "new_session" | "missing_context" | "session_unavailable" | "session_wait_timeout" | "session_capacity_exceeded" | "session_expired" | "credential_changed" | "authorization_changed" | "connection_expired" | "connection_closed" | "web_search_activated" | "pending_frame" | "heartbeat_failed" | "response_interrupted" | "response_failed" | "unproven_output" | null;
    sessionWaitMs?: number | null;
    websocketSendToTerminalMs?: number | null;
    /** SIWC decoded messages, measured from send, before SSE conversion. */
    websocketReads?: {
      eventCount: number;
      firstEventMs?: number | null;
      textDeltaCount: number;
      textDeltaBytes: number;
      largestTextDeltaBytes: number;
      firstTextMs?: number | null;
      lastTextMs?: number | null;
      maxTextGapMs?: number | null;
      maxReadWaitMs: number;
      maxReadPauseMs?: number | null;
    } | null;
    reauth?: boolean | null;
    responseHeadersMs?: number | null;
    /** Stream parser/reasoning offsets; not raw wire or CPU measurements. */
    streamResponse?: {
      decodedBodyFirstMs?: number | null;
      sseJsonFirstMs?: number | null;
      upstreamReasoningFirstMs?: number | null;
      upstreamOutputFirstMs?: number | null;
      upstreamReasoningTextFirstMs?: number | null;
      upstreamTextFirstMs?: number | null;
      upstreamToolFirstMs?: number | null;
      /** First complete native item, before client-call validation. */
      upstreamToolFirstCompleteMs?: number | null;
    } | null;
    requestPreparationMs?: number | null;
    requestPayload?: {
      mode: "full" | "continuation";
      socketPriorTurnOmissions?: number | null;
      socketRestoredTools?: number | null;
      socketPreparationRefreshed?: boolean | null;
      socketCacheBaseline?: {
        previousInputTokens: number;
        previousCachedInputTokens: number;
        previousPrefixMismatchCount?: number | null;
        ageMs: number;
        suffixItems: number;
        firstSuffixKind: string;
        secondSuffixKind?: string | null;
        lookupRound: boolean;
        previousLookupRound: boolean;
        comparisonMatchesCheckpoint?: boolean | null;
        outputTurnOmissions?: number | null;
        catalogWireChanges?: SocketToolChanges | null;
        catalogFrameRewrites?: SocketToolChanges | null;
      } | null;
      fullRequestReason?: "bps_transport" | "basis_points_transport" | "protocol_conversion" | "stateless_image_request" | "no_previous_response_id" | "socket_checkpoint_unavailable" | "socket_settings_changed" | "socket_history_changed" | "socket_output_changed" | "socket_no_new_input" | null;
      /** Fixed field labels only; no item values, arbitrary keys or fingerprints. */
      socketOutputMismatch?: {
        outputIndex: number;
        fields: ("type" | "id" | "status" | "role" | "content" | "summary" | "encrypted_content" | "phase" | "name" | "namespace" | "arguments" | "encrypted_arguments" | "encrypted_function_args" | "async" | "call_id" | "caller" | "input" | "output" | "metadata" | "item_metadata" | "execution" | "tools" | "action" | "author" | "recipient" | "result" | "revised_prompt" | "created_by" | "agent" | "other")[];
        itemKind?: "message" | "reasoning" | "function_call" | "custom_tool_call" | "web_search_call" | "tool_search_call" | "tool_search_output" | "other" | null;
        /** Bounded aggregate differences; no unknown keys, values or hashes. */
        unknownFields?: {
          added: number;
          removed: number;
          changed: number;
          nullOnly: boolean;
          truncated: boolean;
          singleRemovedType?: "null" | "boolean" | "number" | "string" | "array" | "object" | null;
        } | null;
      } | null;
      socketOutputReconciled?:
        | "omitted_completed_message_status"
        | "omitted_completed_function_status"
        | "omitted_parsed_function_arguments"
        | "omitted_optional_function_fields"
        | "omitted_reasoning_created_by"
        | "omitted_root_agent_attribution"
        | "omitted_duplicate_turn_metadata"
        | "omitted_allowlisted_output_fields"
        | null;
      webSearchDeclared?: boolean | null;
      socketRuntime?: {
        start: "first_listener" | "listener_restart" | "runtime_replacement";
        generation: number;
        ageMs: number;
        priorSessionGeneration?: number | null;
        /** Snapshot at replacement, not permission to resume the previous socket. */
        priorTurnParked?: boolean | null;
      } | null;
      /** Disjoint JSON bytes before compression; input catalogs and instructions count in their own buckets. */
      socketFrameBytes?: { tools: number; input: number; instructions: number; other: number } | null;
      /** Unchanged root declarations on a continuation, already counted in socketFrameBytes.tools. */
      socketRepeatedToolsBytes?: number | null;
      jsonBytes: number;
      /** Encoded body bytes, excluding HTTP/WebSocket framing and TLS. */
      bodyBytes: number;
      contentEncoding: "identity" | "zstd" | "permessage-deflate";
      compressionMs?: number | null;
      /** Wall time including preparation and blocking-pool scheduling. */
      compressionUs?: number | null;
      /** Credential preparation and BPS access checks for this send. */
      authorizationMs?: number | null;
      /** HTTP setup after authorization; includes encoding, before execute. */
      httpDispatchPreparationMs?: number | null;
      /** HTTP execute to headers, not upload-only time or total TTFT. */
      httpSendToHeadersMs?: number | null;
    } | null;
    requestPreparation?: {
      /** Protocols and counts only; catalog names and payloads stay private. */
      conversion?: {
        from: SourceWireApi;
        to: SourceWireApi;
        restoredNativeTurns: number;
        callableFunctions: number;
        deferredMessageTools: number;
      } | null;
      /** Explicit SIWC compatibility mode omitted the client's output-token cap. */
      siwcOutputLimitOmitted?: boolean | null;
      bodyMs?: number | null;
      /** Included in bodyMs. */
      schemaValidationMs?: number | null;
      catalogMs?: number | null;
      serializationMs?: number | null;
      attachmentsMs?: number | null;
      /** Substages of attachmentsMs; concurrent waits are wall time, not summed uploads. */
      attachments?: {
        credentialMs?: number | null;
        stagingMs: number;
        resolveMs: number;
        imageCount: number;
        fileReferences: number;
        uploadedImages: number;
        uploadedBytes: number;
        reusedImages: number;
      } | null;
      /** Prepared-context accounting after attachments; not all diagnostic overhead. */
      contextAccountingMs?: number | null;
    } | null;
    httpVersion?: string | null;
    upstreamResponseMs?: number | null;
    clientFirstOutputMs?: number | null;
    clientResponseReadyMs?: number | null;
    /** Optional native backend measurements; not additive Relay phases. */
    codexServerTiming?: {
      overheadMs?: number;
      inferenceMs?: number;
      engineIapiTtftMs?: number;
      engineServiceTtftMs?: number;
      engineIapiTbtMs?: number;
      engineServiceTbtMs?: number;
    } | null;
  } | null;
  cacheContext?: CacheContextDiagnostics | null;
  cacheAffinity?: CacheAffinityDiagnostics | null;
  /** Same candidate, route and requested reasoning level, before selection. */
  routeLatency?: RouteLatencyDiagnostics | null;
  /** Normalized provider clock evidence, separate from local recovery delays. */
  providerBackoff?: {
    scope: string;
    notBeforeMs: number;
    observedAtMs?: number | null;
  } | null;
  requestTiming?: {
    durationMs: number;
    ttftMs: number | null;
    /** Logical finalization only; not another send or usage observation. */
    projectionOnly: boolean;
    /** Cumulative local waits; do not sum snapshots across attempts. */
    waiting?: {
      totalMs: number;
      capacity?: { count: number; durationMs: number } | null;
      recovery?: { count: number; durationMs: number } | null;
      poolEvent?: { count: number; durationMs: number } | null;
      /** Scheduler delay, not a raw provider Retry-After header. */
      lastRecoveryDelayMs?: number | null;
      /** Proposed quota delay that exceeded the request window; not elapsed time. */
      skippedQuotaDelayMs?: number | null;
      stopReason?: "queue_full" | "wait_expired" | null;
    } | null;
  } | null;
  attemptOutcome?: "completed" | "tool_discovery" | "retry_selection" | "retry_repair" | "retry_authorization" | "returned_failure" | "execution_uncertain" | "client_disconnected" | null;
};

export type RequestContextSize = {
  bodyBytes: number;
  instructionBytes: number;
  /** Consecutive system/developer items at either end of the prepared BPS input. */
  instructionPlacement?: { leadingBytes: number; trailingBytes: number };
  conversationBytes: number;
  toolCatalogBytes: number;
  /** Disjoint categories sum to conversationBytes; absent in legacy observations. */
  conversation?: {
    messageBytes: number;
    toolCallBytes: number;
    toolResultBytes: number;
    reasoningBytes: number;
    attachmentBytes: number;
    otherBytes: number;
    itemCount: number;
    attachmentCount: number;
  };
};

export type ToolUseDiagnostics = {
  providerUsage?: {
    serverToolCalls?: Partial<Record<"web_search" | "web_fetch" | "code_execution", number>>;
    /** Subsets of cache-write totals, not additional tokens or charges. */
    cacheWriteTokensByTtl?: Record<string, number>;
    cacheMode?: "implicit" | "explicit";
    /** Returned policy, not the lifetime of every written prefix. */
    cacheRetention?: string;
  };
  clientToolCount: number;
  clientWebSearchDeclared?: boolean | null;
  /** Post-policy catalog, before BPS prompt encoding or other transport changes. */
  forwardedToolCount: number;
  clientSchemaBytes?: number;
  forwardedSchemaBytes?: number;
  clientContext?: RequestContextSize;
  upstreamContext?: RequestContextSize;
  basisPointsCatalog?: {
    mode: "full" | "compact" | "discovery";
    selectionReason?: "requested_full" | "requested_compact" | "requested_discovery"
      | "automatic_discovery" | "below_discovery_threshold" | "no_tools"
      | "lookup_tool_present" | "dispatch_budget";
    /** Subset of upstream instructionBytes, not all generated text. */
    relayToolInstructionBytes?: number;
    fullSchemaBytes: number;
    renderedSchemaBytes: number;
    catalogPromptBytes: number;
    loadedToolCount: number;
    discoveryRounds: number;
    discoveryInputTokens?: number;
    discoveryLatencyMs?: number;
    discoveryOutputTokens?: number;
  };
  filteredToolCount?: number;
  policyMode?: ToolPolicyMode;
  policyOutcome?: "pass_through" | "below_threshold" | "no_selection" | "unchanged" | "filtered" | "deferred";
  policyFallback?: boolean;
  deferredToolSearch?: boolean;
  toolChoice: "unspecified" | "auto" | "required" | "none" | "allowed_tools" | "specific";
  toolCallCount: number;
  requestedParallelToolCalls?: boolean | null;
  upstreamToolCallCount?: number | null;
  toolCallsReadyMs?: number | null;
  textOutput: boolean;
  terminalOutput: "unknown" | "empty" | "text" | "tool_call" | "mixed";
};

export type ErrorOrigin = "provider" | "account" | "relay";
export type UsageTransport = "http" | "websocket";
export type UpstreamErrorDetails = {
  httpStatus: number | null;
  code: string | null;
  errorType: string | null;
  parameter?: string | null;
  requestId?: string | null;
  websocketStreamFailure?: "eof_before_terminal" | "close_before_terminal" | "read_failed"
    | "unexpected_frame" | "heartbeat_timeout" | "heartbeat_failed" | "invalid_event_json"
    | "invalid_event_type" | "invalid_response_id" | "response_id_changed" | "unexpected_text_only_output" | null;
  websocketStreamDetail?: "close_normal_or_unspecified" | "close_going_away" | "close_protocol"
    | "close_policy" | "close_too_large" | "close_internal" | "close_restart" | "close_try_later"
    | "close_other" | "read_reset" | "read_aborted" | "read_eof" | "read_timeout" | "read_io"
    | "read_protocol" | "read_too_large" | "read_encoding" | "read_other" | null;
  message: string | null;
  redacted: boolean;
  truncated: boolean;
};
export type ReasoningEffort = "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra";

/** Fields shared by local SQLite queries and runtime usage events. */
type UsageEventRecord = {
  id: number;
  requestId: string;
  attempt: number;
  routing?: RoutingDiagnostics | null;
  requestedModel: string | null;
  resolvedModel: string | null;
  requestedReasoningEffort?: ReasoningEffort | null;
  effectiveReasoningEffort?: ReasoningEffort | null;
  wireApi: SourceWireApi;
  transport: UsageTransport;
  serviceTier?: DefaultServiceTier;
  appliedServiceTier?: ObservedServiceTier | null;
  success: boolean;
  httpStatus: number;
  errorCategory: string | null;
  errorOrigin?: ErrorOrigin | null;
  upstreamError?: UpstreamErrorDetails | null;
  imageUsage?: {
    inputTextTokens?: number | null;
    inputImageTokens?: number | null;
    cachedInputTokens?: number | null;
    cachedTextTokens?: number | null;
    cachedImageTokens?: number | null;
    outputImageTokens?: number | null;
    outputTextTokens?: number | null;
    svgUsage?: {
      model?: string | null;
      inputTokens?: number | null;
      outputTokens?: number | null;
      reasoningTokens?: number | null;
      totalTokens?: number | null;
    } | null;
    generatedImages: number;
    inputDetailsConsistent?: boolean | null;
    outputDetailsConsistent?: boolean | null;
  } | null;
  toolUse?: ToolUseDiagnostics;
  latencyMs: number;
  ttftMs?: number | null;
  generationMs?: number | null;
  inputTokens: number | null;
  cachedInputTokens: number | null;
  cacheWriteInputTokens?: number | null;
  cacheWriteTtl?: string | null;
  reasoningTokens: number | null;
  outputTokens: number | null;
  totalTokens: number | null;
  apiEquivalent?: ApiEquivalentSummary;
};

export type LocalUsage = UsageEventRecord & {
  categoryRecovery?: keyof typeof recoveryGroups;
  apiEquivalentBreakdown?: ApiEquivalentBreakdown;
  createdAt: string;
  sourceId: string;
  accountId?: string | null;
  clientContextId?: string | null;
  ttftMs: number | null;
  generationMs: number | null;
  /** Estimated tokens per second only when distinct text deltas were observed. */
  textOutputSpeed?: number;
};

export type UsageTotals = {
  requests: number;
  successfulRequests: number;
  latencyMs: number;
  ttftMs: number;
  ttftSamples: number;
  generationMs: number;
  generationSamples: number;
  generationOutputTokens: number;
  inputTokens: number;
  cachedInputTokens: number;
  cachedInputSamples: number;
  /** Valid pairs from physical sends; older previews can omit these counters. */
  cacheRateInputTokens?: number;
  cacheRateCachedInputTokens?: number;
  cacheWriteInputTokens?: number;
  cacheWriteInputSamples?: number;
  reasoningTokens: number;
  outputTokens: number;
  totalTokens: number;
  speedOutputTokens: number;
  speedDurationMs: number;
  apiEquivalent: ApiEquivalentSummary;
};

export type UsageGroup = {
  key: string;
  label?: string | null;
  totals: UsageTotals;
};

export type UsageBucket = {
  startMs: number;
  totals: UsageTotals;
};

export type CacheSessionRecord = {
  clientContextId: string;
  candidateKind: "account" | "source";
  candidateId: string;
  startedAt: string;
  touchedAt: string;
  model: string | null;
  cacheWriteTtl: string | null;
};

export type UsageFilterOptions = {
  models: string[];
  poolMembers: string[];
  wireApis: string[];
  transports: string[];
  errorCategories: string[];
};

export type LocalUsagePage = {
  events: LocalUsage[];
  /** Pagination for bounded sends-only reads with partial totals/counts. */
  hasMore?: boolean;
  /** Echoed by hosts that actually applied the requested workload filter. */
  workload?: UsageWorkload;
  /** Older desktop hosts can omit the projection or only provide advanced fields. */
  filterOptions?: Partial<UsageFilterOptions>;
  total: number;
  page: number;
  pageSize: number;
  totalPages: number;
  totals: UsageTotals;
  models: UsageGroup[];
  poolMembers: UsageGroup[];
  buckets?: UsageBucket[];
  pricing?: PricingMetadata;
};

/** Explicit task markers; unmarked requests remain in the conversation scope. */
export type UsageWorkload = "conversation" | "memory" | "background";

export type UsageQuery = {
  /** Desktop-only: false loads a bounded sends page without global statistics. */
  includeReport?: boolean;
  page?: number;
  pageSize?: number;
  range?: "daily" | "weekly" | "monthly" | "custom";
  fromMs?: number;
  toMs?: number;
  bucketMs?: number;
  modelQuery?: string;
  sourceOrAccountQuery?: string;
  /** Exact Desktop card membership, not the usage log's substring search. */
  accountCardId?: string;
  /** Omitted includes all usage, including memory and other background work. */
  workload?: UsageWorkload;
  wireApi?: SourceWireApi;
  transport?: UsageTransport;
  success?: boolean;
  errorCategory?: string;
  requestIdQuery?: string;
  requestId?: string;
  /** Optional response projections; omitted keeps compatibility with older hosts. */
  includeEvents?: boolean;
  includeModels?: boolean;
  includePoolMembers?: boolean;
  includeFilterOptions?: boolean;
};
