import type { UsageTotals } from "./api/types";
import { getNumberFormatter } from "../../../../../shared/frontend/numberFormatting";

const ZERO_USAGE_COUNTERS = {
  requests: 0,
  successfulRequests: 0,
  latencyMs: 0,
  ttftMs: 0,
  ttftSamples: 0,
  generationMs: 0,
  generationSamples: 0,
  generationOutputTokens: 0,
  inputTokens: 0,
  cachedInputTokens: 0,
  cachedInputSamples: 0,
  cacheRateInputTokens: 0,
  cacheRateCachedInputTokens: 0,
  cacheWriteInputTokens: 0,
  cacheWriteInputSamples: 0,
  reasoningTokens: 0,
  outputTokens: 0,
  totalTokens: 0,
  speedOutputTokens: 0,
  speedDurationMs: 0,
} satisfies Omit<Required<UsageTotals>, "apiEquivalent">;
const ZERO_API_EQUIVALENT = { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 } satisfies UsageTotals["apiEquivalent"];
const usageCounterKeys = Object.keys(ZERO_USAGE_COUNTERS);
const equivalentCounterKeys = Object.keys(ZERO_API_EQUIVALENT);
const optionalCounters = new Set(["cacheWriteInputTokens", "cacheWriteInputSamples", "cacheRateInputTokens", "cacheRateCachedInputTokens"]);

export function emptyUsageTotals(): UsageTotals {
  return { ...ZERO_USAGE_COUNTERS, apiEquivalent: { ...ZERO_API_EQUIVALENT } };
}

function isCounter(value: unknown): boolean {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

export function isUsageTotals(value: unknown): value is UsageTotals {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const counters = value as Record<string, unknown>;
  const equivalent = counters["apiEquivalent"];
  if (!equivalent || typeof equivalent !== "object" || Array.isArray(equivalent)) return false;
  const equivalentCounters = equivalent as Record<string, unknown>;
  return usageCounterKeys.every((key) => isCounter(counters[key]) || (counters[key] === undefined && optionalCounters.has(key)))
    && equivalentCounterKeys.every((key) => isCounter(equivalentCounters[key]));
}

/** Token-weighted rate for valid paired cache measurements, excluding unknowns. */
export function cacheHitRate(totals: UsageTotals): number | null {
  return measuredCacheHitRate(totals.cacheRateInputTokens ?? null, totals.cacheRateCachedInputTokens ?? null);
}

export function measuredCacheHitRate(input: number | null, cached: number | null): number | null {
  if (input == null || cached == null || !Number.isFinite(input) || !Number.isFinite(cached)
    || input <= 0 || cached < 0 || cached > input) return null;
  return cached / input * 100;
}

export function formatCompactNumber(numericValue: number, locale: string) {
  const notation = Math.abs(numericValue) >= 1_000 ? "compact" : "standard";
  return getNumberFormatter(locale, {
    notation,
    maximumFractionDigits: 1,
  }).format(numericValue);
}

export function formatFullNumber(numericValue: number, locale: string) {
  return getNumberFormatter(locale, { maximumFractionDigits: 0 }).format(numericValue);
}
