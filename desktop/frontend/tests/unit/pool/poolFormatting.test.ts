import { describe, expect, test } from "bun:test";
import type { TFunction } from "i18next";
import { formatAccountValueMicroUsd } from "@shared/accounts/accountEconomics";
import type { CandidateRuntimeSnapshot } from "@/features/relay/api/types";
import { candidateRetryHint, formatApiEquivalent, normalizeReasoningEffort, sortReasoningEfforts } from "@/features/relay/poolFormatting";
import { upcomingModelRetries } from "@/features/relay/routingOrder";

const t = ((key: string, values: { models?: string; time?: string; count?: number } = {}) =>
  [key, values.models, values.time, values.count].filter((value) => value != null).join(" ")) as TFunction;

test("retry text prefers a probe, then the earliest active model retry, then a general retry", () => {
  const candidate: CandidateRuntimeSnapshot = {
    candidateId: "synthetic", memberKey: "account:synthetic", kind: "oauth_account", available: false, inFlight: 0,
    lastUsedAtMs: null, nextRetryAtMs: 6000, halfOpen: true, dispatches: 0,
    modelRetries: [{ model: "later", retryAtMs: 4000 }, { model: "expired", retryAtMs: 1000 }, { model: "first", retryAtMs: 3000 }],
  };
  const hintAt = (nowMs: number) => candidateRetryHint(candidate, upcomingModelRetries(candidate, nowMs), nowMs, t);
  expect(hintAt(1000)).toBe("pool.recoveryProbe");
  candidate.halfOpen = false;
  expect(hintAt(1000)).toBe("pool.modelRetryAt first, later timeShort.seconds 2");
  expect(hintAt(4000)).toBe("pool.retryAt timeShort.seconds 2");
  expect(hintAt(6000)).toBeUndefined();
  candidate.linkedQuotaWait = true;
  expect(hintAt(1000)).toBeUndefined();
  expect(hintAt(4000)).toBeUndefined();
});

test.each(["oauth_account", "api_source"] as const)("%s all models requires full retry coverage and no expired model timers", (kind) => {
  const candidate: CandidateRuntimeSnapshot = {
    candidateId: "synthetic", memberKey: "synthetic", kind, available: false, inFlight: 0,
    lastUsedAtMs: null, nextRetryAtMs: 4000, halfOpen: false, dispatches: 0,
    modelRetries: [{ model: "first", retryAtMs: 4000 }, { model: "second", retryAtMs: 5000 }],
  };
  const hint = (nowMs = 1000) => candidateRetryHint(candidate, upcomingModelRetries(candidate, nowMs), nowMs, t);
  expect(hint()).toBe("pool.modelRetryAt first, second timeShort.seconds 3");
  candidate.allModelsHaveRetry = true;
  expect(hint()).toBe("pool.firstModelRetryAt pool.allModels timeShort.seconds 3");
  expect(hint(4000)).toBe("pool.modelRetryAt second timeShort.seconds 1");
  expect(hint(5000)).toBeUndefined();
  candidate.modelRetries = [{ model: "first", retryAtMs: 5000 }, { model: "second", retryAtMs: 5000 }];
  expect(hint()).toBe("pool.modelRetryAt pool.allModels timeShort.seconds 4");
  candidate.modelRetries = [];
  expect(hint()).toBe("pool.retryAt timeShort.seconds 3");
});

test("payment hints name the affected scope without promising a timed recovery", () => {
  const candidate: CandidateRuntimeSnapshot = {
    candidateId: "synthetic", memberKey: "source:synthetic", kind: "api_source", available: false, inFlight: 0,
    balanceWait: true, allModelsHaveRetry: true, halfOpen: false, dispatches: 0,
    lastUsedAtMs: null, nextRetryAtMs: 5000,
    modelRetries: [{ model: "synthetic-one", retryAtMs: 5000 }, { model: "synthetic-two", retryAtMs: 5000 }],
  };
  expect(candidateRetryHint(candidate, upcomingModelRetries(candidate, 1000), 1000, t))
    .toBe("pool.paymentRequiredHint pool.allModels");
  candidate.allModelsHaveRetry = false;
  expect(candidateRetryHint(candidate, upcomingModelRetries(candidate, 1000), 1000, t))
    .toBe("pool.paymentRequiredHint synthetic-one, synthetic-two");
  expect(candidateRetryHint(candidate, [], 5000, t)).toBe("pool.checkSourceBilling");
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
