import type { AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import { accountCheckAccess, providerLimitCategory } from "@shared/accounts/providerFailure";
import { metadataIsStale, metadataObservation, quotaZeroState, sharedQuotaWaitLabel } from "@shared/quota/accountQuotaReference";
import type { LocalAccount } from "@/api/accounts/localAccounts";
import type { MessageKey } from "@/i18n/types";
import { savedAccountHealth, type ConnectionHealth } from "../connections/connectionHealth";
import type { localAccountQuota } from "./localAccountQuota";

export type LocalAccountStatusDetail = {
  label: MessageKey; code: string; method: AccountSignInMethod; observedAtMs: number | null;
};

const failureLabels = new Map<string, MessageKey>([
  ["upstream_unauthorized", "localAccounts.providerAccessRejected"],
  ["upstream_forbidden", "localAccounts.providerForbidden"],
  ["upstream_model_capacity", "localAccounts.modelBusy"],
  ["upstream_overloaded", "localAccounts.providerBusy"],
  ["upstream_rate_limited", "localAccounts.providerRateLimited"],
  ["models_rate_limited", "localAccounts.providerRateLimited"],
  ["quota_rate_limited", "localAccounts.providerRateLimited"],
  ["upstream_account_disabled", "localAccounts.providerAccountDisabled"],
  ["auth_requires_reauth", "localAccounts.signInRequired"],
  ["quota_timeout", "account.couldNotRefreshQuotas"],
  ["quota_transport", "account.couldNotRefreshQuotas"],
  ["models_transport", "sourceCatalog.refreshFailed"],
  ["models_timeout", "sourceCatalog.refreshFailed"],
  ["models_http_status", "sourceCatalog.refreshFailed"],
]);

function failureInfo(code: string): { label: MessageKey; quotaWait?: boolean } | undefined {
  const access = accountCheckAccess(code);
  if (access) {
    const label: MessageKey = `localAccounts.${access}`;
    return { label };
  }
  const limit = providerLimitCategory(code);
  if (limit === "billing_error") return { label: "localAccounts.providerBilling" };
  if (limit === "insufficient_balance") return { label: "localAccounts.providerBalance" };
  if (limit?.endsWith("_spend_limit")) return { label: "localAccounts.spendLimit" };
  if (limit) return { label: "localAccounts.quotaReached", quotaWait: true };
  const label = failureLabels.get(code);
  return label && { label };
}

export function accountRecovery(label: MessageKey): MessageKey {
  switch (label) {
    case "localAccounts.providerAccountDisabled": return "localAccounts.checkProvider";
    case "localAccounts.modelBusy":
    case "localAccounts.providerBusy":
    case "localAccounts.providerRateLimited": return "localAccounts.waitForProvider";
    case "localAccounts.providerForbidden":
    case "localAccounts.quotaForbidden":
    case "localAccounts.modelsForbidden": return "localAccounts.checkPermissions";
    case "localAccounts.quotaUnauthorized":
    case "localAccounts.modelsUnauthorized":
    case "localAccounts.providerAccessRejected":
      return "localAccounts.checkConnection";
    case "localAccounts.providerBilling": return "localAccounts.checkPayment";
    case "localAccounts.providerBalance":
    case "localAccounts.spendLimit": return "localAccounts.checkBilling";
    case "localAccounts.quotaReached": return "localAccounts.checkQuota";
    case "localAccounts.signInRequired": return "localAccounts.repeatSignIn";
    case "account.couldNotRefreshQuotas": return "localAccounts.quotaUnknown";
    case "sourceCatalog.refreshFailed": return "localAccounts.modelsUnknown";
    default: return "localAccounts.checkConnection";
  }
}

export function localAccountStatus(account: LocalAccount, quota: ReturnType<typeof localAccountQuota>, now: number): {
  health: ConnectionHealth; detail?: LocalAccountStatusDetail; quotaWait?: boolean;
} {
  const { monitoring, readerFailure: reader } = quota;
  const health = savedAccountHealth(account, monitoring);
  if (health.tone === "disabled" || health.state === "draining") return { health };
  const failure = monitoring.error ?? reader?.quota.error;
  const failureMethod = monitoring.error ? account.method : reader?.method ?? account.method;
  const signIn = account.state === "sign_in_required";
  if (signIn && !monitoring.accountCode && !failure) return { health };
  const code = signIn ? "auth_requires_reauth" : monitoring.accountCode || failure?.code;
  if (health.tone === "error" || health.state === "degraded" || code || failure) {
    const reason = code ? failureInfo(code) : undefined;
    const label = reason?.label ?? (health.tone === "ready" ? failure ? "account.couldNotRefreshQuotas" : "localAccounts.statusUnknown" : health.label);
    const detail: LocalAccountStatusDetail = {
      label, code: code && reason ? code : account.state === "sign_in_required"
        ? "auth_requires_reauth" : failure ? "quota_refresh_failed"
        : health.tone === "error" ? "account_unavailable" : "account_status_unknown",
      method: signIn || monitoring.accountCode ? account.method : failureMethod,
      observedAtMs: !signIn && code === failure?.code ? failure?.occurredAtMs ?? null : null,
    };
    return { health: { label, tone: health.tone === "error" ? "error" : "warning" }, detail, quotaWait: !!reason?.quotaWait };
  }
  if (account.pool_status === "rotation") return { health };
  if (account.method === "siwc" && account.pool_status === "waiting" && (account.siwc_retry_at_ms ?? 0) > now) {
    return { health: { label: "localAccounts.siwcQuotaWait", tone: "warning" }, quotaWait: true };
  }
  // A Codex counter is informational for SIWC. Only Excel shares its physical limit.
  const excel = !account.quota.limitReached && quota.source?.method === "excel_bps" ? quota.source : undefined;
  const snapshot = excel?.quota ?? account.quota;
  const subscriptionUntilMs = excel ? excel.subscription_until_ms : account.subscription_until_ms;
  const zero = quotaZeroState(snapshot, subscriptionUntilMs, now);
  if (snapshot.limitReached || zero) {
    const quotaWait = zero ? zero === "fresh" : !metadataIsStale(metadataObservation([snapshot.updatedAtMs], [subscriptionUntilMs]), now);
    const label: MessageKey = !quotaWait ? "account.awaitingRefresh"
      : excel ? `localAccounts.${sharedQuotaWaitLabel(snapshot, now) ?? "sharedQuotaWait"}` : "localAccounts.quotaReached";
    return { health: { label, tone: "warning" }, quotaWait };
  }
  return { health };
}
