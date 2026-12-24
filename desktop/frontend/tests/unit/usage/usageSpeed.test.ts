import { describe, expect, test } from "bun:test";
import { cacheHitRatio, tokensPerSecond } from "@shared/usage/usageMath";
import { averageSpeed, formatTokenSpeed, outputSpeed, requestSpeed } from "@/features/relay/usageSpeed";
import { measuredCacheHitRate } from "@/features/relay/usageTotals";

describe("usage token speed", () => {
  const row = { success: true, outputTokens: 100, reasoningTokens: 19, duration: 3_000 };

  test("counts reasoning once over the whole send, including wait and first token", () => {
    expect(formatTokenSpeed(requestSpeed(row), "en", "tok/s")).toBe("33.3 tok/s");
    expect(requestSpeed({ ...row, outputTokens: 1, duration: 800 })).toBe(1.25);
  });

  test("no rate for errors, images, missing counters or invalid timing", () => {
    for (const override of [{ success: false }, { imageUsage: { generatedImages: 1 } }, { outputTokens: null },
      { outputTokens: 0 }, { duration: 0 }, { duration: Number.NaN }]) {
      expect(requestSpeed({ ...row, ...override })).toBeNull();
    }
    expect(requestSpeed({ ...row, duration: 100 })).toBe(1_000);
    expect(requestSpeed({ ...row, duration: 99 })).toBeNull();
  });

  test("a late burst of output cannot inflate the full request speed", () => {
    const buffered = { ...row, duration: 111_661, outputTokens: 5_201, ttft: 111_361, generationMs: 300 };
    expect(formatTokenSpeed(requestSpeed(buffered), "ru", "ток/с")).toBe("46,6 ток/с");
  });

  test("summary and chart use each metric's own paired sums, not the mean of individual rates", () => {
    const totals = { speedOutputTokens: 100 + 500, speedDurationMs: 1_000 + 9_000,
      generationOutputTokens: 80, generationMs: 1_600, outputTokens: 999 };
    expect(averageSpeed(totals)).toBe(60);
    expect(outputSpeed(totals)).toBe(50);
    expect(averageSpeed({ ...totals, speedOutputTokens: 0 })).toBeNull();
    expect(outputSpeed({ ...totals, generationMs: 0 })).toBeNull();
  });

  test("aggregated bigint counters keep the same throughput formula", () => {
    expect(tokensPerSecond(2_000_000_000_000_000n, 5_000_000_000_000_000n)).toBe(400);
    expect(tokensPerSecond(null, 500n)).toBeNull();
    expect(tokensPerSecond(100n, 0n)).toBeNull();
    expect(tokensPerSecond(100, Number.NaN)).toBeNull();
  });

  test("paired cache counters keep real zeroes and reject missing or impossible readings", () => {
    expect(cacheHitRatio(200n, 50n)).toBe(0.25);
    expect(measuredCacheHitRate(200, 50)).toBe(25);
    expect(cacheHitRatio(200n, 0n)).toBe(0);
    expect(cacheHitRatio(0n, 0n)).toBeNull();
    expect(cacheHitRatio(200n, null)).toBeNull();
    expect(cacheHitRatio(9_007_199_254_740_992n, 9_007_199_254_740_993n)).toBeNull();
    expect(measuredCacheHitRate(200, Number.NaN)).toBeNull();
  });
});
