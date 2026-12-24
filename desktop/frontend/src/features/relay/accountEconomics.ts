import type { AccountEconomics, AccountSummary, ApiEquivalentSummary } from "./api/types";
import { formatAccountUsageValue, formatAccountValueMicroUsd, liveWeeklyUsage, type RemainingApiEquivalentEstimate } from "@shared/accounts/accountEconomics";
import { needsLinkedQuota } from "@shared/quota/accountQuotaReference";
import type { FormatText } from "@shared/formatting/formatText";
import { formatNumber } from "@shared/formatting/numberFormatting";

export {
  buildAccountValueProjection, estimateRemainingApiEquivalent, formatAccountPayback, formatAccountUsageValue,
  formatRemainingApiEquivalent, remainingValueDeadlines, type RemainingApiEquivalentEstimate,
} from "@shared/accounts/accountEconomics";

export function accountLifetimeEconomics(account: Pick<AccountSummary, "id" | "economics" | "apiEquivalent" | "purchaseCostMicroUsd" | "oauthClientKind">): AccountEconomics {
  return account.economics ?? {
    groupId: `account:${account.id}`,
    apiEquivalent: account.apiEquivalent,
    purchaseCostMicroUsd: account.purchaseCostMicroUsd ?? null,
    methods: account.oauthClientKind ? [{ clientKind: account.oauthClientKind, apiEquivalent: account.apiEquivalent }] : [],
  };
}

export function accountWeeklyUsage(account: AccountSummary, source: AccountSummary, nowMs: number) {
  const linked = needsLinkedQuota(account.oauthClientKind, account.quota);
  return liveWeeklyUsage(account.quotaWindowUsage, nowMs,
    !!source.quota.error || source.quotaRefreshStatus === "failed" || (source.subscription.activeUntilMs ?? Infinity) <= nowMs,
    linked ? (source.id === account.id ? null : source.quota) : undefined);
}

export function accountPaybackHint(usage: ApiEquivalentSummary, purchaseCost: number | null, locale: string, t: FormatText) {
  return purchaseCost == null
    ? t("accounts.accountValue.purchaseMissing")
    : t("accounts.accountValue.paybackHint", {
      used: formatAccountUsageValue(usage, locale),
      purchase: formatAccountValueMicroUsd(purchaseCost, locale),
    });
}

export function remainingValueHint(value: RemainingApiEquivalentEstimate | null, locale: string, t: FormatText) {
  if (!value) return t("accounts.accountValue.remainingMissing");
  if (!value.calibration) return t("accounts.accountValue.remainingDirectHint");
  const profile = value.calibration;
  return t((profile.profileCount ?? 1) > 1 ? "accounts.accountValue.remainingMixedHint" : "accounts.accountValue.remainingHint", {
    workload: profile.workload,
    cache: `${profile.cacheBand}–${Math.min(100, (profile.cacheBand ?? 0) + 25)}%`,
    output: `${profile.outputBand}–${Math.min(100, (profile.outputBand ?? 0) + 10)}%`,
    samples: profile.accountCount,
    profiles: profile.profileCount ?? 1,
    coverage: formatNumber((profile.pricingCoverageBasisPoints ?? 10_000) / 10_000, locale, { style: "percent", maximumFractionDigits: 1 }),
  });
}
