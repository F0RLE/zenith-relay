import type { ApiEquivalentSummary } from "./pricing";
import type { QuotaSnapshot, QuotaWindowUsage } from "./quota";
import { formatMicroUsd } from "./currencyFormatting";
import { formatNumber } from "./numberFormatting";

const MIN_WEEKLY_WINDOW_MINUTES = 6 * 24 * 60;
const MAX_WEEKLY_WINDOW_MINUTES = 8 * 24 * 60;
const MAX_ESTIMATE_AGE_MS = 3 * 24 * 60 * 60 * 1_000;

export function formatAccountValueMicroUsd(accountValueMicroUsd: number, locale: string, approximate = false) {
  const formatted = formatMicroUsd(accountValueMicroUsd, locale, {
    minimumFractionDigits: 0,
    maximumFractionDigits: 2,
  });
  return `${approximate ? "≈" : ""}${formatted}`;
}

export function formatAccountUsageValue(usage: ApiEquivalentSummary, locale: string) {
  return usage.unpricedTokens > 0 && !usage.pricedTokens && usage.microUsd === 0
    ? "—" : formatAccountValueMicroUsd(usage.microUsd, locale, usage.unpricedTokens > 0);
}

export type RemainingApiEquivalentEstimate = {
  microUsd: number;
  approximate: boolean;
  windowKind: "primary" | "secondary" | null;
  windowMinutes: number | null;
  calibration?: QuotaWindowUsage["calibration"];
  lowMicroUsd?: number;
  highMicroUsd?: number;
};

export type AccountValueProjection = {
  purchaseCostMicroUsd: number | null;
  remainingApiEquivalent: RemainingApiEquivalentEstimate | null;
  payback: number | null;
  approximate: boolean;
};

type AccountUsageValue = Pick<ApiEquivalentSummary, "microUsd" | "unpricedTokens">
  & Partial<Pick<ApiEquivalentSummary, "pricedTokens">>;
type RemainingValue = Pick<RemainingApiEquivalentEstimate, "microUsd" | "approximate">;

export function formatAccountPayback(payback: number | null, locale: string, approximate = false) {
  if (payback == null) return "—";
  const formatted = formatNumber(payback, locale, { style: "percent", maximumFractionDigits: 0 });
  return `${approximate ? "≈" : ""}${formatted}`;
}

export function formatRemainingApiEquivalent(value: RemainingValue | null, locale: string) {
  return value ? formatAccountValueMicroUsd(value.microUsd, locale, value.approximate) : "—";
}

export function accountPaybackRatio(usage: AccountUsageValue, purchaseCost: number | null | undefined) {
  return purchaseCost != null && purchaseCost > 0
    && (usage.microUsd > 0 || (usage.pricedTokens ?? 0) > 0 || usage.unpricedTokens === 0)
    ? usage.microUsd / purchaseCost : null;
}

/**
 * Builds display-only estimates for account usage cards.
 */
export function buildAccountValueProjection(
  usage: AccountUsageValue,
  quota?: Pick<QuotaSnapshot, "primary" | "secondary" | "directBalanceMicroUsd">,
  quotaWindowUsage?: QuotaWindowUsage | null,
  purchaseCostMicroUsd?: number | null,
  nowMs = Date.now(),
): AccountValueProjection {
  const purchaseCost = purchaseCostMicroUsd ?? null;
  return {
    purchaseCostMicroUsd: purchaseCost,
    remainingApiEquivalent: estimateRemainingApiEquivalent(quota, quotaWindowUsage, nowMs),
    payback: accountPaybackRatio(usage, purchaseCost),
    approximate: usage.unpricedTokens > 0,
  };
}

/**
 * Applies the same persisted workload calibration to comparable subscriptions.
 * The runtime supplies pairing, pricing coverage, cohort and ledger identity.
 */
export function estimateRemainingApiEquivalent(
  quota?: Pick<QuotaSnapshot, "primary" | "secondary" | "directBalanceMicroUsd">,
  evidence?: QuotaWindowUsage | null,
  nowMs = Date.now(),
): RemainingApiEquivalentEstimate | null {
  const directBalance = quota?.directBalanceMicroUsd;
  if (directBalance != null && Number.isSafeInteger(directBalance) && directBalance >= 0) {
    return {
      microUsd: Math.round(directBalance),
      approximate: false,
      windowKind: null,
      windowMinutes: null,
    };
  }
  const calibration = evidence?.calibration;
  if (!evidence || !calibration) return null;
  const available = evidence.availableBasisPoints;
  const profiles = calibration.profileCount ?? 1;
  const coverage = calibration.pricingCoverageBasisPoints ?? 10_000;
  const median = calibration.medianMicroUsd;
  if (
    !evidence.ledgerKey || !calibration.profileId
    || !Number.isSafeInteger(profiles) || profiles < 1
    || !Number.isSafeInteger(coverage) || coverage < 8_000 || coverage > 10_000
    || (profiles === 1 && !calibration.workload)
    || median == null || !Number.isSafeInteger(median) || median <= 0
    || !Number.isSafeInteger(nowMs)
    || !Number.isSafeInteger(evidence.windowStartMs) || evidence.windowStartMs < 0
    || evidence.windowStartMs > evidence.observedAtMs
    || !Number.isSafeInteger(evidence.observedAtMs)
    || evidence.observedAtMs > nowMs
    || nowMs - evidence.observedAtMs >= MAX_ESTIMATE_AGE_MS
    || !Number.isSafeInteger(evidence.resetAtMs) || evidence.resetAtMs <= nowMs
    || !Number.isSafeInteger(available)
    || available < 0
    || available > 10_000
    || evidence.windowMinutes < MIN_WEEKLY_WINDOW_MINUTES
    || evidence.windowMinutes > MAX_WEEKLY_WINDOW_MINUTES
    || !Number.isSafeInteger(calibration.observedAtMs) || calibration.observedAtMs > nowMs
    || nowMs - calibration.observedAtMs >= MAX_ESTIMATE_AGE_MS
    || !Number.isSafeInteger(calibration.validUntilMs) || calibration.validUntilMs <= nowMs
    || !Number.isSafeInteger(calibration.accountCount) || calibration.accountCount < 1
    || ![calibration.lowMicroUsd, calibration.highMicroUsd]
      .every((value) => Number.isSafeInteger(value) && value > 0)
    || calibration.lowMicroUsd > calibration.highMicroUsd
    || calibration.lowMicroUsd > median || median > calibration.highMicroUsd
  ) return null;
  const remaining = (capacity: number) => Number((BigInt(capacity) * BigInt(available) + 5_000n) / 10_000n);
  return {
    microUsd: remaining(median),
    approximate: true,
    windowKind: evidence.kind,
    windowMinutes: evidence.windowMinutes,
    calibration,
    lowMicroUsd: remaining(calibration.lowMicroUsd),
    highMicroUsd: remaining(calibration.highMicroUsd),
  };
}

export function remainingValueDeadlines(evidence?: QuotaWindowUsage | null) {
  return evidence ? [evidence.resetAtMs, evidence.observedAtMs + MAX_ESTIMATE_AGE_MS, evidence.calibration?.validUntilMs] : [];
}

/** Count each proven ledger once; a missing estimate never erases a known balance. */
export function createRemainingValueTotals() {
  const ledgers = new Map<string, { value: RemainingValue; observedAtMs: number } | null>();
  return {
    observe(accountId: string, ledgerId: string | null | undefined, value: RemainingValue | null, observedAtMs: number) {
      const key = ledgerId ? `ledger:${ledgerId}` : `account:${accountId}`;
      const previous = ledgers.get(key);
      if (value && (previous == null || observedAtMs > previous.observedAtMs)) {
        ledgers.set(key, { value, observedAtMs });
      } else if (previous === undefined) {
        ledgers.set(key, null);
      }
    },
    summary() {
      let microUsd = 0, knownLedgers = 0, approximate = false;
      for (const entry of ledgers.values()) {
        if (!entry) continue;
        microUsd += entry.value.microUsd;
        knownLedgers += 1;
        approximate ||= entry.value.approximate;
      }
      return {
        knownLedgers,
        totalLedgers: ledgers.size,
        estimate: knownLedgers ? { microUsd, approximate: approximate || knownLedgers < ledgers.size } : null,
      };
    },
  };
}
