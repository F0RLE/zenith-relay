import type { TFunction } from "i18next";
import { formatMicroUsd } from "@shared/formatting/currencyFormatting";
import { formatDetailedRemainingTime } from "@shared/quota/quotaFormatting";
import type { CandidateRuntimeSnapshot } from "./api/types";

export function candidateRetryHint(
  candidate: CandidateRuntimeSnapshot | undefined,
  modelRetries: Readonly<NonNullable<CandidateRuntimeSnapshot["modelRetries"]>>,
  nowMs: number,
  t: TFunction,
) {
  if (candidate?.linkedQuotaWait) return undefined;
  const allModels = candidate?.allModelsHaveRetry
    && modelRetries.length > 0 && modelRetries.length === candidate.modelRetries?.length;
  if (candidate?.balanceWait) {
    return modelRetries.length > 0
      ? t("pool.paymentRequiredHint", { models: allModels ? t("pool.allModels") : modelRetries.map(({ model }) => model).join(", ") })
      : t("pool.checkSourceBilling");
  }
  if (candidate?.halfOpen) return t("pool.recoveryProbe");
  const first = modelRetries[0];
  if (first) {
    const differentDeadlines = allModels && modelRetries.at(-1)?.retryAtMs !== first.retryAtMs;
    return t(differentDeadlines ? "pool.firstModelRetryAt" : "pool.modelRetryAt", {
      models: allModels ? t("pool.allModels") : modelRetries.map(({ model }) => model).join(", "),
      time: formatDetailedRemainingTime(first.retryAtMs, nowMs, t),
    });
  }
  const retryAtMs = candidate?.nextRetryAtMs;
  return retryAtMs != null && retryAtMs > nowMs
    ? t("pool.retryAt", { time: formatDetailedRemainingTime(retryAtMs, nowMs, t) })
    : undefined;
}

export function formatApiEquivalent(microUsd: number, locale: string) {
  return `≈${formatMicroUsd(microUsd, locale, {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  })}`;
}

export function formatReasoningEffort(effort: string) {
  const normalized = normalizeReasoningEffort(effort);
  return normalized === "xhigh" ? "Very high" : normalized.replace(/[_-]+/g, " ").replace(/\b\w/g, (letter) => letter.toUpperCase());
}

const reasoningOrder = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

export function sortReasoningEfforts(levels: string[]) {
  const remaining = new Set(levels.map(normalizeReasoningEffort).filter(Boolean));
  // Keep unrecognized provider controls in discovery order after the known modes.
  return [...reasoningOrder.filter(level => remaining.delete(level)), ...remaining];
}

export function normalizeReasoningEffort(effortText: string) {
  const normalized = effortText.trim().toLowerCase();
  switch (normalized.replace(/[- ]/g, "_")) {
    case "x_high":
    case "very_high":
    case "extra_high":
    case "veryhigh":
    case "extrahigh": return "xhigh";
    default: return normalized;
  }
}
