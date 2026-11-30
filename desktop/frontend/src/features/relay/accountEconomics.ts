import type { AccountEconomics, AccountSummary, ApiEquivalentSummary } from "./api/types";
import { formatAccountUsageValue, formatAccountValueMicroUsd, type RemainingApiEquivalentEstimate } from "../../../../../shared/frontend/accountEconomics";
import type { FormatText } from "../../../../../shared/frontend/formatText";
import { formatNumber } from "../../../../../shared/frontend/numberFormatting";

export {
  buildAccountValueProjection, estimateRemainingApiEquivalent, formatAccountPayback, formatAccountUsageValue,
  formatRemainingApiEquivalent, remainingValueDeadlines, type RemainingApiEquivalentEstimate,
} from "../../../../../shared/frontend/accountEconomics";

export function accountLifetimeEconomics(account: Pick<AccountSummary, "id" | "economics" | "apiEquivalent" | "purchaseCostMicroUsd" | "oauthClientKind">): AccountEconomics {
  return account.economics ?? {
    groupId: `account:${account.id}`,
    apiEquivalent: account.apiEquivalent,
    purchaseCostMicroUsd: account.purchaseCostMicroUsd ?? null,
    methods: account.oauthClientKind ? [{ clientKind: account.oauthClientKind, apiEquivalent: account.apiEquivalent }] : [],
  };
}

export function accountWeeklyValueUsage(account: Pick<AccountSummary, "quotaWindowUsage" | "weeklyCapacityCoverage">) {
  return account.weeklyCapacityCoverage?.mixedUsage ? undefined : account.quotaWindowUsage;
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
