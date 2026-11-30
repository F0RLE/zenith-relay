import { describe, expect, test } from "bun:test";
import type { LocalUsagePage } from "../src/features/relay/api/types";
import {
  analyticsFromReport,
  chartWindows,
  DAY_MS,
  fillBuckets,
  HOUR_MS,
  lineSegments,
} from "../src/features/relay/pages/overview/overviewAnalyticsModel";
import { sourceHost, sourcePort } from "../src/features/relay/sourceUrl";
import { cacheHitRate, emptyUsageTotals, measuredCacheHitRate } from "../src/features/relay/usageTotals";

describe("overview analytics model", () => {
  test("renders cache rates from native paired counters rather than all input or the request count", () => {
    const totals = { ...emptyUsageTotals(), inputTokens: 500, cachedInputTokens: 250,
      cacheRateInputTokens: 400, cacheRateCachedInputTokens: 250 };
    expect(cacheHitRate({ ...totals, requests: 1 })).toBe(62.5);
    expect(cacheHitRate({ ...totals, requests: 5 })).toBe(62.5);
    expect(cacheHitRate({ ...totals, cacheRateCachedInputTokens: 0 })).toBe(0);
    expect(cacheHitRate(emptyUsageTotals())).toBeNull();
    const { cacheRateInputTokens: _, cacheRateCachedInputTokens: __, ...legacy } = totals;
    expect(cacheHitRate(legacy)).toBeNull();
  });

  test("keeps invalid or unpaired cache measurements unknown", () => {
    for (const [input, cached] of [[null, 25], [0, 0], [100, null], [100, -1], [100, 101], [NaN, 25], [100, Infinity]] as const) {
      expect(measuredCacheHitRate(input, cached)).toBeNull();
    }
  });

  test("creates stable local-time windows for each range", () => {
    const now = new Date(2026, 7, 28, 12, 30);
    const today = chartWindows("today", "en-US", now);
    const week = chartWindows("week", "en-US", now);
    const month = chartWindows("month", "en-US", now);

    expect(today).toHaveLength(24);
    expect(today[0].startMs).toBe(new Date(2026, 7, 27, 13).getTime());
    expect(today[23].startMs).toBe(new Date(2026, 7, 28, 12).getTime());
    expect(today[23].endMs - today[0].startMs + 1).toBe(24 * HOUR_MS);
    expect(week).toHaveLength(7);
    expect(week[1].startMs - week[0].startMs).toBe(DAY_MS);
    expect(month).toHaveLength(30);
  });

  test("preserves native period totals and sparse buckets without sends", () => {
    const windows = chartWindows("week", "en-US", new Date(2026, 7, 28, 12));
    const totals = { ...emptyUsageTotals(), requests: 12, totalTokens: 251 };
    const buckets = [{ startMs: windows[2]!.startMs, totals }];
    const native: LocalUsagePage = {
      events: [], page: 1, pageSize: 1, total: 12, totalPages: 12, totals, buckets, models: [], poolMembers: [],
    };
    const result = analyticsFromReport(native);
    expect(result?.totals).toBe(totals);
    expect(result?.buckets).toBe(buckets);
    const filled = fillBuckets(windows, result!.buckets);
    expect(filled).toHaveLength(7);
    expect(filled[2]).toBe(totals);
    expect(filled[0]?.requests).toBe(0);
  });

  test("distinguishes a known empty report from a missing projection", () => {
    const native: LocalUsagePage = {
      events: [], page: 1, pageSize: 1, total: 0, totalPages: 0,
      totals: emptyUsageTotals(), buckets: [], models: [], poolMembers: [],
    };
    const { buckets, ...missingBuckets } = native;
    expect(analyticsFromReport(native)?.buckets).toBe(buckets);
    expect(analyticsFromReport(missingBuckets)).toBeNull();
    expect(analyticsFromReport({ ...native, hasMore: false })).toBeNull();
    expect(analyticsFromReport({ ...native, totals: { ...native.totals, requests: NaN } })).toBeNull();
  });

  test("breaks chart paths at missing measurements", () => {
    expect(lineSegments([1, 2, null, 3], 3)).toEqual([
      "M12.50 66.67 L37.50 33.33",
      "M87.50 0.00",
    ]);
  });

  test("connects sparse observations without moving or filling their buckets", () => {
    expect(lineSegments([null, 1, 2, null, 0, null, 3, null], 3, true)).toEqual([
      "M18.75 66.67 L31.25 33.33 L56.25 100.00 L81.25 0.00",
    ]);
    expect(lineSegments([null, null], 1, true)).toEqual([]);
  });

  test("uses a readable source host without rejecting manual addresses", () => {
    expect(sourceHost("https://api.example.test/v1")).toBe("api.example.test");
    expect(sourceHost("manual source")).toBe("manual source");
  });

  test("reads an explicit port without rejecting a malformed address", () => {
    expect(sourcePort("http://127.0.0.1:4317/v1")).toBe("4317");
    expect(sourcePort("partial gateway address")).toBe("");
  });
});
