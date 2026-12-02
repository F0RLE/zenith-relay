import { accountPaybackRatio, createRemainingValueTotals, estimateRemainingApiEquivalent } from "../../../../../../../shared/frontend/accountEconomics";
import { accountLifetimeEconomics, accountWeeklyValueUsage } from "../../accountEconomics";
import type { PoolMember } from "../../poolHelpers";

/** Display-only lifetime totals for current pool members, not routing inputs. */
export function poolEconomics(members: readonly PoolMember[], nowMs = Date.now()) {
  const used = { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 };
  const recovered = { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 };
  let accountCount = 0;
  const accountGroups = new Set<string>();
  const remaining = createRemainingValueTotals();
  let purchaseMicroUsd = 0;
  let purchaseCount = 0;
  let paybackApproximate = false;

  for (const member of members) {
    if (!member.inPool || (member.kind === "account" && member.routeInactive)) continue;
    const economics = member.kind === "account" ? accountLifetimeEconomics(member) : null;
    const usage = economics?.apiEquivalent ?? member.apiEquivalent;
    const alreadyCounted = economics != null && accountGroups.has(economics.groupId);
    if (!alreadyCounted) {
      used.microUsd += usage.microUsd;
      used.pricedTokens += usage.pricedTokens ?? 0;
      used.unpricedTokens += usage.unpricedTokens;
    }
    if (member.kind !== "account" || !economics) continue;
    const evidence = accountWeeklyValueUsage(member);
    const estimate = estimateRemainingApiEquivalent(member.quota, evidence, nowMs);
    const ledger = member.weeklyCapacityCoverage?.ledgerKey ?? member.quotaWindowUsage?.ledgerKey ?? member.creditBalanceKey;
    const observedAt = estimate?.calibration ? evidence?.observedAtMs : member.quota.updatedAtMs;
    remaining.observe(member.id, ledger, estimate, observedAt ?? 0);
    if (alreadyCounted) continue;
    accountGroups.add(economics.groupId);
    accountCount += 1;
    const cost = economics.purchaseCostMicroUsd;
    if (cost == null || !Number.isSafeInteger(cost) || cost < 0) continue;
    purchaseMicroUsd += cost;
    recovered.microUsd += usage.microUsd;
    recovered.pricedTokens += usage.pricedTokens ?? 0;
    recovered.unpricedTokens += usage.unpricedTokens;
    purchaseCount += 1;
    paybackApproximate ||= usage.unpricedTokens > 0;
  }

  const { knownLedgers: remainingCount, totalLedgers: remainingTotalCount, estimate: remainingEstimate } = remaining.summary();
  return {
    used, accountCount, remainingCount, remainingTotalCount, remainingEstimate,
    purchaseCount, purchaseMicroUsd, recoveredMicroUsd: recovered.microUsd,
    // Use matched account usage and purchase costs, never average percentages
    // or inflate payback with API sources that have no account purchase cost.
    payback: accountPaybackRatio(recovered, purchaseMicroUsd),
    paybackApproximate: paybackApproximate || purchaseCount < accountCount,
  };
}
