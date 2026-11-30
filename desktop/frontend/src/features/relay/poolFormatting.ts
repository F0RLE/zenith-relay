import type { TFunction } from "i18next";
import { formatMicroUsd } from "../../../../../shared/frontend/currencyFormatting";
import { formatDetailedRemainingTime } from "../../../../../shared/frontend/quotaFormatting";
import type { CandidateRuntimeSnapshot } from "./api/types";

export function candidateRetryHint(
  candidate: CandidateRuntimeSnapshot | undefined,
  modelRetries: Readonly<NonNullable<CandidateRuntimeSnapshot["modelRetries"]>>,
  nowMs: number,
  t: TFunction,
) {
  if (candidate?.halfOpen) return t("pool.recoveryProbe");
  const first = modelRetries[0];
  if (first) return t("pool.modelRetryAt", {
    models: modelRetries.map(({ model }) => model).join(", "),
    time: formatDetailedRemainingTime(first.retryAtMs, nowMs, t),
  });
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

export function sortReasoningEfforts(levels: string[]) {
  const rank = (level: string) => {
    switch (level.replace(/-/g, "_")) {
      case "none": return 0;
      case "minimal": return 1;
      case "low": return 2;
      case "medium": return 3;
      case "high": return 4;
      case "xhigh": return 5;
      case "max": return 6;
      case "ultra": return 7;
      default: return 8;
    }
  };
  return levels
    .map((level, index) => ({ level: normalizeReasoningEffort(level), index }))
    .filter(({ level }) => Boolean(level))
    .filter(({ level }, index, values) => values.findIndex((candidate) => candidate.level === level) === index)
    .sort((left, right) => rank(left.level) - rank(right.level) || left.index - right.index)
    .map(({ level }) => level);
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
