import { remainingValueDeadlines } from "@shared/accounts/accountEconomics";
import { quotaBoundaries } from "@shared/quota/accountQuotaReference";
import type { LocalAccount } from "@/api/accounts/localAccounts";

/** The pool header needs changes in eligibility and estimates, never a seconds countdown. */
export function localAccountBoundaries(account: LocalAccount) {
  return [...quotaBoundaries(account.quota, account.subscription_until_ms),
    ...(account.linked_quota_readers ?? []).flatMap(reader => [reader.access_only_expires_at_ms,
      ...quotaBoundaries(reader.quota, reader.subscription_until_ms)]),
    ...(account.quota_limit_controls ?? []).map(control => control.confirmedUntilMs),
    ...remainingValueDeadlines(account.economics?.quota_window_usage)];
}

export function localAccountCardBoundaries(account: LocalAccount) {
  return [...localAccountBoundaries(account), account.siwc_retry_at_ms ?? null,
    ...(account.linked_subscriptions ?? []).flatMap(reader => [reader.observed_at_ms, reader.access_only_expires_at_ms])];
}
