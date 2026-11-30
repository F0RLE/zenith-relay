import { measuredGenerationOutputTokens } from "../../../../shared/frontend/usageMath";
import type { OverviewActivity, UsageMetrics } from "../api/usageMetrics";
import { tokenTotal, type RequestRecord } from "../features/usage/model";

export function previewUsageMetrics(rows: readonly RequestRecord[]): UsageMetrics<number> & { activity: OverviewActivity } {
  const activity: OverviewActivity = {
    input_tokens: null, output_tokens: null, cache_read_tokens: null, cache_input_tokens: null, cache_write_tokens: null,
    speed_samples: 0n, generated_tokens: null, generation_ms: null, elapsed_ms: null,
    first_token_samples: 0n, first_token_ms: null,
  };
  const add = (key: keyof OverviewActivity, value: number) => { activity[key] = (activity[key] ?? 0n) + BigInt(value); };
  let tokens: bigint | null = rows.length ? null : 0n;
  let samples = 0, partial = 0, unsettled = 0, spend = 0n;
  for (const row of rows) {
    const { input, output, cacheRead, cacheWrite, reasoning } = row.tokens;
    const total = tokenTotal(row.tokens);
    if (total !== null) {
      tokens = (tokens ?? 0n) + BigInt(total);
      samples++;
      add("input_tokens", input!);
      add("output_tokens", output!);
      if (row.execution === "failed") partial++;
    }
    if (input !== null && cacheRead !== null) {
      add("cache_input_tokens", input);
      add("cache_read_tokens", cacheRead);
    }
    if (cacheWrite !== null) add("cache_write_tokens", cacheWrite);
    if (row.billing.postedMicroUsd === null) unsettled++;
    else spend += row.billing.postedMicroUsd;
    const { generationMs, totalMs, firstTokenMs } = row.timing;
    if (row.execution !== "completed" || reasoning === null || generationMs === null
      || totalMs === null || totalMs < generationMs) continue;
    const visible = measuredGenerationOutputTokens(output, reasoning, generationMs);
    if (visible === null) continue;
    activity.speed_samples++;
    add("generated_tokens", visible);
    add("generation_ms", generationMs);
    add("elapsed_ms", totalMs);
    if (firstTokenMs !== null && firstTokenMs <= totalMs - generationMs) {
      activity.first_token_samples++;
      add("first_token_ms", firstTokenMs);
    }
  }
  return { requests: rows.length, samples, partial, unsettled, tokens, spend, activity };
}
