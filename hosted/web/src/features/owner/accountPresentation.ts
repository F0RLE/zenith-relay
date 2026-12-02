import { accountPaybackRatio, buildAccountValueProjection, createRemainingValueTotals, estimateRemainingApiEquivalent, formatAccountPayback, formatAccountValueMicroUsd, formatRemainingApiEquivalent } from "../../../../../shared/frontend/accountEconomics";
import type { AccountQuotaStatus } from "../../../../../shared/frontend/connectionStatus";
import { formatDetailedRemainingTime, formatWindowDuration, isFastSupplementalQuota } from "../../../../../shared/frontend/quotaFormatting";
import type { ApiEquivalentSummary } from "../../../../../shared/frontend/pricing";
import type { QuotaSnapshot, QuotaWindow, QuotaWindowUsage } from "../../../../../shared/frontend/quota";
import { defaultLocale, translate } from "../../i18n/catalog";
import type { Locale } from "../../i18n/catalog";
import type { MessageKey } from "../../i18n/types";

/** Allowlisted Hosted projection: no account credentials or local runtime objects. */
export interface OwnerAccountPresentation {
  plan: string | null;
  route: string | null;
  quota: Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental" | "directBalanceMicroUsd" | "availableCreditsMicroUnits" | "providerCreditsUnlimited">;
  quotaStatus: AccountQuotaStatus;
  // Absent diagnostics omit the row; known diagnostics with no expiry show a dash.
  tokenExpiresAtMs?: number | null;
  subscriptionUntilMs: number | null;
  apiEquivalent: Pick<ApiEquivalentSummary, "microUsd" | "unpricedTokens"> | null;
  quotaWindowUsage: QuotaWindowUsage | null;
  purchaseCostMicroUsd: number | null;
}

const timeUnits: Record<string, MessageKey> = { "timeShort.days": "duration.days", "timeShort.hours": "duration.hours", "timeShort.minutes": "duration.minutes", "timeShort.seconds": "duration.seconds" };

export function ownerRemainingTime(targetMs: number | null, nowMs: number, locale: Locale = defaultLocale) {
  const timeTranslation = ((key: string, options: { count: number }) => translate(locale, timeUnits[key]!, { count: options.count.toLocaleString(locale) })) as Parameters<typeof formatDetailedRemainingTime>[2];
  return targetMs == null || !Number.isFinite(targetMs) || Math.abs(targetMs) > 8.64e15 ? "—" : formatDetailedRemainingTime(targetMs, nowMs, timeTranslation);
}

export function ownerQuotaWindows(account: OwnerAccountPresentation | undefined, locale: Locale = defaultLocale) {
  if (!account || account.quotaStatus === "requires_reauth") return [];
  const label = (window: QuotaWindow) => window.windowMinutes === 10080 ? translate(locale, "account.week") : formatWindowDuration(window.windowMinutes, locale, translate(locale, window.kind === "primary" ? "account.primary" : "account.additional"));
  return [
    ...(["primary", "secondary"] as const).flatMap(key => {
      const window = account.quota[key];
      return window ? [{ id: key, label: label(window), window }] : [];
    }),
    ...(account.quota.supplemental ?? []).filter(item => !isFastSupplementalQuota(item)).map(item => ({ id: item.id, label: `${item.label} · ${label(item.window)}`, window: item.window })),
  ];
}

export function ownerQuotaPercent(basisPoints: number | null) {
  return basisPoints == null || !Number.isInteger(basisPoints) || basisPoints < 0 || basisPoints > 10000 ? null : Math.round(basisPoints / 100);
}

export function ownerAccountValue(account: OwnerAccountPresentation | undefined, nowMs: number, locale: Locale = defaultLocale) {
  if (!account?.apiEquivalent) {
    const remaining = estimateRemainingApiEquivalent(account?.quota, account?.quotaWindowUsage, nowMs);
    return { used: "—", remaining: formatRemainingApiEquivalent(remaining, locale), payback: "—", paid: false, direct: remaining?.approximate === false };
  }
  const projection = buildAccountValueProjection(account.apiEquivalent, account.quota, account.quotaWindowUsage, account.purchaseCostMicroUsd, nowMs);
  return {
    used: formatAccountValueMicroUsd(account.apiEquivalent.microUsd, locale, projection.approximate),
    remaining: formatRemainingApiEquivalent(projection.remainingApiEquivalent, locale),
    payback: formatAccountPayback(projection.payback, locale, projection.approximate),
    paid: projection.payback != null && projection.payback >= 1,
    direct: projection.remainingApiEquivalent?.approximate === false,
  };
}

/** Account-only display totals; unknown telemetry is not a zero or a customer charge. */
export function ownerAccountTotals(accounts: readonly { id: string; account?: OwnerAccountPresentation }[], nowMs: number, locale: Locale = defaultLocale) {
  let used = 0, usageCount = 0, usageApproximate = false;
  let purchase = 0, recovered = 0, purchaseCount = 0, paybackApproximate = false;
  const remaining = createRemainingValueTotals();
  for (const { id, account } of accounts) {
    const evidence = account?.quotaWindowUsage;
    const estimate = estimateRemainingApiEquivalent(account?.quota, evidence, nowMs);
    remaining.observe(id, evidence?.ledgerKey, estimate, evidence?.observedAtMs ?? 0);
    if (!account?.apiEquivalent) continue;
    const { apiEquivalent: usage, purchaseCostMicroUsd: cost } = account;
    usageCount += 1;
    used += usage.microUsd;
    usageApproximate ||= usage.unpricedTokens > 0;
    if (cost == null || !Number.isSafeInteger(cost) || accountPaybackRatio(usage, cost) == null) continue;
    purchase += cost;
    recovered += usage.microUsd;
    purchaseCount += 1;
    paybackApproximate ||= usage.unpricedTokens > 0;
  }
  const { knownLedgers: remainingCount, totalLedgers: remainingTotalCount, estimate: remainingEstimate } = remaining.summary();
  const payback = purchase > 0 ? recovered / purchase : null;
  return {
    used: usageCount ? formatAccountValueMicroUsd(used, locale, usageApproximate || usageCount < accounts.length) : "—",
    remaining: formatRemainingApiEquivalent(remainingEstimate, locale),
    payback: formatAccountPayback(payback, locale, paybackApproximate || purchaseCount < accounts.length),
    paid: payback != null && payback >= 1,
    usageCount, remainingCount, remainingTotalCount, purchaseCount, accountCount: accounts.length,
  };
}
