import type { AccountSummary } from "../api/types";
import { accountLifetimeEconomics, accountWeeklyUsage, buildAccountValueProjection, remainingValueDeadlines } from "../accountEconomics";
import { canDisplayAccountQuota } from "../accountStatus";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";

export function useAccountValueProjection(account: AccountSummary, { showQuotaResets = false, quotaSource = account } = {}) {
  const { apiEquivalent, purchaseCostMicroUsd, methods } = accountLifetimeEconomics(account);
  const showQuota = canDisplayAccountQuota(account);
  const weeklyUsage = showQuota ? account.quotaWindowUsage : undefined;
  const deadlines = remainingValueDeadlines(weeklyUsage);
  const nowMs = useRelativeTimeClock(showQuota && showQuotaResets
    ? [account.quota.primary?.resetAtMs, account.quota.secondary?.resetAtMs]
    : [], deadlines);
  return {
    apiEquivalent,
    methods,
    showQuota,
    nowMs,
    ...buildAccountValueProjection(
      apiEquivalent,
      showQuota ? account.quota : undefined,
      showQuota ? accountWeeklyUsage(account, quotaSource, nowMs) : null,
      purchaseCostMicroUsd,
      nowMs,
    ),
  };
}
