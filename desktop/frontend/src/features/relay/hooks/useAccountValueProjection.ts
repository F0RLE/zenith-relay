import type { AccountSummary } from "../api/types";
import { accountLifetimeEconomics, accountWeeklyValueUsage, buildAccountValueProjection, remainingValueDeadlines } from "../accountEconomics";
import { canDisplayAccountQuota } from "../accountStatus";
import { useRelativeTimeClock } from "./useRelativeTimeClock";

export function useAccountValueProjection(account: AccountSummary, { showQuotaResets = false } = {}) {
  const { apiEquivalent, purchaseCostMicroUsd } = accountLifetimeEconomics(account);
  const showQuota = canDisplayAccountQuota(account);
  const showRemaining = showQuota
    && (!account.weeklyCapacityCoverage?.mixedUsage || account.quota.directBalanceMicroUsd != null);
  const weeklyUsage = showQuota ? accountWeeklyValueUsage(account) : undefined;
  const deadlines = remainingValueDeadlines(weeklyUsage);
  const nowMs = useRelativeTimeClock(showQuota && showQuotaResets
    ? [account.quota.primary?.resetAtMs, account.quota.secondary?.resetAtMs, ...deadlines]
    : deadlines);
  return {
    apiEquivalent,
    showQuota,
    showRemaining,
    nowMs,
    ...buildAccountValueProjection(
      apiEquivalent,
      showRemaining ? account.quota : undefined,
      weeklyUsage,
      purchaseCostMicroUsd,
      nowMs,
    ),
  };
}
