import { providerPayment } from "../accounts/providerFailure";
import { operationalStatusTone } from "../pool/poolStatus";

export type ConnectionStatusTone = "ready" | "warning" | "error" | "info" | "disabled" | "saved";
export type OperationalStatus = "rotation" | "quotaWait" | "unavailable" | "disabled";
export type AccountDisplayStatus = OperationalStatus | "cooldown" | "busy" | "draining" | "paymentRequired";
export type AccountQuotaStatus = "pending" | "refreshing" | "updated" | "failed" | "requires_reauth" | "not_available";

/** A required sign-in replaces the counters; it is never a second menu action. */
export function accountCardAccess(status: AccountQuotaStatus, canSignIn = false) {
  const showQuota = status !== "requires_reauth";
  return { showQuota, signIn: showQuota ? (canSignIn ? "menu" : null) : canSignIn ? "inline" : "status" } as const;
}

function indicator<Key extends string>(key: Key, tone: ConnectionStatusTone) {
  return { key, tone };
}

/** The indicator describes the connection, not its membership in a pool. */
export function accountConnectionStatus({ status, quotaStatus, failure, recoveryRequired, clientAuthRequired }: {
  status?: AccountDisplayStatus | undefined;
  quotaStatus?: AccountQuotaStatus | undefined;
  failure?: "monitoring" | "account" | undefined;
  recoveryRequired?: boolean;
  clientAuthRequired?: boolean;
}) {
  if (recoveryRequired) return indicator("recovering", "info");
  if (status && status !== "rotation" && status !== "quotaWait") return indicator(status, operationalStatusTone(status));
  if (failure && quotaStatus !== "refreshing") {
    return failure === "monitoring" ? indicator("failed", "warning") : indicator("unavailable", "error");
  }
  if (quotaStatus === "pending" || quotaStatus === "refreshing") return indicator(quotaStatus, "disabled");
  if (quotaStatus === "requires_reauth") return indicator(quotaStatus, "error");
  if (quotaStatus === "failed") return indicator(quotaStatus, "warning");
  if (clientAuthRequired) return indicator("clientAuthRequired", "warning");
  if (!status) return indicator("unchecked", "disabled");
  return indicator(status === "rotation" ? "ready" : status, operationalStatusTone(status));
}

type SourceStatusEvidence = {
  enabled: boolean;
  secretAvailable?: boolean;
  draining?: boolean;
  lastErrorCode?: string | null;
  catalogIssue?: { code: string; partial: boolean };
  operationalStatus?: OperationalStatus | undefined;
  catalogRefreshFailed?: boolean;
};
type SourceRuntimeStatus = {
  available: boolean;
  halfOpen: boolean;
  nextRetryAtMs: number | null;
  quotaWait?: boolean;
  capacityWait?: boolean;
  balanceWait?: boolean;
};

/** Older snapshots copied a single binding's catalog warning into lastErrorCode. */
export function sourceFailureCode(source: Pick<SourceStatusEvidence, "lastErrorCode" | "catalogIssue">) {
  const code = source.lastErrorCode?.trim();
  const issue = source.catalogIssue;
  if (issue?.partial) return issue.code.trim() === code ? undefined : code;
  return code || issue?.code.trim();
}

export function sourceStatus(source: SourceStatusEvidence, candidate?: SourceRuntimeStatus, nowMs?: number, enabled = source.enabled) {
  if (!enabled) return indicator("disabled", "disabled");
  if (source.secretAvailable === false) return indicator("keyMissing", "error");
  if (source.draining) return indicator("draining", "warning");
  const failure = sourceFailureCode(source);
  if (providerPayment(failure)
    || candidate?.available === false && candidate.balanceWait) return indicator("paymentRequired", "error");
  if (failure) return indicator("error", "error");
  if (candidate?.halfOpen) return indicator("recovering", "info");
  if (source.operationalStatus === "quotaWait"
    || candidate?.available === false && candidate.quotaWait
    || candidate?.nextRetryAtMs != null && nowMs !== undefined && candidate.nextRetryAtMs > nowMs) {
    return indicator("retryWait", "warning");
  }
  if (candidate?.available === false && candidate.capacityWait) return indicator("busy", "warning");
  if (source.operationalStatus === "unavailable") return indicator("unavailable", "error");
  if (source.catalogRefreshFailed || source.catalogIssue?.partial) return indicator("catalogRefreshFailed", "warning");
  return source.operationalStatus ? indicator("ready", "ready") : indicator("unchecked", "saved");
}

export function sourceCardTone(tone: ConnectionStatusTone, inPool: boolean): ConnectionStatusTone {
  return !inPool && tone === "ready" ? "saved" : tone;
}
