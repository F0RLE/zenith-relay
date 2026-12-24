import type { ApiEquivalentSummary } from "../pricing/pricing";
import type { QuotaSnapshot, QuotaWindowUsage } from "../quota/quota";
import { formatMicroUsd } from "../formatting/currencyFormatting";
import { formatCompactPercent } from "../formatting/numberFormatting";
import { quotaObservationMaxAgeMs } from "../quota/accountQuotaReference";
import { accountSignInMethods, type AccountSignInMethod } from "./sign-in/accountSignInMethods";

const MIN_WEEKLY_WINDOW_MINUTES = 6 * 24 * 60;
const MAX_WEEKLY_WINDOW_MINUTES = 8 * 24 * 60;
const MAX_ESTIMATE_AGE_MS = 3 * 24 * 60 * 60 * 1_000;

/** The workload profile can outlive the quota reading. Never substitute another reader's counters. */
export function liveWeeklyUsage(evidence: QuotaWindowUsage | null | undefined, nowMs: number, failed: boolean,
  reader?: Pick<QuotaSnapshot, "primary" | "secondary"> | null) {
  if (!evidence || failed || nowMs >= evidence.observedAtMs + quotaObservationMaxAgeMs) return null;
  if (reader === undefined) return evidence;
  const matching = reader && [reader.primary, reader.secondary].some(window =>
    window?.windowMinutes === evidence.windowMinutes && window.resetAtMs === evidence.resetAtMs
    && window.availableBasisPoints === evidence.availableBasisPoints && window.observedAtMs <= nowMs
    && nowMs < window.observedAtMs + quotaObservationMaxAgeMs);
  return matching ? evidence : null;
}

export function formatAccountValueMicroUsd(accountValueMicroUsd: number, locale: string, approximate = false) {
  const formatted = formatMicroUsd(accountValueMicroUsd, locale, {
    minimumFractionDigits: 0,
    maximumFractionDigits: 2,
  });
  return `${approximate ? "≈" : ""}${formatted}`;
}

export function formatAccountUsageValue(usage: AccountUsageValue | null | undefined, locale: string, incomplete = false) {
  return usage && hasKnownApiEquivalentUsage(usage)
    ? formatAccountValueMicroUsd(usage.microUsd, locale, incomplete || usage.unpricedTokens > 0) : "—";
}

export type AccountMethodUsage = {
  clientKind: AccountSignInMethod;
  apiEquivalent: ApiEquivalentSummary | null;
  incomplete?: boolean;
};

export function accountUsageHint(hint: string, methods: readonly AccountMethodUsage[] | undefined, locale: string) {
  if (!methods || methods.length < 2) return hint;
  return [hint, ...methods.map(({ clientKind, apiEquivalent, incomplete }) =>
    `${accountSignInMethods[clientKind]}: ${formatAccountUsageValue(apiEquivalent, locale, incomplete)}`)].join(" · ");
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
  return `${approximate ? "≈" : ""}${formatCompactPercent(payback, locale, 0)}`;
}

export function formatRemainingApiEquivalent(value: RemainingValue | null, locale: string) {
  return value ? formatAccountValueMicroUsd(value.microUsd, locale, value.approximate) : "—";
}

function hasKnownApiEquivalentUsage(usage: AccountUsageValue) {
  return usage.microUsd > 0 || (usage.pricedTokens ?? 0) > 0 || usage.unpricedTokens === 0;
}

function accountPaybackRatio(usage: AccountUsageValue, purchaseCost: number | null | undefined) {
  return purchaseCost != null && Number.isSafeInteger(purchaseCost) && purchaseCost > 0
    && hasKnownApiEquivalentUsage(usage)
    ? usage.microUsd / purchaseCost : null;
}

function addApiEquivalentUsage(total: ApiEquivalentSummary, usage: AccountUsageValue) {
  total.microUsd += usage.microUsd;
  total.pricedTokens += usage.pricedTokens ?? 0;
  total.unpricedTokens += usage.unpricedTokens;
}

/** Include all known purchase costs; missing usage marks the ratio as partial. */
function createAccountPaybackTotals() {
  const recovered = { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 };
  let purchaseMicroUsd = 0, purchaseCount = 0, measured = false, incomplete = false;
  return {
    observe(usage: AccountUsageValue | null, cost: number | null | undefined, partial = false) {
      if (cost == null || !Number.isSafeInteger(cost) || cost < 0) return;
      purchaseMicroUsd += cost;
      purchaseCount += 1;
      const known = usage !== null && hasKnownApiEquivalentUsage(usage);
      measured ||= known;
      incomplete ||= !known || partial || !!usage?.unpricedTokens;
      if (known) addApiEquivalentUsage(recovered, usage);
    },
    summary(accountCount: number) {
      return {
        purchaseCount, purchaseMicroUsd, recoveredMicroUsd: recovered.microUsd,
        payback: measured ? accountPaybackRatio(recovered, purchaseMicroUsd) : null,
        paybackApproximate: incomplete || purchaseCount < accountCount,
      };
    },
  };
}

export type AccountValueInput = {
  quota: Pick<QuotaSnapshot, "primary" | "secondary" | "directBalanceMicroUsd"> & Partial<Pick<QuotaSnapshot, "updatedAtMs">>;
  quotaWindowUsage?: QuotaWindowUsage | null | undefined;
  ledgerKey?: string | null | undefined;
  apiEquivalent: AccountUsageValue | null;
  purchaseCostMicroUsd: number | null;
  usageIncomplete?: boolean;
};

/** History is per account; several accounts may draw from the same balance. */
export function createAccountTotals(nowMs: number) {
  const accounts = new Set<string>();
  const used = { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 };
  const payback = createAccountPaybackTotals();
  const remaining = createRemainingValueTotals();
  let usageCount = 0, usageIncomplete = false;
  return {
    observe(id: string, account: AccountValueInput | undefined, showQuota: boolean) {
      const evidence = account?.quotaWindowUsage;
      const estimate = showQuota ? estimateRemainingApiEquivalent(account?.quota, evidence, nowMs) : null;
      const observed = estimate?.calibration ? evidence?.observedAtMs : account?.quota.updatedAtMs;
      remaining.observe(id, account?.ledgerKey ?? evidence?.ledgerKey, estimate, observed ?? 0);
      if (accounts.has(id)) return;
      accounts.add(id);
      if (!account) return;
      const { apiEquivalent: usage, purchaseCostMicroUsd, usageIncomplete: partial } = account;
      payback.observe(usage, purchaseCostMicroUsd, partial);
      if (usage) {
        addApiEquivalentUsage(used, usage);
        if (hasKnownApiEquivalentUsage(usage)) usageCount++;
        usageIncomplete ||= partial === true;
      }
    },
    // API sources contribute to usage only, not account payback or balances.
    addSource(usage: AccountUsageValue) { addApiEquivalentUsage(used, usage); },
    summary() {
      const { knownLedgers, totalLedgers, estimate } = remaining.summary();
      return {
        used, usageCount, accountCount: accounts.size,
        usageIncomplete: usageIncomplete || used.unpricedTokens > 0 || usageCount < accounts.size,
        remainingCount: knownLedgers, remainingTotalCount: totalLedgers, remainingEstimate: estimate,
        ...payback.summary(accounts.size),
      };
    },
  };
}

/**
 * Builds display-only estimates for account usage cards.
 */
export function buildAccountValueProjection(
  usage: AccountUsageValue | null | undefined,
  quota?: Pick<QuotaSnapshot, "primary" | "secondary" | "directBalanceMicroUsd">,
  quotaWindowUsage?: QuotaWindowUsage | null,
  purchaseCostMicroUsd?: number | null,
  nowMs = Date.now(),
): AccountValueProjection {
  const purchaseCost = purchaseCostMicroUsd ?? null;
  return {
    purchaseCostMicroUsd: purchaseCost,
    remainingApiEquivalent: estimateRemainingApiEquivalent(quota, quotaWindowUsage, nowMs),
    payback: usage ? accountPaybackRatio(usage, purchaseCost) : null,
    approximate: (usage?.unpricedTokens ?? 0) > 0,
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
  if (!evidence) return [];
  const { observedAtMs, resetAtMs, calibration } = evidence;
  return [resetAtMs, observedAtMs, observedAtMs + quotaObservationMaxAgeMs, observedAtMs + MAX_ESTIMATE_AGE_MS,
    ...(calibration ? [calibration.observedAtMs, calibration.observedAtMs + MAX_ESTIMATE_AGE_MS, calibration.validUntilMs] : [])];
}

/** Count each proven ledger once; a missing estimate never erases a known balance. */
function createRemainingValueTotals() {
  const ledgers = new Map<string, { value: RemainingValue; observedAtMs: number } | null>();
  return {
    observe(accountId: string, ledgerId: string | null | undefined, value: RemainingValue | null, observedAtMs: number) {
      const key = ledgerId ? `ledger:${ledgerId}` : `account:${accountId}`;
      const previous = ledgers.get(key);
      if (value && (previous == null || (value.approximate === previous.value.approximate
        ? observedAtMs > previous.observedAtMs : !value.approximate))) {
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
