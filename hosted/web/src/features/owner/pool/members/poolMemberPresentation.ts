import type { LocalAccount } from "@/api/accounts/localAccounts";
import type { PoolMemberStatus } from "@shared/pool/poolStatus";
import type { OwnerAccountValueInput } from "@/features/owner/accounts/accountPresentation";
import type { PoolMember } from "../livePool";
import { localAccountQuota } from "@/features/owner/accounts/localAccountQuota";
import { localAccountStatus } from "@/features/owner/accounts/localAccountStatus";
import { liveWeeklyUsage } from "@shared/accounts/accountEconomics";
import { needsLinkedQuota } from "@shared/quota/accountQuotaReference";

export function localAccountPoolStatus(account: LocalAccount, now: number): PoolMemberStatus {
  if (account.pool_status) return account.pool_status;
  if (!account.enabled || account.draining) return "disabled";
  const { health, quotaWait } = localAccountStatus(account, localAccountQuota(account, now, false), now);
  if (health.tone === "error" || account.state !== "connected") return "error";
  if (quotaWait) return "waiting";
  if (!account.models_ready) return "error";
  return "rotation";
}

export function sourcePoolStatus(member: PoolMember): PoolMemberStatus {
  if (member.serving.state !== "enabled" || member.serving.draining) return "disabled";
  return member.hasVerifiedModels ? "rotation" : "error";
}

export function localAccountValueInput(account: LocalAccount, now = Date.now(), observation = localAccountQuota(account, now, false)) {
  const economics = account.economics;
  const subscriptionEnd = observation.source ? observation.source.subscription_until_ms : account.subscription_until_ms;
  return {
    quota: account.quota, quotaStatus: observation.status,
    apiEquivalent: economics?.api_equivalent ?? null,
    purchaseCostMicroUsd: economics?.purchase_cost_micro_usd ?? null,
    usageIncomplete: economics?.usage_incomplete ?? false,
    ledgerKey: economics?.ledger_key ?? null,
    quotaWindowUsage: liveWeeklyUsage(economics?.quota_window_usage, now,
      !!(observation.readerFailure || observation.monitoring.error) || (subscriptionEnd ?? Infinity) <= now,
      needsLinkedQuota(account.method, account.quota) ? observation.source?.quota ?? null : undefined),
  } satisfies OwnerAccountValueInput;
}
