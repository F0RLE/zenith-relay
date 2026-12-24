import type { TFunction } from "i18next";
import type { ErrorOrigin, ToolUseDiagnostics } from "@/features/relay/api/types";
import type { MessageKey } from "@/i18n/contract";
import { formatNumber } from "@shared/formatting/numberFormatting";
import { normalizeReasoningEffort } from "@/features/relay/poolFormatting";
import { providerLimit } from "@/features/relay/providerLimits";
import type { UsageRow } from "./usageData";

export function formatTiming(ttft: number | null, duration: number, locale: string, t: TFunction) {
  const first = ttft == null ? "—" : formatDurationMs(ttft, locale, t);
  return `${first} / ${formatDurationMs(duration, locale, t)}`;
}

export { formatModelId } from "./usageModelIdentity";

export function missingRequiredToolCall(tools: ToolUseDiagnostics | null | undefined): boolean {
  return Boolean(tools && tools.forwardedToolCount > 0 && tools.toolCallCount === 0
    && tools.terminalOutput === "text" && (tools.toolChoice === "required" || tools.toolChoice === "specific"));
}

export function formatDurationMs(elapsedMs: number | null, locale: string, t: TFunction): string {
  if (elapsedMs == null || !Number.isFinite(elapsedMs)) return "—";
  if (elapsedMs >= 1000) return t("usage.durationSeconds", { value: formatNumber(elapsedMs / 1000, locale, { maximumFractionDigits: 1 }) });
  return t("usage.durationMilliseconds", { value: Math.round(elapsedMs) });
}

type RequestStatusRow = Pick<UsageRow, "success" | "requestOrigin">
  & Partial<Pick<UsageRow, "routing" | "errorCategory" | "categoryRecovery" | "httpStatus" | "upstreamError">>;

export function requestStatusKind(row: RequestStatusRow) {
  if (row.requestOrigin?.blocked) return "warning";
  if (row.success) return "success";
  if (row.errorCategory === "client_cancelled" || row.errorCategory === "client_websocket"
    || row.routing?.attemptOutcome === "client_disconnected") return "cancelled";
  if (row.routing?.attemptOutcome === "tool_discovery" && !row.errorCategory
    && row.httpStatus != null && row.httpStatus >= 200 && row.httpStatus < 300) return "pending";
  return "error";
}

export function requestStatusLabel(row: RequestStatusRow, t: TFunction): string {
  const status = requestStatusKind(row);
  if (status === "warning") return t("codex.backgroundBlocked");
  if (status === "pending") return t("usage.execution.decisions.tool_discovery");
  if (status === "cancelled") return t(row.errorCategory === "client_websocket"
    ? "usage.errorCategories.client_websocket" : "usage.errorCategories.client_cancelled");
  return status === "success" ? t("common.success") : t("common.failed");
}

export function requestStatusHint(row: RequestStatusRow, t: TFunction): string {
  const status = requestStatusKind(row);
  const label = requestStatusLabel(row, t);
  const error = status === "error" ? requestFailureTitle(row, t) : null;
  if (!row.requestOrigin) return error ?? label;
  return [
    label,
    t(row.requestOrigin.labelKey),
    error,
  ].filter(Boolean).join(" · ");
}

export function formatReasoningEffort(effort: string | null, t: TFunction): string {
  return effort ? t(`usage.reasoningEfforts.${normalizeReasoningEffort(effort)}`) : "-";
}

export function formatReasoningSummary(row: Pick<UsageRow, "requestedReasoningEffort" | "effectiveReasoningEffort">, t: TFunction): string {
  if (row.requestedReasoningEffort && row.effectiveReasoningEffort && normalizeReasoningEffort(row.requestedReasoningEffort) !== normalizeReasoningEffort(row.effectiveReasoningEffort)) {
    return t("usage.reasoningEffortChanged", { requested: formatReasoningEffort(row.requestedReasoningEffort, t), effective: formatReasoningEffort(row.effectiveReasoningEffort, t) });
  }
  return formatReasoningEffort(row.effectiveReasoningEffort ?? row.requestedReasoningEffort, t);
}

export function formatServiceTier(row: Pick<UsageRow, "serviceTier" | "appliedServiceTier">, t: TFunction, fallback = "—") {
  return row.serviceTier ? t(`pool.serviceTiers.${row.serviceTier}`) : fallback;
}

export function differentAppliedTier(row: Pick<UsageRow, "serviceTier" | "appliedServiceTier">, t: TFunction): string | null {
  const tier = row.appliedServiceTier;
  const display = tier === "default" ? "standard" : tier === "priority" ? "fast" : tier;
  if (!display || display === (row.serviceTier ?? "standard")) return null;
  if (display === "flex") return "Flex";
  return display === "standard" || display === "fast" || display === "ultrafast" ? t(`pool.serviceTiers.${display}`) : tier;
}

export function formatWireApi(wireApi: string | null, t: TFunction): string {
  if (wireApi === "responses") return t("usage.protocols.responses");
  if (wireApi === "messages") return t("usage.protocols.messages");
  if (wireApi === "chat_completions") return t("usage.protocols.chatCompletions");
  if (wireApi === "gemini") return t("usage.protocols.gemini");
  if (wireApi === "gemini_interactions") return t("usage.protocols.gemini_interactions");
  return wireApi ?? "—";
}

export function formatTransport(transportKind: string | null | undefined, t: TFunction): string {
  if (transportKind === "websocket") return t("usage.transports.websocket");
  if (transportKind === "http") return t("usage.transports.http");
  return transportKind ?? "—";
}

export function formatErrorCategory(category: string | null, t: TFunction): string {
  const fallback = t("usage.unknownFailure");
  if (!category || !/^[a-z][a-z0-9_]*$/.test(category)) return fallback;
  return t(`usage.errorCategories.${category}`, { defaultValue: fallback });
}

// Only a confirmed connection failure distinguishes a pre-send timeout from a lost reply.
function connectionTimedOut(row: RequestStatusRow) {
  return row.errorCategory === "upstream_transport_timeout"
    && row.routing?.transport?.failureKind === "connection"
    && row.routing.attemptOutcome !== "execution_uncertain";
}

export function requestFailureTitle(row: RequestStatusRow, t: TFunction): string {
  const failure = row.upstreamError?.websocketStreamFailure;
  const detail = row.upstreamError?.websocketStreamDetail;
  if (failure) {
    if (failure === "close_before_terminal" && detail === "close_restart") return t("usage.socketFailure.close_restart");
    if (failure === "close_before_terminal" && detail === "close_try_later") return t("usage.socketFailure.close_try_later");
    if (failure === "read_failed" && detail === "read_timeout") return t("usage.socketFailure.read_timeout");
    if (failure === "read_failed" && detail === "read_reset") return t("usage.socketFailure.read_reset");
    return t(`usage.socketFailure.${failure}`, { defaultValue: t("usage.errorCategories.upstream_stream") });
  }
  if (connectionTimedOut(row)) return t("accounts.errors.connectionTimeout");
  return formatErrorCategory(row.errorCategory ?? null, t);
}

/** A failed response is not proof that the provider did not execute the request. */
export function requestRecoveryKey(row: RequestStatusRow) {
  const status = requestStatusKind(row);
  if (status === "cancelled") return "usage.execution.stops.client_disconnected";
  if (status !== "error") return null;
  if (row.routing?.attemptOutcome === "execution_uncertain") return "usage.execution.stops.execution_uncertain";
  if (row.upstreamError?.websocketStreamFailure) return "usage.recovery.partial";
  const action = row.categoryRecovery;
  if (action === "connection" || connectionTimedOut(row)) return "sources.recovery.connection";
  if (action === "cancelled") return "usage.execution.stops.client_disconnected";
  if (action) return `usage.recovery.${action}` satisfies MessageKey;
  return providerLimit(row.errorCategory)?.hint ?? "usage.recovery.unknown";
}

export function isTransportDiagnostic(error: UsageRow["upstreamError"]) {
  return error?.errorType === "relay_stream_transport" && error.code === "upstream_stream";
}

export function formatErrorOrigin(origin: ErrorOrigin | null, t: TFunction): string {
  return origin ? t(`usage.errorOrigins.${origin}`) : t("common.unknown");
}

export function prefixErrorOrigin(origin: ErrorOrigin | null | undefined, message: string): string {
  if (!origin) return message;
  const label = origin === "account" ? "Account" : origin === "provider" ? "Provider" : "Relay";
  const unprefixed = message.replace(/^(?:Account|Provider|Relay):\s*/i, "");
  return `${label}: ${unprefixed}`;
}
