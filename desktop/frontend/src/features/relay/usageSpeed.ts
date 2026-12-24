import { formatNumber } from "@shared/formatting/numberFormatting";
import { tokensPerSecond } from "@shared/usage/usageMath";
import type { UsageTotals } from "./api/types";
import type { UsageRow } from "./pages/usage/usageData";

type SpeedRow = Pick<UsageRow, "success" | "imageUsage" | "outputTokens" | "duration">;

/** Match the report's eligible samples, using the duration of this physical send. */
export function requestSpeed({ success, imageUsage, outputTokens, duration }: SpeedRow) {
  if (!success || imageUsage || outputTokens == null || outputTokens <= 0 || outputTokens > duration) return null;
  return tokensPerSecond(outputTokens, duration);
}

/** Use paired logical totals, never the mean of row speeds or all billed tokens. */
export function averageSpeed({ speedOutputTokens, speedDurationMs }: Pick<UsageTotals, "speedOutputTokens" | "speedDurationMs">) {
  return speedOutputTokens > 0 ? tokensPerSecond(speedOutputTokens, speedDurationMs) : null;
}

export function outputSpeed({ generationOutputTokens, generationMs }: Pick<UsageTotals, "generationOutputTokens" | "generationMs">) {
  return generationOutputTokens > 0 ? tokensPerSecond(generationOutputTokens, generationMs) : null;
}

export function formatTokenSpeed(tokensPerSecond: number | null | undefined, locale: string, unit: string) {
  return tokensPerSecond == null ? "-" : `${formatNumber(tokensPerSecond, locale, { maximumFractionDigits: 1 })} ${unit}`;
}
