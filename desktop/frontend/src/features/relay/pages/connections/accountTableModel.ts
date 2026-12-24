import type { AccountSummary, OAuthClientKind } from "@/features/relay/api/types";
import { matchesAccountPlanRow, type AccountPlanRow } from "@/features/relay/accountPlanModel";
import { compareOperationalStatus, currentAccountErrorCode } from "@/features/relay/accountStatus";
import { compareAccountPlans } from "@shared/accounts/accountPlans";
import { inventoryCounts } from "@shared/connections/connectionInventory";
import { poolMemberKey } from "@shared/pool/poolRotation";
import { compareRoutingOrder } from "@/features/relay/routingOrder";
import { compareStableText, createQueryMatcher, rowsInScope, selectionState } from "@shared/collections/collectionHelpers";
import { canAccountJoinPool } from "@/features/relay/poolMembership";

export type ParticipationFilter = "all" | "included" | "excluded";
export type AccountAuthFilter = "all" | OAuthClientKind;

export function accountParticipates(account: Pick<AccountSummary, "inPool">) {
  return account.inPool;
}

export function accountCounts(accounts: readonly AccountSummary[]) {
  const authCounts = new Map<OAuthClientKind, number>();
  const counts = inventoryCounts(accounts, account => {
    const method = account.oauthClientKind;
    if (method) authCounts.set(method, (authCounts.get(method) ?? 0) + 1);
    return { error: !!currentAccountErrorCode(account), inPool: accountParticipates(account), paused: !account.enabled };
  });
  return { errorCount: counts.withErrors, inPoolCount: counts.inPool, disabledCount: counts.disabled, authCounts };
}

export function activeAccountPlan(planFilter: string, plans: readonly { id: string }[]) {
  return plans.some((plan) => plan.id === planFilter) ? planFilter : "all";
}

export function filterAndSortAccountRows(
  rows: readonly AccountPlanRow[],
  query: string,
  activePlan: string,
  participationFilter: ParticipationFilter,
  groupByPlan: boolean,
  runtimePosition: ReadonlyMap<string, number>,
  authFilter: AccountAuthFilter = "all",
  errorsOnly = false,
) {
  const matches = createQueryMatcher(query);
  const visible: AccountPlanRow[] = [];
  for (const row of rows) {
    const { account, plan } = row;
    if (authFilter !== "all" && account.oauthClientKind !== authFilter) continue;
    if (participationFilter !== "all" && (participationFilter === "included") !== accountParticipates(account)) continue;
    if (activePlan !== "all" && plan.id !== activePlan) continue;
    if (errorsOnly && !currentAccountErrorCode(account)) continue;
    if (!matchesAccountPlanRow(row, matches, account.models)) continue;
    visible.push(row);
  }

  return visible.sort(({ account: left, plan: leftPlan }, { account: right, plan: rightPlan }) =>
    (groupByPlan ? compareAccountPlans(leftPlan, rightPlan) : 0)
    || compareOperationalStatus(left.operationalStatus, right.operationalStatus)
    || compareRoutingOrder(poolMemberKey({ kind: "account", id: left.id }), poolMemberKey({ kind: "account", id: right.id }), runtimePosition)
    || compareStableText(left.identityHint || left.label, right.identityHint || right.label),
  );
}

export function accountSelectionState(
  visibleAccounts: readonly AccountSummary[],
  selected: ReadonlySet<string>,
) {
  const selectedAccounts = rowsInScope(visibleAccounts, selected, account => account.id);
  const selectedAccountIds = selectedAccounts.map((account) => account.id);
  const selectedCount = selectedAccounts.length;
  const selectedRecoveryRequired = selectedAccounts.some((account) => Boolean(account.recoveryRequired));
  return {
    selectedAccounts,
    selectedIds: selectedAccountIds,
    selectedCount,
    selectedRecoveryRequired,
    canIncludeSelected: !selectedRecoveryRequired && selectedAccounts.some((account) => canAccountJoinPool(account) && !accountParticipates(account)),
    canExcludeSelected: selectedAccounts.some(accountParticipates),
    allSelected: selectionState(visibleAccounts.length, selectedCount).checked,
  };
}
