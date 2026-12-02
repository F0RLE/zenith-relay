import type { AccountSummary, OAuthClientKind } from "../../api/types";
import { matchesAccountPlanRow, type AccountPlanRow } from "../../accountPlanModel";
import { compareOperationalStatus, currentAccountErrorCode } from "../../accountStatus";
import { compareAccountPlans } from "../../../../../../../shared/frontend/accountPlans";
import { compareRoutingOrder } from "../../routingOrder";
import { compareStableText, createQueryMatcher } from "../../../../../../../shared/frontend/collectionHelpers";
import { canAccountJoinPool } from "../../poolMembership";

export type ParticipationFilter = "all" | "included" | "excluded";
export type AccountAuthFilter = "all" | OAuthClientKind;

export function accountParticipates(account: Pick<AccountSummary, "inPool">) {
  return account.inPool;
}

export function accountCounts(accounts: readonly AccountSummary[]) {
  let errorCount = 0;
  let inPoolCount = 0;
  let disabledCount = 0;
  const authCounts = new Map<OAuthClientKind, number>();
  for (const account of accounts) {
    if (currentAccountErrorCode(account)) errorCount += 1;
    if (accountParticipates(account)) inPoolCount += 1;
    if (!account.enabled) disabledCount += 1;
    const method = account.oauthClientKind;
    if (method) authCounts.set(method, (authCounts.get(method) ?? 0) + 1);
  }
  return { errorCount, inPoolCount, disabledCount, authCounts };
}

export function activeAccountPlan(planFilter: string, plans: readonly { id: string }[], errorCount: number) {
  return planFilter === "all"
    || plans.some((plan) => plan.id === planFilter)
    || (planFilter === "errors" && errorCount > 0)
    ? planFilter
    : "all";
}

export function filterAndSortAccountRows(
  rows: readonly AccountPlanRow[],
  query: string,
  activePlan: string,
  participationFilter: ParticipationFilter,
  groupByPlan: boolean,
  runtimePosition: ReadonlyMap<string, number>,
  authFilter: AccountAuthFilter = "all",
) {
  const matches = createQueryMatcher(query);
  const visible: AccountPlanRow[] = [];
  for (const row of rows) {
    const { account, plan } = row;
    if (authFilter !== "all" && account.oauthClientKind !== authFilter) continue;
    if (participationFilter !== "all" && (participationFilter === "included") !== accountParticipates(account)) continue;
    if (activePlan !== "all" && (activePlan === "errors" ? !currentAccountErrorCode(account) : plan.id !== activePlan)) continue;
    if (!matchesAccountPlanRow(row, matches, account.models)) continue;
    visible.push(row);
  }

  return visible.sort(({ account: left, plan: leftPlan }, { account: right, plan: rightPlan }) =>
    (groupByPlan ? compareAccountPlans(leftPlan, rightPlan) : 0)
    || compareOperationalStatus(left.operationalStatus, right.operationalStatus)
    || compareRoutingOrder(left.id, right.id, runtimePosition)
    || compareStableText(left.identityHint || left.label, right.identityHint || right.label),
  );
}

export function accountSelectionState(
  allAccounts: readonly AccountSummary[],
  visibleAccounts: readonly AccountSummary[],
  selected: ReadonlySet<string>,
) {
  const selectedAccounts = visibleAccounts.filter((account) => selected.has(account.id));
  const selectedAccountIds = selectedAccounts.map((account) => account.id);
  const selectedCount = selectedAccounts.length;
  const selectedRecoveryRequired = selectedAccounts.some((account) => Boolean(account.recoveryRequired));
  return {
    selectedAccounts,
    selectedIds: selectedAccountIds,
    selectedCount,
    selectedRecoveryRequired,
    exportIds: selectedCount ? selectedAccountIds : allAccounts.map((account) => account.id),
    canIncludeSelected: !selectedRecoveryRequired && selectedAccounts.some((account) => canAccountJoinPool(account) && !accountParticipates(account)),
    canExcludeSelected: selectedAccounts.some(accountParticipates),
    allSelected: selectedCount > 0 && selectedCount === visibleAccounts.length,
  };
}
