import { buildAccountValueProjection, createAccountTotals, formatAccountPayback, formatAccountUsageValue,
  formatAccountValueMicroUsd, formatRemainingApiEquivalent, type AccountValueInput, type AccountMethodUsage } from "@shared/accounts/accountEconomics";
import { accountCardAccess, type AccountQuotaStatus } from "@shared/connections/connectionStatus";
import { formatDetailedRemainingTime, formatWindowDuration, quotaDisplayWindows } from "@shared/quota/quotaFormatting";
import type { QuotaSnapshot, QuotaWindow, QuotaWindowUsage } from "@shared/quota/quota";
import { defaultLocale, translate } from "@/i18n/catalog";
import type { Locale } from "@/i18n/catalog";
import type { MessageKey } from "@/i18n/types";

export type OwnerAccountValueInput = AccountValueInput & { quotaStatus: AccountQuotaStatus };
export type OwnerAccountValueEntry = { id: string; account?: OwnerAccountValueInput | undefined };

/** Allowlisted Hosted projection: no account credentials or local runtime objects. */
export interface OwnerAccountPresentation extends OwnerAccountValueInput {
  methods?: readonly AccountMethodUsage[] | undefined;
  plan: string | null;
  route: string | null;
  quota: AccountValueInput["quota"] & Pick<QuotaSnapshot, "supplemental" | "availableCreditsMicroUnits" | "providerCreditsUnlimited">;
  // Absent diagnostics omit the row; known diagnostics with no expiry show a dash.
  tokenExpiresAtMs?: number | null;
  subscriptionUntilMs: number | null;
  quotaWindowUsage: QuotaWindowUsage | null;
}

const timeUnits: Record<string, MessageKey> = { "timeShort.days": "duration.days", "timeShort.hours": "duration.hours", "timeShort.minutes": "duration.minutes", "timeShort.seconds": "duration.seconds" };

export function ownerRemainingTime(targetMs: number | null, nowMs: number, locale: Locale = defaultLocale) {
  const timeTranslation = ((key: string, options: { count: number }) => translate(locale, timeUnits[key]!, { count: options.count.toLocaleString(locale) })) as Parameters<typeof formatDetailedRemainingTime>[2];
  return targetMs == null || !Number.isFinite(targetMs) || Math.abs(targetMs) > 8.64e15 ? "—" : formatDetailedRemainingTime(targetMs, nowMs, timeTranslation);
}

function ownerQuotaWindowLabel(window: QuotaWindow, locale: Locale) {
  return window.windowMinutes === 10080 ? translate(locale, "account.week")
    : formatWindowDuration(window.windowMinutes, locale, translate(locale, window.kind === "primary" ? "account.primary" : "account.additional"));
}

function showOwnerQuota(account: OwnerAccountValueInput | undefined) {
  return !!account && accountCardAccess(account.quotaStatus).showQuota;
}

export function ownerQuotaWindows(account: OwnerAccountPresentation | undefined, locale: Locale = defaultLocale) {
  if (!account || !showOwnerQuota(account)) return [];
  return quotaDisplayWindows(account.quota).map(item => ({
    ...item, label: [!item.slot && item.label, ownerQuotaWindowLabel(item.window, locale)].filter(Boolean).join(" · "),
  }));
}

export function ownerAccountValue(account: OwnerAccountValueInput | undefined, nowMs: number, locale: Locale = defaultLocale) {
  const evidence = showOwnerQuota(account) ? account : undefined;
  const { remainingApiEquivalent: remaining, payback, approximate } = buildAccountValueProjection(
    account?.apiEquivalent, evidence?.quota, evidence?.quotaWindowUsage, account?.purchaseCostMicroUsd, nowMs);
  return {
    used: formatAccountUsageValue(account?.apiEquivalent, locale, account?.usageIncomplete),
    remaining: formatRemainingApiEquivalent(remaining, locale),
    payback: formatAccountPayback(payback, locale, approximate || account?.usageIncomplete),
    paid: payback != null && payback >= 1,
    direct: remaining?.approximate === false,
  };
}

/** Account-only display totals; unknown telemetry is not a zero or a customer charge. */
export function ownerAccountTotals(accounts: readonly OwnerAccountValueEntry[], nowMs: number, locale: Locale = defaultLocale) {
  const totals = createAccountTotals(nowMs);
  for (const { id, account } of accounts) {
    totals.observe(id, account, showOwnerQuota(account));
  }
  const { used, usageCount, usageIncomplete, remainingCount, remainingTotalCount, remainingEstimate,
    accountCount, payback, paybackApproximate, purchaseCount } = totals.summary();
  return {
    used: usageCount ? formatAccountValueMicroUsd(used.microUsd, locale, usageIncomplete) : "—",
    remaining: formatRemainingApiEquivalent(remainingEstimate, locale),
    payback: formatAccountPayback(payback, locale, paybackApproximate),
    paid: payback != null && payback >= 1,
    usageCount, remainingCount, remainingTotalCount, purchaseCount, accountCount,
  };
}
