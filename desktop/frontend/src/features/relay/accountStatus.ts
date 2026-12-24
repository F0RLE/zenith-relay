import type { AccountSummary, CandidateRuntimeSnapshot, OperationalStatus } from "./api/types";
import type { MessageKey } from "@/i18n/contract";
import { accessMode, catalog, catalogConnection, credentials, limit, refresh, restore, signIn, storage, update } from "@relay/request-recovery";
import { accountCheckAccess } from "@shared/accounts/providerFailure";
import { providerLimit } from "./providerLimits";
import { accountCardAccess, accountConnectionStatus, type AccountDisplayStatus, type AccountQuotaStatus, type ConnectionStatusTone } from "@shared/connections/connectionStatus";
import { fullQuotaBasisPoints, quotaComplement, quotaReserveReached } from "@shared/quota/quota";
import { visibleQuotaLimit } from "@shared/quota/quotaLimitControls";
import { poolStatusRank } from "@shared/pool/poolStatus";
import { accountQuotaMonitoring, hasOwnQuotaMonitoring, sharedQuotaWaitLabel } from "@shared/quota/accountQuotaReference";

export { operationalStatusTone } from "@shared/pool/poolStatus";

function accountCardQuotaStatus(account: AccountSummary) {
  if (account.oauthClientKind === "siwc" && !account.recoveryRequired
    && account.credentialDiagnostics?.recovery === "sign_in") return "requires_reauth";
  return accountQuotaRefreshState(account);
}

export function canDisplayAccountQuota(account: AccountSummary): boolean {
  return account.authState.state === "active" && account.secretAvailable
    && !account.recoveryRequired && accountCardAccess(accountCardQuotaStatus(account)).showQuota;
}

const terminalBlockReasons = new Set([
  "disabled",
  "secret_unavailable",
  "proxy_unavailable",
  "auth_error",
  "checkpoint",
  "captcha",
  "subscription_forbidden",
  "account_unhealthy",
]);

type RuntimeWaitStatus = "quotaWait" | "cooldown" | "busy" | "paymentRequired";
export type MemberDisplayStatus = AccountDisplayStatus;

/** Presentation groups only; dispatch priority stays owned by the scheduler. */
export function compareOperationalStatus(left: OperationalStatus, right: OperationalStatus) {
  return poolStatusRank(left) - poolStatusRank(right);
}

/** A bare unavailable preview does not imply a specific wait. */
export function candidateWaitStatus(candidate?: CandidateRuntimeSnapshot): RuntimeWaitStatus | undefined {
  if (candidate?.available !== false) return undefined;
  if (candidate.balanceWait) return "paymentRequired";
  if (candidate.quotaWait) return "quotaWait";
  if (candidate.nextRetryAtMs != null) return "cooldown";
  return candidate.capacityWait ? "busy" : undefined;
}

/** Runtime waits narrow readiness without hiding account-owned blocking states. */
export function accountDisplayStatus(account: AccountSummary, candidate?: CandidateRuntimeSnapshot): MemberDisplayStatus {
  if (!account.enabled) return "disabled";
  if (account.draining) return "draining";
  if (account.operationalStatus === "disabled") return "disabled";
  if (!account.secretAvailable || account.proxyAvailable === false || account.recoveryRequired
    || requiresAccountReauthentication(account) || account.authState.state === "error"
    || account.health === "unhealthy" || account.health === "blocked") return "unavailable";
  if (account.routingBlockReason && account.routingBlockReason !== "quota_exhausted"
    && account.routingBlockReason !== "not_in_pool") return "unavailable";
  const wait = candidateWaitStatus(candidate);
  if (wait) return wait;
  // A fresh scheduler read can arrive before the account summary refresh.
  if (candidate?.available && account.inPool && !account.routeInactive && account.operationalStatus === "quotaWait"
    && !account.routingBlockReason && !account.quota.limitReached) return "rotation";
  return account.operationalStatus;
}

/** Shared display state for account cards and the pool picker. */
export function accountStatusPresentation(account: AccountSummary, candidate?: CandidateRuntimeSnapshot,
  reader?: AccountSummary | null, nowMs = Date.now()) {
  const status = accountDisplayStatus(account, candidate);
  const source = reader ?? account;
  const matches = source.id === (account.quotaLimitSourceAccountId ?? account.id);
  const limits = (account.quotaLimitControls ?? []).flatMap(control =>
    visibleQuotaLimit(control, matches, nowMs) ?? []);
  const waiting = status === "quotaWait" && !candidate?.linkedQuotaWait;
  const runtimeWait = candidate?.available === false && candidate.quotaWait;
  const retryAtMs = runtimeWait ? candidate.nextRetryAtMs : null;
  const exhausted = account.quota.limitReached || account.routingBlockReason === "quota_exhausted";
  // A manual limit can cause a wait, but never schedules a provider retry.
  const localWait = waiting && retryAtMs == null && !exhausted && limits.some(limit => limit.basisPoints < fullQuotaBasisPoints);
  const manualLimit = localWait && limits.some(limit => limit.fresh && limit.slot
    && quotaReserveReached(quotaComplement(limit.basisPoints), source.quota[limit.slot]?.availableBasisPoints));
  const siwcLimit = waiting && account.oauthClientKind === "siwc" && !localWait && (runtimeWait || exhausted) ? { retryAtMs } : null;
  const sharedLimit = status === "quotaWait" && candidate?.linkedQuotaWait && account.oauthClientKind === "siwc"
    && reader?.oauthClientKind === "excel_bps" && !reader.quota.error
    && (reader.subscription.activeUntilMs == null || reader.subscription.activeUntilMs > nowMs)
    ? sharedQuotaWaitLabel(reader.quota, nowMs) : null;
  const quotaStatus = accountCardQuotaStatus(account);
  const errorCode = currentAccountErrorCode(account);
  const monitoringError = errorCode?.startsWith("models_")
    || (quotaStatus === "failed" && errorCode === account.quota.error?.code.trim());
  const recoveryRequired = Boolean(account.recoveryRequired);
  const clientAuthRequired = account.clientAuthStatus === "login_required";
  const { tone } = accountConnectionStatus({
    status, quotaStatus, recoveryRequired, clientAuthRequired,
    failure: errorCode ? (monitoringError ? "monitoring" : "account") : undefined,
  });
  const displayedErrorCode = recoveryRequired || quotaStatus === "refreshing" ? null : errorCode;
  return {
    status, tone, quotaStatus, recoveryRequired, clientAuthRequired, errorCode, siwcLimit, limits,
    statusLabelKey: `pool.memberStatus.${siwcLimit ? "siwcQuotaWait" : manualLimit ? "quotaLimitReached" : sharedLimit ?? status}` as const,
    displayedErrorCode,
    issueLabelKey: displayedErrorCode && !monitoringError && accountCardAccess(quotaStatus).showQuota
      ? "accounts.connectionError" as const : null,
    quotaStatusLabelKey: quotaStatus === "updated" || quotaStatus === "not_available"
      ? null : `accounts.quotaRefreshStatus.${quotaStatus}` as const,
  };
}

export function transientCandidateTone(
  candidate: CandidateRuntimeSnapshot | undefined,
  nowMs: number,
  includeCooldown: boolean,
): "warning" | "info" | null {
  if (candidate?.halfOpen) return "info";
  if (includeCooldown && candidate?.nextRetryAtMs != null && candidate.nextRetryAtMs > nowMs) {
    return "warning";
  }
  return null;
}

/** Only a ready card can be narrowed by a recovery probe or individual model retries. */
export function cardIndicatorTone(
  tone: ConnectionStatusTone,
  candidate: CandidateRuntimeSnapshot | undefined,
  nowMs: number,
  hasModelRetries: boolean,
): ConnectionStatusTone {
  if (tone !== "ready") return tone;
  return transientCandidateTone(candidate, nowMs, false) ?? (hasModelRetries ? "warning" : tone);
}

export function isCodexOauthAccountEligible(account: AccountSummary) {
  return account.oauthClientKind === "codex" && !account.draining
    && canLaunchCodexAccount(account) && ["active", "degraded_access_only"].includes(account.authState.state);
}

function requiresAccountReauthentication(account: Pick<AccountSummary, "authState" | "routingBlockReason">) {
  return account.routingBlockReason === "reauth_required" || (
    account.authState.state === "requires_reauth"
    && account.authState.reason !== "reused_refresh_token"
  );
}

/**
 * Launching ChatGPT directly needs a usable local credential and a healthy
 * account state. Pool membership and a temporary quota wait do not prevent a
 * direct launch, but terminal account failures do.
 */
export function canLaunchCodexAccount(account: Pick<AccountSummary, "oauthClientKind" | "enabled" | "secretAvailable" | "proxyAvailable" | "authState" | "routingBlockReason" | "clientAuthStatus" | "health" | "recoveryRequired">) {
  if (account.recoveryRequired) return false;
  if (account.oauthClientKind === "excel_bps" || account.oauthClientKind === "siwc") return false;
  if (!account.enabled || !account.secretAvailable || account.proxyAvailable === false || requiresAccountReauthentication(account)) return false;
  if (account.clientAuthStatus === "login_required") return false;
  if (account.authState.state === "error" || account.health === "unhealthy" || account.health === "blocked") return false;
  return !terminalBlockReasons.has(account.routingBlockReason ?? "");
}

/** A rejected model request can warrant another sign-in without proving the grant is revoked. */
export function shouldOfferSiwcSignIn(account: AccountSummary) {
  return account.oauthClientKind === "siwc" && !account.routeInactive
    && account.secretAvailable && account.proxyAvailable !== false && !account.recoveryRequired
    && account.authState.state === "error" && account.lastErrorCode === "models_unauthorized";
}

/** A selected route's sign-in requirement always takes precedence over monitoring. */
export function accountQuotaRefreshState(account: Pick<AccountSummary, "oauthClientKind" | "authState" | "routingBlockReason" | "quota" | "quotaRefreshStatus">): AccountQuotaStatus {
  if (requiresAccountReauthentication(account)) return "requires_reauth";
  if (!hasOwnQuotaMonitoring(account.oauthClientKind, account.quota)) return "not_available";
  const status = account.quotaRefreshStatus ?? (
    account.quota.error
      ? "failed"
      : account.quota.updatedAtMs != null
        ? "updated"
        : "pending"
  );
  return status;
}

export function currentAccountErrorCode(account: AccountSummary) {
  if (requiresAccountReauthentication(account)) {
    return account.authState.reason ? `auth_${account.authState.reason}` : "auth_requires_reauth";
  }
  const { error, accountCode: accountError } = accountQuotaMonitoring(account.oauthClientKind, account.quota, account.lastErrorCode);
  const quotaError = error?.code.trim();
  if (accountError && (account.operationalStatus === "unavailable" || accountError.startsWith("models_") || accountError === "siwc_plan_use_disabled")) return accountError;
  if (account.quotaRefreshStatus === "failed" && quotaError) return quotaError;
  if (account.operationalStatus !== "unavailable") return null;
  // Route or capacity blocks do not necessarily indicate an account failure.
  return accountError || quotaError || (account.routingBlockReason === "subscription_expired" ? null : account.routingBlockReason) || null;
}

function accountIssue(title: MessageKey, hint?: MessageKey) {
  return { title, hint };
}

// Account checks have no usage row. Import only the relevant groups from the core catalog.
const accountActions = { accessMode, catalog, catalogConnection, credentials, limit, refresh, restore, signIn, storage, update };
const actionNames = Object.keys(accountActions) as (keyof typeof accountActions)[];

export function checkAction(code: string) {
  return actionNames.find(key => accountActions[key].includes(code));
}

export function accountErrorDetails(code: string) {
  const reason = code.trim().toLowerCase();
  const signInHint = "accounts.recovery.signIn";
  if (reason === "credential_persist_failed") return accountIssue("usage.errorCategories.account_token_persistence", "usage.recovery.storage");
  if (reason === "credential_refresh_retryable") return accountIssue("usage.errorCategories.account_refresh", "usage.recovery.refresh");
  if (reason === "siwc_rotation_store_unavailable" || reason === "account_credential_store_unavailable")
    return accountIssue("accounts.errors.rotationStorageUnavailable", "accounts.recovery.storage");
  if (reason === "account_rotation_recovery_required") return accountIssue("accounts.errors.tokenRotationRecovery", "usage.recovery.signIn");
  const access = accountCheckAccess(reason);
  if (access) {
    const title = reason.startsWith("quota_") ? `accounts.errors.${access}` : `usage.errorCategories.${reason}`;
    return { title, hint: access.endsWith("Forbidden") ? "accounts.recovery.permissions" : "usage.recovery.credentials" };
  }
  if (reason === "models_endpoint_not_found") return accountIssue("accounts.errors.modelsEndpointNotFound");
  if (reason === "models_http_status") return accountIssue("accounts.importFailureReasons.modelsHttpStatus");
  if (reason === "models_timeout") return accountIssue("accounts.errors.modelsTimeout", "accounts.recovery.models");
  if (reason === "models_transport") return accountIssue("accounts.errors.modelsConnection", "accounts.recovery.models");
  const action = checkAction(reason);
  if (action) return { title: `usage.errorCategories.${reason}`, hint: `usage.recovery.${action}` satisfies MessageKey };
  if (/token_rotation_recovery_required|siwc_rotation_(outcome_unknown|checkpoint_invalid|recovery_required)/.test(reason))
    return accountIssue("accounts.errors.tokenRotationRecovery");
  if (reason === "siwc_plan_use_disabled") return accountIssue("accounts.errors.siwcPlanUseDisabled");
  if (/reused_refresh_token|refresh_token_reused/.test(reason)) return accountIssue("accounts.errors.reusedRefreshToken", "usage.recovery.refresh");
  if (/expired_refresh_token|refresh_token_expired/.test(reason)) return accountIssue("accounts.errors.expiredRefreshToken", signInHint);
  if (/invalidated_refresh_token|refresh_token_invalidated|token_invalidated/.test(reason)) return accountIssue("accounts.errors.invalidatedRefreshToken", signInHint);
  if (/invalid_grant/.test(reason)) return accountIssue("accounts.errors.invalidGrant", signInHint);
  if (/requires_reauth|refresh_token/.test(reason)) return accountIssue("accounts.errors.requiresReauth", signInHint);
  if (/verification|verify.*account|phone|^checkpoint$|^captcha$/.test(reason)) return accountIssue("accounts.errors.verificationRequired", "usage.recovery.verify");
  if (/credential|secret/.test(reason)) return accountIssue("accounts.errors.credentialsMissing", "accounts.recovery.storage");
  if (reason === "upstream_invalid_workspace") return accountIssue("usage.errorCategories.upstream_invalid_workspace", signInHint);
  if (reason === "upstream_forbidden" || reason === "upstream_account_disabled") return accountIssue(`usage.errorCategories.${reason}`, "usage.recovery.access");
  if (/deactivated|disabled.*workspace|workspace.*(?:disabled|expired|terminated)|forbidden|blocked/.test(reason))
    return accountIssue("accounts.errors.blocked", "usage.recovery.access");
  if (/rate.?limit|too_many/.test(reason)) return accountIssue("accounts.errors.rateLimited", "usage.recovery.limit");
  if (reason === "quota_timeout") return accountIssue("accounts.errors.quotaTimeout", "accounts.recovery.quota");
  if (reason === "quota_transport") return accountIssue("accounts.errors.quotaConnection", "accounts.recovery.quota");
  if (/timeout/.test(reason)) return accountIssue("accounts.errors.connectionTimeout", "accounts.connectionErrorHint");
  if (/transport|network|connect|proxy/.test(reason)) return accountIssue("accounts.errors.connection", "accounts.connectionErrorHint");
  if (reason.startsWith("models_")) return accountIssue("accounts.errors.models", "accounts.recovery.models");
  if (reason === "quota_exhausted" || reason === "upstream_quota_exhausted") return accountIssue("accounts.errors.quotaExhausted", "usage.recovery.quota");
  const budget = providerLimit(reason);
  if (budget) return budget;
  if (/quota/.test(reason)) return accountIssue("accounts.errors.quota", "accounts.recovery.quota");
  if (/auth_error|unauthorized|authentication/.test(reason)) return accountIssue("accounts.errors.authorization", signInHint);
  if (/response|parse|decode|malformed/.test(reason)) return accountIssue("accounts.errors.invalidResponse", "accounts.recovery.check");
  return accountIssue("accounts.errors.unknown", "accounts.recovery.check");
}

export function accountErrorTranslationKey(code: string) {
  return accountErrorDetails(code).title;
}
