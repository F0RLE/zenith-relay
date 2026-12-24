import { createAccountTotals } from "@shared/accounts/accountEconomics";
import { accountLifetimeEconomics, accountWeeklyUsage } from "@/features/relay/accountEconomics";
import { accountCardMetadata } from "@/features/relay/accountRoutes";
import type { AccountSummary } from "@/features/relay/api/types";
import { canDisplayAccountQuota } from "@/features/relay/accountStatus";
import type { PoolMember } from "@/features/relay/poolHelpers";

/** Display-only lifetime totals for current pool members, not routing inputs. */
export function poolEconomics(members: readonly PoolMember[], nowMs = Date.now(), accounts: readonly AccountSummary[] = []) {
  const totals = createAccountTotals(nowMs);
  for (const member of members) {
    if (!member.inPool || (member.kind === "account" && member.routeInactive)) continue;
    if (member.kind === "source") {
      totals.addSource(member.apiEquivalent);
      continue;
    }
    const economics = accountLifetimeEconomics(member);
    totals.observe(economics.groupId, {
      apiEquivalent: economics.apiEquivalent, purchaseCostMicroUsd: economics.purchaseCostMicroUsd,
      quota: member.quota, quotaWindowUsage: accountWeeklyUsage(member, accountCardMetadata(member, accounts, nowMs).quota, nowMs),
      ledgerKey: member.weeklyCapacityCoverage?.ledgerKey ?? member.quotaWindowUsage?.ledgerKey ?? member.creditBalanceKey,
    }, canDisplayAccountQuota(member));
  }
  return totals.summary();
}
