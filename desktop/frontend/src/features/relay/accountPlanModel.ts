import type { AccountSummary } from "./api/types";
import { accountDisplayPlan } from "./accountRoutes";
import { accountPlanOption, compareAccountPlans } from "../../../../../shared/frontend/accountPlans";
import type { createQueryMatcher } from "../../../../../shared/frontend/collectionHelpers";

type AccountPlan = ReturnType<typeof accountPlanOption>;
type AccountPlanOption = AccountPlan & { count: number };
export type AccountPlanRow = { account: AccountSummary; planType: string | null; plan: AccountPlan };

export function accountPlanRows(accounts: readonly AccountSummary[], inventory: readonly AccountSummary[], unknown: string): AccountPlanRow[] {
  const plans = new Map<string | null, AccountPlan>();
  return accounts.map((account) => {
    const { planType } = accountDisplayPlan(account, inventory);
    let plan = plans.get(planType);
    if (!plan) {
      plan = accountPlanOption(planType, unknown);
      plans.set(planType, plan);
    }
    return { account, planType, plan };
  });
}

export function accountPlanCounts(rows: readonly AccountPlanRow[]) {
  const options = new Map<string, AccountPlanOption>();
  for (const { plan } of rows) {
    const option = options.get(plan.id);
    if (option) {
      option.count += 1;
      option.label = plan.label;
    } else {
      options.set(plan.id, { ...plan, count: 1 });
    }
  }
  return options;
}

export function accountPlanOptions(rows: readonly AccountPlanRow[]) {
  return [...accountPlanCounts(rows).values()].sort(compareAccountPlans);
}

export function matchesAccountPlanRow(
  { account, planType, plan }: AccountPlanRow,
  matches: ReturnType<typeof createQueryMatcher>,
  models?: readonly string[],
) {
  return !matches || matches(account.label, account.identityHint, planType, plan.label, models);
}
