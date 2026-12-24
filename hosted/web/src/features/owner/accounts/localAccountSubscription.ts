import { accountPlanOption } from "@shared/accounts/accountPlans";
import { selectSubscriptionPlan, selectSubscriptionSource, type SubscriptionDisplay } from "@shared/accounts/accountSubscription";
import type { AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import type { LocalAccount } from "@/api/accounts/localAccounts";

type AccountSubscription = SubscriptionDisplay & { method?: AccountSignInMethod };
const read = (source: AccountSubscription) => source;

export function localAccountSubscription(account: LocalAccount, nowMs: number) {
  const own: AccountSubscription = {
    planType: account.plan, activeUntilMs: account.subscription_until_ms, updatedAtMs: null,
  };
  let references: AccountSubscription[] | undefined;
  const linked = () => references ??= account.state === "sign_in_required" ? []
    : (account.linked_subscriptions ?? [])
      .filter(reader => reader.access_only_expires_at_ms == null || nowMs < reader.access_only_expires_at_ms)
      .map(reader => ({
        method: reader.method, planType: reader.plan,
        activeUntilMs: reader.active_until_ms, updatedAtMs: reader.observed_at_ms,
      }));
  const { planType } = selectSubscriptionPlan(own, linked, read);
  return {
    plan: accountPlanOption(planType, "").label,
    subscription: selectSubscriptionSource(own, planType, linked, read),
  };
}
