import { describe, expect, test } from "bun:test";
import { requestTokenCounts, uncachedInputTokens } from "@shared/usage/usageMath";

describe("request token presentation", () => {
  test("cache and reasoning are not counted twice", () => {
    const tokens = { input: 2420, output: 435, cacheRead: 1064, cacheWrite: 84, reasoning: 65 };
    expect(requestTokenCounts(tokens).total).toBe(2855);
    expect(requestTokenCounts(tokens)).toMatchObject({ input: 1272, cacheRead: 1064, cacheWrite: 84, output: 435 });
    expect(requestTokenCounts(tokens).visible).toBe(370);
  });

  test("large receipts stay exact and missing or inconsistent components stay unknown", () => {
    expect(uncachedInputTokens(9_007_199_254_740_999n, 3n, 1n)).toBe(9_007_199_254_740_995n);
    expect(uncachedInputTokens(100n, 60n, 41n)).toBeNull();
    expect(uncachedInputTokens(0n, 0n, 0n)).toBe(0n);
    expect(uncachedInputTokens(0n, null, 0n)).toBeNull();
    const tokens = { input: 100, output: 10, cacheRead: 10, cacheWrite: 15, reasoning: null };
    expect(requestTokenCounts(tokens)).toMatchObject({ input: 75, total: 110, visible: null });
    expect(requestTokenCounts({ ...tokens, reasoning: 11 }).visible).toBeNull();
  });

  test("unknown counters are not zero or an invented uncached count", () => {
    const tokens = { input: 2420, output: null, cacheRead: null, cacheWrite: 84, reasoning: null };
    expect(requestTokenCounts(tokens).total).toBeNull();
    expect(requestTokenCounts(tokens).input).toBeNull();
  });

  test("keeps measured zero but omits regular input when cache counters disagree", () => {
    const tokens = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0 };
    expect(requestTokenCounts(tokens).total).toBe(0);
    expect(requestTokenCounts(tokens).input).toBe(0);
    expect(requestTokenCounts({ ...tokens, input: 10, cacheRead: 8, cacheWrite: 3 }).input).toBeNull();
  });
});
