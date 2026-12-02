import { describe, expect, test } from "bun:test";
import type { TFunction } from "i18next";
import { formatAccountValueMicroUsd } from "../../../shared/frontend/accountEconomics";
import type { CandidateRuntimeSnapshot } from "../src/features/relay/api/types";
import { candidateRetryHint, formatApiEquivalent, normalizeReasoningEffort, sortReasoningEfforts } from "../src/features/relay/poolFormatting";
import { upcomingModelRetries } from "../src/features/relay/routingOrder";

test("retry text prefers a probe, then the earliest active model retry, then a general retry", () => {
  const candidate: CandidateRuntimeSnapshot = {
    candidateId: "synthetic", kind: "oauth_account", available: false, inFlight: 0,
    lastUsedAtMs: null, nextRetryAtMs: 6000, halfOpen: true, dispatches: 0,
    modelRetries: [{ model: "later", retryAtMs: 4000 }, { model: "expired", retryAtMs: 1000 }, { model: "first", retryAtMs: 3000 }],
  };
  const t = ((key: string, values: { models?: string; time?: string; count?: number } = {}) =>
    [key, values.models, values.time, values.count].filter((value) => value != null).join(" ")) as TFunction;
  const hintAt = (nowMs: number) => candidateRetryHint(candidate, upcomingModelRetries(candidate, nowMs), nowMs, t);
  expect(hintAt(1000)).toBe("pool.recoveryProbe");
  candidate.halfOpen = false;
  expect(hintAt(1000)).toBe("pool.modelRetryAt first, later timeShort.seconds 2");
  expect(hintAt(4000)).toBe("pool.retryAt timeShort.seconds 2");
  expect(hintAt(6000)).toBeUndefined();
});

describe("pool currency formatting", () => {
  test("formats account value with optional approximation marker", () => {
    expect(formatAccountValueMicroUsd(1_234_567, "en-US")).toBe("$1.23");
    expect(formatAccountValueMicroUsd(1_234_567, "en-US", true)).toBe("≈$1.23");
    expect(formatAccountValueMicroUsd(12_000, "en-US")).toBe("$0.01");
  });

  test("keeps API-equivalent source values compact enough for pool cards", () => {
    expect(formatApiEquivalent(1_234_567, "en-US")).toBe("≈$1.23");
    expect(formatApiEquivalent(12_000, "en-US")).toBe("≈$0.01");
    expect(formatApiEquivalent(2_000_000, "en-US")).toBe("≈$2.00");
    expect(formatApiEquivalent(3_682_678_150, "en-US")).toBe("≈$3,682.68");
  });
});

describe("reasoning effort identities", () => {
  test("deduplicates very-high aliases without changing other provider modes", () => {
    expect(sortReasoningEfforts(["max", "extra-high", "high", "VERY_HIGH", "xhigh", "VeryHigh", "ExtraHigh", "low", "vendor-mode"])).toEqual([
      "low", "high", "xhigh", "max", "vendor-mode",
    ]);
    expect(normalizeReasoningEffort(" X-HIGH ")).toBe("xhigh");
    expect(normalizeReasoningEffort("Vendor-Mode")).toBe("vendor-mode");
  });
});
