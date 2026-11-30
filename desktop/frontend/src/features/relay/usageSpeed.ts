import { formatNumber } from "../../../../../shared/frontend/numberFormatting";
import { measuredGenerationOutputTokens, tokensPerSecond } from "../../../../../shared/frontend/usageMath";

export type TokenSpeedSample = {
  success: boolean;
  outputTokens: number | null;
  reasoningTokens?: number | null;
  durationMs: number | null;
};

/** Throughput already aggregated from observed output and duration. */
export function observedTokensPerSecond(outputTokens: number, durationMs: number): number | null {
  return outputTokens > 0 ? tokensPerSecond(outputTokens, durationMs) : null;
}

export function tokenSpeed(sample: TokenSpeedSample) {
  if (!sample.success) return null;
  const reasoning = Math.max(0, sample.reasoningTokens ?? 0);
  const measured = measuredGenerationOutputTokens(sample.outputTokens, reasoning, sample.durationMs);
  return tokensPerSecond(measured, sample.durationMs);
}

export function formatTokenSpeed(tokensPerSecond: number | null | undefined, locale: string, unit: string) {
  return tokensPerSecond == null ? "-" : `${formatNumber(tokensPerSecond, locale, { maximumFractionDigits: 1 })} ${unit}`;
}
