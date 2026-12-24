import { accountQuotaMonitoring, needsLinkedQuota, selectQuotaReference } from "@shared/quota/accountQuotaReference";
import type { AccountQuotaStatus } from "@shared/connections/connectionStatus";
import type { LocalAccount } from "@/api/accounts/localAccounts";

export function localAccountQuota(account: LocalAccount, nowMs: number, refreshing: boolean) {
  // A rejected access-only grant can still be "connected" until its expiry.
  // A refreshable rejection is degraded, not a request for a new login.
  const rejected = account.state === "connected" && account.health === "unhealthy"
    && account.last_error_code === "upstream_unauthorized" && !account.token_renewing;
  const requiresSignIn = account.state === "sign_in_required" || rejected;
  const monitoring = accountQuotaMonitoring(account.method, account.quota, account.last_error_code);
  const readers = account.linked_quota_readers?.filter(reader =>
    reader.access_only_expires_at_ms == null || nowMs < reader.access_only_expires_at_ms) ?? [];
  const selected = account.state === "connected" && needsLinkedQuota(account.method, account.quota)
    ? selectQuotaReference(readers, account.quota_limit_controls, nowMs, reader => !reader.display_eligible ? undefined : {
      method: reader.method, quota: reader.quota, subscriptionUntilMs: reader.subscription_until_ms,
      pinned: reader.method === account.quota_limit_source?.method,
    }) : undefined;
  const { reference, source } = selected ?? {};
  const readerFailure = source?.quota.error ? source
    : !source && account.method === "siwc" && account.state === "connected" && !monitoring.own
      ? readers.find(reader => reader.quota.error) : undefined;
  const reported = (monitoring.own && account.quota.updatedAtMs != null)
    || readers.some(reader => reader.quota.updatedAtMs != null && !reader.quota.error);
  const status: AccountQuotaStatus = requiresSignIn ? "requires_reauth"
    : !readers.length && !monitoring.own && !monitoring.error ? "not_available"
    : refreshing ? "refreshing" : monitoring.error || readerFailure ? "failed"
    : reference || reported ? "updated" : "pending";
  const ownQuota = monitoring.ignoredPoll ? { ...account.quota, error: null } : account.quota;
  return {
    reference, source, monitoring, readerFailure,
    // Only the windows are a reference for the selected sign-in.
    quota: reference ? { ...ownQuota, primary: reference.quota.primary, secondary: reference.quota.secondary,
      supplemental: reference.quota.supplemental ?? [] } : ownQuota,
    status,
    canRefreshQuota: !requiresSignIn && (account.method === "siwc" ? readers.length > 0 : account.state === "connected"),
  };
}
