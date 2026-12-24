import { describe, expect, test } from "bun:test";
import { createInstance } from "i18next";
import recoveryGroups from "@relay/request-recovery" with { type: "json" };
import { failureFields } from "../../support/requestRecovery";
import {
  codexRequestOriginFromErrorCategory,
  normalizeObservedServiceTier,
  physicalRequestRows,
  usageRowsFromLocal,
  type UsageRow,
} from "@/features/relay/pages/usage/usageData";
import { durationLabel, requestCacheStorage } from "@/features/relay/pages/usage/requestCacheStorage";
import type { LocalUsage } from "@/features/relay/api/types";
import { formatUsageApiEquivalent } from "@/features/relay/usageFormatting";
import { differentAppliedTier, formatErrorCategory, formatModelId, formatReasoningEffort, formatReasoningSummary, formatTiming, formatWireApi, prefixErrorOrigin, requestRecoveryKey, requestStatusHint, requestStatusKind, requestStatusLabel } from "@/features/relay/pages/usage/usageReportFormat";
import en from "@/i18n/locales/en.json" with { type: "json" };
import ru from "@/i18n/locales/ru.json" with { type: "json" };
import zh from "@/i18n/locales/zh-CN.json" with { type: "json" };

test("recovery uses the final outcome, not the HTTP status or an earlier failed attempt", async () => {
  const failed = (category: string) => row({ success: false, httpStatus: 429, ...failureFields(category) });
  const limited = failed("upstream_rate_limited");
  expect(requestRecoveryKey(limited)).toBe("usage.recovery.limit");
  expect(requestRecoveryKey(failed("upstream_quota_exhausted"))).toBe("usage.recovery.quota");
  expect(requestRecoveryKey(failed("upstream_daily_quota"))).toBe("usage.recovery.quota");
  expect(requestRecoveryKey(failed("upstream_enforced_spend_limit"))).toBe("usage.recovery.spending");
  for (const errorCategory of ["upstream_gateway_timeout", "http_send_start_timeout", "stream_first_output_timeout", "upstream_transport_timeout"])
    expect(requestRecoveryKey(failed(errorCategory))).toBe("usage.recovery.transport");
  expect(requestRecoveryKey(failed("upstream_transport_connect"))).toBe("sources.recovery.connection");
  expect(requestRecoveryKey(failed("upstream_transport_body"))).toBe("usage.recovery.partial");
  expect(requestRecoveryKey(failed("adapter_tool_unsupported"))).toBe("usage.recovery.parameters");
  expect(requestRecoveryKey({ ...limited, categoryRecovery: undefined })).toBe("usage.recovery.unknown");
  expect(requestRecoveryKey({ ...limited, success: true })).toBeNull();
  expect(requestRecoveryKey({ ...failed("upstream_key_spend_limit"), routing: {
    reason: "quota_headroom", eligibleCandidates: 1, quotaRemainingBasisPoints: null,
    inFlightBefore: 0, dispatchesBefore: 0, attemptOutcome: "execution_uncertain",
  } })).toBe("usage.execution.stops.execution_uncertain");
  expect(requestRecoveryKey(failed("client_cancelled"))).toBe("usage.execution.stops.client_disconnected");
  for (const [lng, translation] of Object.entries({ en, ru, "zh-CN": zh })) {
    const i18n = createInstance();
    await i18n.init({ lng, resources: { [lng]: { translation } } });
    const unknown = failed("future_failure");
    expect(requestStatusHint(unknown, i18n.t)).toBe(translation.usage.unknownFailure);
    expect(requestRecoveryKey(unknown)).toBe("usage.recovery.unknown");
    for (const errorCategory of ["relay_outcome_pending", "relay_upstream_failed", "upstream_conflict"] as const) {
      const failure = { ...failed(errorCategory), httpStatus: 503 };
      expect(requestStatusHint(failure, i18n.t)).toBe(translation.usage.errorCategories[errorCategory]);
      expect(requestRecoveryKey(failure)).toBe("usage.recovery.partial");
    }
    const categories = new Set(Object.values(recoveryGroups).flat());
    for (const category of Object.keys(translation.usage.errorCategories)) {
      if (!codexRequestOriginFromErrorCategory(category)) expect(categories.has(category), `${lng}: ${category}`).toBeTrue();
    }
    for (const errorCategory of categories) {
      const failure = failed(errorCategory);
      const context = `${lng}: ${errorCategory}`;
      const key = requestRecoveryKey(failure);
      expect(requestStatusHint(failure, i18n.t), context).not.toBe(translation.usage.unknownFailure);
      expect(key, context).not.toBe("usage.recovery.unknown");
      expect(key && i18n.exists(key), context).toBeTrue();
    }
  }
});

test("the same timeout requires different guidance before and after sending", async () => {
  const i18n = createInstance();
  await i18n.init({ lng: "ru", resources: { ru: { translation: ru } } });
  const timeout = row({ success: false, httpStatus: 502, ...failureFields("upstream_transport_timeout") });
  const routing = {
    reason: "only_eligible", eligibleCandidates: 1, quotaRemainingBasisPoints: null,
    inFlightBefore: 0, dispatchesBefore: 0, transport: { upstream: "http", mode: "native", failureKind: "connection" },
  } as const;
  expect(requestStatusHint({ ...timeout, routing }, i18n.t)).toBe(ru.accounts.errors.connectionTimeout);
  expect(requestRecoveryKey({ ...timeout, routing })).toBe("sources.recovery.connection");
  expect(requestStatusHint(timeout, i18n.t)).toBe(ru.usage.errorCategories.upstream_transport_timeout);
  expect(requestRecoveryKey(timeout)).toBe("usage.recovery.transport");
  const uncertain = { ...timeout, routing: { ...routing, attemptOutcome: "execution_uncertain" as const } };
  expect(requestStatusHint(uncertain, i18n.t)).toBe(ru.usage.errorCategories.upstream_transport_timeout);
  expect(requestRecoveryKey(uncertain)).toBe("usage.execution.stops.execution_uncertain");
});

test("failed sign-in, refresh and storage do not look like billed generations", () => {
  for (const [errorCategory, hint] of [
    ["account_auth", "signIn"], ["account_rotation_recovery_required", "signIn"],
    ["account_refresh", "refresh"], ["upstream_refresh_token_reused", "refresh"],
    ["account_token_persistence", "storage"], ["account_credential_store_unavailable", "storage"],
    ["upstream_access_program_invalid", "accessMode"], ["upstream_access_program_not_enabled", "accessMode"],
    ["models_timeout", "catalogConnection"], ["models_unauthorized", "credentials"], ["models_forbidden", "access"],
    ["thread_continue_in_flight", "waitForMessage"], ["thread_already_continued", "latestMessage"],
    ["thread_fingerprint_mismatch", "threadSettings"], ["thread_not_found", "fullHistory"],
    ["image_output_missing", "partial"], ["compaction_response_invalid", "partial"], ["stream_error", "partial"],
  ] as const) {
    expect(requestRecoveryKey(row({ success: false, ...failureFields(errorCategory) }))).toBe(`usage.recovery.${hint}`);
  }
});

test("request protocols and materially different observed tiers retain their labels", async () => {
  for (const [language, translations] of Object.entries({ en, ru })) {
    const i18n = createInstance();
    await i18n.init({ lng: language, resources: { [language]: { translation: translations } } });
    for (const [wireApi, label] of Object.entries({
      responses: translations.usage.protocols.responses,
      messages: translations.usage.protocols.messages,
      chat_completions: translations.usage.protocols.chatCompletions,
      gemini: translations.usage.protocols.gemini,
      gemini_interactions: translations.usage.protocols.gemini_interactions,
      custom_api: "custom_api",
    })) {
      expect(formatWireApi(wireApi, i18n.t)).toBe(label);
    }
    expect(differentAppliedTier({ serviceTier: "fast", appliedServiceTier: "priority" }, i18n.t)).toBeNull();
    expect(differentAppliedTier({ serviceTier: "fast", appliedServiceTier: "default" }, i18n.t)).toBe(translations.pool.serviceTiers.standard);
    expect(differentAppliedTier({ serviceTier: "standard", appliedServiceTier: null }, i18n.t)).toBeNull();
    expect(differentAppliedTier({ serviceTier: "standard", appliedServiceTier: "flex" }, i18n.t)).toBe("Flex");
    expect(formatWireApi(null, i18n.t)).toBe("—");
  }
});

const row = (overrides: Partial<UsageRow> = {}): UsageRow => ({
  id: "request",
  attempt: 1,
  time: "2026-08-23T00:00:00.000Z",
  success: true,
  model: "gpt-5.4",
  requestedModel: "gpt-5.4",
  routedModel: "gpt-5.4",
  requestedReasoningEffort: null,
  effectiveReasoningEffort: null,
  connection: "Account",
  wireApi: "responses",
  transport: "http",
  serviceTier: "standard",
  appliedServiceTier: null,
  ttft: 100,
  generationMs: 500,
  duration: 700,
  inputTokens: 20,
  cachedInputTokens: null,
  cacheWriteInputTokens: null,
  cacheWriteTtl: null,
  reasoningTokens: 5,
  outputTokens: 25,
  tokens: 45,
  requestId: "request",
  httpStatus: 200,
  errorCategory: null,
  errorOrigin: null,
  toolUse: null,
  routing: null,
  accountId: "account",
  candidateKind: "account",
  candidateKey: "account",
  apiEquivalent: { microUsd: 1_500_000, pricedTokens: 45, unpricedTokens: 0 },
  requestOrigin: null,
  clientContextId: null,
  ...overrides,
});

describe("usage data", () => {
  test("typed WebSocket observations distinguish restarts, timeouts and an unqualified close", async () => {
    for (const [locale, translation] of [["ru", ru], ["en", en]] as const) {
      const i18n = createInstance();
      await i18n.init({ lng: locale, resources: { [locale]: { translation } } });
      const upstreamError = {
        httpStatus: 200, code: "upstream_stream", errorType: "relay_stream_transport",
        message: "Relay stream transport: timeout=false", redacted: false, truncated: false,
      };
      const failed = { success: false, errorCategory: "upstream_transport", httpStatus: 502 };
      for (const [websocketStreamFailure, websocketStreamDetail, title] of [
        ["close_before_terminal", "close_restart", "close_restart"],
        ["close_before_terminal", null, "close_before_terminal"],
        ["read_failed", "read_timeout", "read_timeout"],
        ["read_failed", "read_reset", "read_reset"],
        ["read_failed", null, "read_failed"],
        ["eof_before_terminal", null, "eof_before_terminal"],
      ] as const) {
        const data = row({ ...failed, upstreamError: { ...upstreamError, websocketStreamFailure, websocketStreamDetail } });
        expect(requestStatusHint(data, i18n.t)).toBe(translation.usage.socketFailure[title]);
        expect(requestStatusHint({ ...data, success: true }, i18n.t)).toBe(translation.common.success);
      }
      expect(requestStatusHint(row({ ...failed, upstreamError }), i18n.t))
        .toBe(translation.usage.errorCategories.upstream_transport);
    }
  });

  test("foreground status names retain the specific failure without a redundant prefix", async () => {
    for (const [locale, translation] of [["ru", ru], ["en", en]] as const) {
      const i18n = createInstance();
      await i18n.init({ lng: locale, resources: { [locale]: { translation } } });
      for (const errorCategory of ["upstream_quota_exhausted", "upstream_error", "upstream_rate_limited"]) {
        expect(requestStatusHint(row({ success: false, errorCategory }), i18n.t))
          .toBe(formatErrorCategory(errorCategory, i18n.t));
      }
      expect(requestStatusHint(row(), i18n.t)).toBe(translation.common.success);
      const cancelled = row({ success: false, errorCategory: "client_cancelled" });
      expect(requestStatusHint(cancelled, i18n.t)).toBe(requestStatusLabel(cancelled, i18n.t));
    }
  });

  test("background origin does not override the observed execution result", async () => {
    for (const task of ["activity_summary", "task_title", "memory_extraction", "memory_consolidation"]) {
      const requestOrigin = codexRequestOriginFromErrorCategory(`codex_${task}`);
      expect(requestOrigin).not.toBeNull();
      expect(requestStatusKind(row({ requestOrigin, success: true }))).toBe("success");
      expect(requestStatusKind(row({ requestOrigin, success: false, httpStatus: 502 }))).toBe("error");
      expect(requestStatusKind(row({ requestOrigin, success: false, errorCategory: "client_cancelled" }))).toBe("cancelled");
      expect(requestStatusKind(row({ requestOrigin, success: false, httpStatus: 200, routing: {
        reason: "quota_headroom", eligibleCandidates: 1, quotaRemainingBasisPoints: null,
        inFlightBefore: 0, dispatchesBefore: 0, attemptOutcome: "tool_discovery",
      } }))).toBe("pending");
      const blocked = codexRequestOriginFromErrorCategory(`codex_background_blocked_${task}`);
      expect(requestStatusKind(row({ requestOrigin: blocked, success: false }))).toBe("warning");
      expect(requestStatusKind(row({ requestOrigin: blocked, success: true }))).toBe("warning");
    }
    for (const [locale, translation] of [["ru", ru], ["en", en]] as const) {
      const i18n = createInstance();
      await i18n.init({ lng: locale, resources: { [locale]: { translation } }, initImmediate: false });
      const background = row({ requestOrigin: codexRequestOriginFromErrorCategory("codex_task_title") });
      expect(requestStatusHint(background, i18n.t)).toBe(`${translation.common.success} · ${translation.codex.taskTitle}`);
      const failed = row({
        requestOrigin: codexRequestOriginFromErrorCategory("codex_memory_extraction"),
        success: false,
        errorCategory: "upstream_rate_limited",
      });
      expect(requestStatusHint(failed, i18n.t)).toContain(translation.common.failed);
      expect(requestStatusHint(failed, i18n.t)).toContain(translation.codex.memoryExtractionTitle);
    }
  });

  test("client cancellation is distinct from provider failure, including legacy 502 rows", async () => {
    const cancelled = row({ success: false, httpStatus: 502, errorCategory: "client_cancelled" });
    expect(requestStatusKind(cancelled)).toBe("cancelled");
    expect(requestStatusKind({ ...cancelled, success: true })).toBe("success");
    expect(requestStatusKind({ ...cancelled, errorCategory: "upstream_rate_limited" })).toBe("error");
    expect(requestStatusKind({ ...cancelled, errorCategory: null, routing: {
      reason: "quota_headroom", eligibleCandidates: 1, quotaRemainingBasisPoints: null,
      inFlightBefore: 0, dispatchesBefore: 0, attemptOutcome: "client_disconnected",
    } })).toBe("cancelled");
    for (const [locale, translation, expected] of [["ru", ru, "Клиент отменил запрос"], ["en", en, "Client cancelled the request"]] as const) {
      const i18n = createInstance();
      await i18n.init({ lng: locale, resources: { [locale]: { translation } }, initImmediate: false });
      expect(requestStatusLabel(cancelled, i18n.t.bind(i18n))).toBe(expected);
    }
  });
  test("catalog discovery is pending, not a failed or successful logical request", async () => {
    const pending = row({ success: false, routing: {
      reason: "quota_headroom", eligibleCandidates: 1, quotaRemainingBasisPoints: null,
      inFlightBefore: 0, dispatchesBefore: 0, attemptOutcome: "tool_discovery",
    } });
    expect(requestStatusKind(pending)).toBe("pending");
    expect(requestStatusKind({ ...pending, httpStatus: 502 })).toBe("error");
    expect(requestStatusKind({ ...pending, httpStatus: null })).toBe("error");
    expect(requestStatusKind({ ...pending, errorCategory: "adapter_upstream_response_invalid" })).toBe("error");
    expect(requestStatusKind({ ...pending, routing: null })).toBe("error");
    expect(requestStatusKind({ ...pending, success: true })).toBe("success");
    for (const [locale, translation, expected] of [
      ["ru", ru, "Поиск инструментов"],
      ["en", en, "Tool lookup"],
    ] as const) {
      const i18n = createInstance();
      await i18n.init({ lng: locale, resources: { [locale]: { translation } }, initImmediate: false });
      expect(requestStatusLabel(pending, i18n.t.bind(i18n))).toBe(expected);
    }
  });

  test("timing keeps unknown first output distinct from total duration and known zero", async () => {
    for (const [locale, translation, unknown, zero, known] of [
      ["ru", ru, "— / 20,9 с", "0 мс / 428 мс", "128 мс / 428 мс"],
      ["en", en, "— / 20.9 s", "0 ms / 428 ms", "128 ms / 428 ms"],
    ] as const) {
      const i18n = createInstance();
      await i18n.init({ lng: locale, resources: { [locale]: { translation } }, initImmediate: false });
      const t = i18n.t.bind(i18n);
      expect(formatTiming(null, 20_900, locale, t)).toBe(unknown);
      expect(formatTiming(0, 428, locale, t)).toBe(zero);
      expect(formatTiming(128, 428, locale, t)).toBe(known);
    }
  });

  test("decodes Relay model aliases for display without changing unknown IDs", () => {
    expect(formatModelId("zenith/Z2xtLTUuMw")).toBe("glm-5.3");
    expect(formatModelId("zenith/azMtMjU2aw")).toBe("k3-256k");
    expect(formatModelId("zenith/not-base64!")).toBe("zenith/not-base64!");
    expect(formatModelId("vendor/model")).toBe("vendor/model");
    expect(formatModelId("claude-fable-5")).toBe("claude-fable-5");
    expect(formatModelId("claude-sonnet-5")).toBe("claude-sonnet-5");
    expect(formatModelId("public-alias", "vendor/model")).toBe("public-alias");
  });

  test("Desktop aliases need a resolved model and retain raw IDs for both hosts", () => {
    const legacySuffix = Array(32).fill("ab").join("-");
    const aliases = [
      "claude-sonnet-5-relay-a1b2-c3d4-e5f6-7890",
      "claude-fable-5-relay-a1b2-c3d4-e5f6-7890",
      "claude-relay-a1b2-c3d4-e5f6-7890",
      `claude-zenith-${legacySuffix}`,
      `claude-fable-5-zenith-${legacySuffix}`,
    ];
    const labels = {
      removedAccount: "Removed",
      unknownConnection: "Unknown", accountLabels: new Map<string, string>(), sourceLabels: new Map<string, string>(),
      accountDisplayName: (label: string) => label,
    };
    for (const alias of aliases) {
      expect(formatModelId(alias)).toBe("—");
      expect(formatModelId(alias.toUpperCase(), "vendor/model")).toBe("vendor/model");
      expect(formatModelId(alias, "zenith/Z2xtLTUuMw")).toBe("glm-5.3");
      expect(formatModelId(alias, aliases[0])).toBe("—");
      for (const resolvedModel of [null, "vendor/model"]) {
        const base = {
          id: 1, requestId: "synthetic-request", attempt: 1,
          requestedModel: alias, resolvedModel,
          wireApi: "messages" as const, transport: "http" as const,
          success: resolvedModel !== null, httpStatus: resolvedModel ? 200 : 404, errorCategory: null,
          latencyMs: 1, inputTokens: null, cachedInputTokens: null,
          reasoningTokens: null, outputTokens: null, totalTokens: null,
        };
        const local = usageRowsFromLocal([{ ...base, createdAt: "2026-10-16T00:00:00Z", sourceId: "source" }], labels);
        expect(local[0]).toMatchObject({ model: resolvedModel, requestedModel: alias, routedModel: resolvedModel });
      }
    }
  });

  test("reasoning reports normalize historical aliases and show actual changes", async () => {
    const i18n = createInstance();
    await i18n.init({ lng: "ru", resources: { ru: { translation: ru } }, initImmediate: false });
    const t = i18n.t.bind(i18n);
    for (const effort of ["xhigh", "very_high", "extra-high", "Very high"]) {
      expect(formatReasoningEffort(effort, t)).toBe("Очень высокое");
    }
    expect(formatReasoningSummary({
      requestedReasoningEffort: "xhigh",
      effectiveReasoningEffort: "xhigh",
    }, t)).toBe("Очень высокое");
    expect(formatReasoningSummary(JSON.parse('{"requestedReasoningEffort":"very_high","effectiveReasoningEffort":"xhigh"}'), t)).toBe("Очень высокое");
    expect(formatReasoningSummary({
      requestedReasoningEffort: "high",
      effectiveReasoningEffort: "xhigh",
    }, t)).toBe("Запрошено: Высокое, передано: Очень высокое");
    expect(formatReasoningEffort("none", t)).toBe("Выключено");
  });

  test("send rows retain each attempt and replace only repeated observations of that send", () => {
    const lookup = row({ id: 1, success: false, tokens: 15, inputTokens: 10, outputTokens: 5, cachedInputTokens: 5 });
    const final = row({ id: 2, attempt: 2, duration: 8000, inputTokens: 30, cachedInputTokens: 20 });
    const corrected = { ...lookup, tokens: 25, inputTokens: 20, time: "2026-08-23T00:00:09Z" };
    const rows = physicalRequestRows([lookup, final, corrected, final]);
    expect(rows).toEqual([corrected, final]);
  });

  test("legacy record IDs do not collide with request attempts or other ID types", () => {
    const sends = [
      row({ id: 1, requestId: null }),
      row({ id: "1", requestId: null }),
      row({ id: 2, requestId: "record" }),
    ];
    expect(physicalRequestRows(sends)).toEqual(sends);
  });

  test("usage error messages keep an English source prefix without duplication", () => {
    expect(prefixErrorOrigin("account", "Provider: upstream rejected request")).toBe(
      "Account: upstream rejected request",
    );
    expect(prefixErrorOrigin("relay", "Relay: request failed")).toBe("Relay: request failed");
    expect(prefixErrorOrigin(null, "historical request failed")).toBe("historical request failed");
  });

  test("returned defaults and per-prefix writes remain independent", () => {
    const evidence = requestCacheStorage({ cacheMode: "explicit", cacheRetention: "30m",
      cacheWriteTokensByTtl: { "12h": 70, "5m": 3, "1h": 0, secret: 20 } }, "5m, 12h");
    expect(evidence.mode).toBe("explicit");
    expect(evidence.retention).toMatchObject({ value: 30, unit: "minute" });
    expect(evidence.writes.map(({ key, count }) => [key, count])).toEqual([["5m", 3], ["12h", 70]]);
    expect(evidence.reported).toEqual([]);
    expect(requestCacheStorage({ cacheRetention: "in_memory" }, null)).toEqual({
      mode: null, retention: "in_memory", reported: [], writes: [],
    });
  });

  test("a legacy response window has no write count or deadline", () => {
    const evidence = requestCacheStorage(undefined, "5m, 1h");
    expect(evidence.reported.map((w) => durationLabel(w, "en"))).toEqual(["5 min", "1 hr"]);
    expect(evidence.retention).toBeNull();
    expect(evidence.writes).toEqual([]);
    expect(requestCacheStorage({ cacheRetention: "1h" }, "60m").reported).toEqual([]);
    expect(requestCacheStorage({ cacheRetention: "1h" }, "5m").reported.map((w) => durationLabel(w, "en"))).toEqual(["5 min"]);
    expect(requestCacheStorage(undefined, "0m, secret, 99999999999m").reported).toEqual([]);
    expect(requestCacheStorage(undefined, null).reported).toEqual([]);
  });

  test("labels only the four Codex tasks shown in the request list", () => {
    for (const [task, labelKey] of [
      ["activity_summary", "codex.activitySummary"],
      ["task_title", "codex.taskTitle"],
      ["memory_extraction", "codex.memoryExtractionTitle"],
      ["memory_consolidation", "codex.memoryConsolidationTitle"],
    ]) {
      expect(codexRequestOriginFromErrorCategory(`codex_${task}`)).toEqual({ labelKey, blocked: false });
      expect(codexRequestOriginFromErrorCategory(`codex_background_blocked_${task}`)).toEqual({ labelKey, blocked: true });
    }
    for (const category of [null, "other", "codex_wake", "codex_background_blocked_wake", "codex_memory_extraction_extra"]) {
      expect(codexRequestOriginFromErrorCategory(category)).toBeNull();
    }
  });

  test("keeps safe provider tier diagnostics without changing their meaning", () => {
    expect(normalizeObservedServiceTier("default")).toBe("default");
    expect(normalizeObservedServiceTier("standard")).toBe("standard");
    expect(normalizeObservedServiceTier("priority")).toBe("priority");
    expect(normalizeObservedServiceTier("fast")).toBe("fast");
    expect(normalizeObservedServiceTier("flex")).toBe("flex");
    expect(normalizeObservedServiceTier("ultrafast")).toBe("ultrafast");
    expect(normalizeObservedServiceTier("not a tier")).toBeNull();
    expect(normalizeObservedServiceTier(null)).toBeNull();
  });

  test("projects local timing, tier and cache fields", () => {
    const local: LocalUsage = {
      id: 1,
      createdAt: "2026-08-23T00:00:00.000Z",
      requestId: "local-request",
      attempt: 2,
      sourceId: "source-1",
      accountId: "account-1",
      requestedModel: "gpt-5.4",
      resolvedModel: "gpt-5.4",
      wireApi: "responses",
      transport: "http",
      serviceTier: "fast",
      appliedServiceTier: "priority",
      success: true,
      httpStatus: 200,
      errorCategory: "codex_activity_summary",
      latencyMs: 900,
      ttftMs: 120,
      generationMs: 600,
      inputTokens: 100,
      cachedInputTokens: 20,
      cacheWriteInputTokens: null,
      cacheWriteTtl: "45m",
      clientContextId: "client_0123456789abcdef01234567",
      reasoningTokens: 30,
      outputTokens: 40,
      totalTokens: 140,
    };
    const labels = {
      removedAccount: "Removed account",
      unknownConnection: "Unknown connection",
    };

    const [rejected] = usageRowsFromLocal([{
      ...local, success: false, httpStatus: 400, errorCategory: "adapter_continuation_mismatch", categoryRecovery: "history",
    }], { ...labels, accountLabels: new Map(), sourceLabels: new Map() });
    expect(requestRecoveryKey(rejected!)).toBe("usage.recovery.history");

    expect(usageRowsFromLocal([local], {
      ...labels,
      accountLabels: new Map([["account-1", "Primary account"]]),
      sourceLabels: new Map([["source-1", "Primary source"]]),
    })[0]).toMatchObject({
      id: 1,
      attempt: 2,
      connection: "Primary account",
      accountId: "account-1",
      candidateKind: "account",
      candidateKey: "account-1",
      appliedServiceTier: "priority",
      requestOrigin: { labelKey: "codex.activitySummary", blocked: false },
      ttft: 120,
      generationMs: 600,
      cacheWriteTtl: "45m",
      clientContextId: "client_0123456789abcdef01234567",
    });
    for (const errorCategory of ["codex_task_title", "codex_activity_summary", "codex_memory_extraction", "codex_memory_consolidation", "codex_background_blocked_task_title"]) {
      expect(usageRowsFromLocal([{ ...local, errorCategory }], {
        ...labels, accountLabels: new Map([["account-1", "Primary account"]]), sourceLabels: new Map(),
      })[0]?.connection).toBe("Primary account");
      expect(usageRowsFromLocal([{ ...local, errorCategory, accountId: null }], {
        ...labels, accountLabels: new Map(), sourceLabels: new Map([["source-1", "Primary source"]]),
      })[0]).toMatchObject({ connection: "Primary source", candidateKind: "source", candidateKey: "source-1" });
      expect(usageRowsFromLocal([{ ...local, errorCategory }], {
        ...labels, accountLabels: new Map(), sourceLabels: new Map([["source-1", "Primary source"]]),
      })[0]?.connection).toBe("Removed account");
      expect(usageRowsFromLocal([{ ...local, errorCategory, accountId: null }], {
        ...labels, accountLabels: new Map(), sourceLabels: new Map(),
      })[0]?.connection).toBe("Unknown connection");
    }
    const upstreamError = { httpStatus: 422, code: "future_constraint", errorType: "validation_error", message: "Invalid field: temperature", redacted: false, truncated: false };
    for (const success of [false, true]) {
      const localRow = usageRowsFromLocal([{ ...local, success, upstreamError }], {
        ...labels, accountLabels: new Map(), sourceLabels: new Map(),
      })[0];
      expect(localRow?.upstreamError).toEqual(success ? null : upstreamError);
    }
  });

  test("keeps the client model and routed source model separate for both hosts", () => {
    const base = {
      id: 1, requestId: "request", attempt: 1,
      requestedModel: "public-alias", resolvedModel: "vendor/model",
      wireApi: "responses" as const, transport: "http" as const, success: true, httpStatus: 200, errorCategory: null,
      latencyMs: 1, inputTokens: null, cachedInputTokens: null,
      reasoningTokens: null, outputTokens: null, totalTokens: null,
    };
    const local = usageRowsFromLocal([{ ...base, createdAt: "2026-08-23T00:00:00Z", sourceId: "source" }], {
      removedAccount: "Removed",
      unknownConnection: "Unknown", accountLabels: new Map(), sourceLabels: new Map(),
    });
    expect(local[0]).toMatchObject({ model: "vendor/model", requestedModel: "public-alias", routedModel: "vendor/model" });
  });

  test("labels deleted account history without collapsing it into an unknown account", () => {
    const labels = {
      removedAccount: "Removed account",
      unknownConnection: "Unknown connection",
    };
    const local = {
      id: 3,
      createdAt: "2026-08-23T02:00:00.000Z",
      requestId: "deleted-local",
      attempt: 1,
      sourceId: "source-1",
      accountId: "deleted-account",
      requestedModel: "gpt-5.4",
      resolvedModel: "gpt-5.4",
      wireApi: "responses",
      transport: "http" as const,
      serviceTier: "standard" as const,
      success: true,
      httpStatus: 200,
      errorCategory: null,
      latencyMs: 100,
      inputTokens: 1,
      outputTokens: 1,
      totalTokens: 2,
    } satisfies LocalUsage;

    expect(usageRowsFromLocal([local], {
      ...labels,
      accountLabels: new Map(),
      sourceLabels: new Map([["source-1", "Primary source"]]),
    })[0]?.connection).toBe("Removed account");
  });

  test("renders unavailable and partially priced API equivalents consistently", () => {
    expect(formatUsageApiEquivalent({ microUsd: 0, pricedTokens: 0, unpricedTokens: 10 }, "en-US")).toBe("—");
    expect(formatUsageApiEquivalent({ microUsd: 1_234_567, pricedTokens: 10, unpricedTokens: 2 }, "en-US")).toBe("≈$1.2346");
    expect(formatUsageApiEquivalent({ microUsd: 3_112_864_200, pricedTokens: 10, unpricedTokens: 2 }, "en-US", 2)).toBe("≈$3,112.86");
  });
});
