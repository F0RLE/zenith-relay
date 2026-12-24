import { cacheHitRatio, tokensPerSecond } from "@shared/usage/usageMath";
import { record } from "../control";
import { maxI64, parseUnsignedDecimal } from "../wireDecimal";

const maxRequestTokenTotal = 2n * maxI64;

export function parseRequestTokenTotal(value: unknown) {
  return parseUnsignedDecimal(value, 20, maxRequestTokenTotal);
}

export function readGenerationSpeed(value: unknown, elapsed: number | null, fail: () => never) {
  if (value == null) return null;
  return elapsed !== null && elapsed >= 1 && typeof value === "number"
    && Number.isFinite(value) && value > 0 && value <= 1000 ? value : fail();
}

export const activityFields = [
  "input_tokens", "output_tokens", "cache_read_tokens", "cache_input_tokens", "cache_write_tokens",
  "speed_samples", "generated_tokens", "generation_ms", "elapsed_ms", "first_token_samples", "first_token_ms",
] as const;
type ActivityField = typeof activityFields[number];
export type OverviewActivity = Record<ActivityField, bigint | null> & {
  speed_samples: bigint; first_token_samples: bigint;
};

export function activityRates(activity: OverviewActivity | null) {
  const generated = activity?.generated_tokens ?? null;
  return {
    cacheRate: cacheHitRatio(activity?.cache_input_tokens ?? null, activity?.cache_read_tokens ?? null),
    generationSpeed: tokensPerSecond(generated, activity?.generation_ms ?? null),
    speedIncludingWait: tokensPerSecond(
      activity && generated !== null ? generated + activity.speed_samples : null, activity?.elapsed_ms ?? null),
  };
}

export interface UsageMetrics<Count extends number | bigint = number | bigint> {
  requests: Count;
  samples: Count;
  partial: Count;
  unsettled: Count;
  tokens: bigint | null;
  spend: bigint;
  activity: OverviewActivity | null;
}

function readActivity(value: unknown, requests: bigint, samples: bigint, tokens: bigint | null,
  amount: (value: unknown) => bigint, fail: () => never): OverviewActivity | null {
  if (value === undefined) return null;
  if (!record(value)) return fail();
  const v = (key: ActivityField) => value[key] === null ? null : amount(value[key]);
  const input = v("input_tokens"), output = v("output_tokens"), read = v("cache_read_tokens");
  const cacheInput = v("cache_input_tokens"), write = v("cache_write_tokens");
  const speed = amount(value.speed_samples), first = amount(value.first_token_samples);
  const generated = v("generated_tokens"), generation = v("generation_ms"), elapsed = v("elapsed_ms"), firstMs = v("first_token_ms");
  if ((input === null) !== (!samples) || (output === null) !== (!samples)
    || (input !== null && output !== null && input + output !== tokens)
    || (read === null) !== (cacheInput === null) || (cacheInput !== null && read! > cacheInput)
    || (!requests && (cacheInput !== null || write !== null)) || speed > requests || first > speed
    || (!speed && (generated !== null || generation !== null || elapsed !== null))
    || (speed > 0n && (generated === null || generation === null || elapsed === null
      || generated < speed || generation < generated || elapsed < generation))
    || (firstMs === null) !== (!first) || (firstMs !== null && firstMs > elapsed! - generation!)) return fail();
  return { input_tokens: input, output_tokens: output, cache_read_tokens: read, cache_input_tokens: cacheInput,
    cache_write_tokens: write, speed_samples: speed, generated_tokens: generated, generation_ms: generation, elapsed_ms: elapsed,
    first_token_samples: first, first_token_ms: firstMs };
}

export function readUsageMetrics<Count extends number | bigint>(
  value: unknown, readCount: (value: unknown) => Count, readAmount: (value: unknown) => bigint, fail: () => never,
): UsageMetrics<Count> {
  if (!record(value)) return fail();
  const requests = readCount(value.requests);
  const samples = readCount(value.token_samples);
  const partial = readCount(value.partial_tokens);
  const unsettled = readCount(value.unsettled);
  const tokens = value.total_tokens === null ? null : readAmount(value.total_tokens);
  const spend = readAmount(value.spend_micro_usd);
  if (samples > requests || partial > requests || unsettled > requests
    || (tokens === null) !== (!!requests && !samples)
    || (!requests && (tokens !== 0n || spend !== 0n))) return fail();
  return { requests, samples, partial, unsettled, tokens, spend,
    activity: readActivity(value.activity, BigInt(requests), BigInt(samples), tokens, readAmount, fail) };
}

const summedFields = ["requests", "samples", "partial", "unsettled", "spend", "tokens"] as const;

export function usageBucketsMatchTotals(buckets: readonly UsageMetrics[], totals: UsageMetrics): boolean {
  const sums = { requests: 0n, samples: 0n, partial: 0n, unsettled: 0n, spend: 0n, tokens: 0n };
  for (const bucket of buckets) {
    for (const field of summedFields) sums[field] += BigInt(bucket[field] ?? 0);
  }
  if (!summedFields.every(field => sums[field] === BigInt(totals[field] ?? 0))) return false;
  if (!totals.activity) return buckets.every(bucket => !bucket.activity);
  if (buckets.some(bucket => !bucket.activity && bucket.requests)) return false;
  const activity = totals.activity;
  return activityFields.every(field => {
    let sum: bigint | null = field === "speed_samples" || field === "first_token_samples" ? 0n : null;
    for (const bucket of buckets) {
      const n = bucket.activity?.[field];
      if (n != null) sum = (sum ?? 0n) + n;
    }
    return sum === activity[field];
  });
}
