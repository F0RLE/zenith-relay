export type ConnectionStatusTone = "ready" | "warning" | "error" | "info" | "disabled";
export type OperationalStatus = "rotation" | "quotaWait" | "unavailable" | "disabled";
export type AccountDisplayStatus = OperationalStatus | "cooldown" | "busy" | "draining";
export type AccountQuotaStatus = "pending" | "refreshing" | "updated" | "failed" | "requires_reauth" | "not_available";

function indicator<Key extends string>(key: Key, tone: ConnectionStatusTone) {
  return { key, tone };
}

export function operationalStatusTone(status: OperationalStatus): Exclude<ConnectionStatusTone, "info"> {
  if (status === "rotation") return "ready";
  if (status === "quotaWait") return "warning";
  if (status === "unavailable") return "error";
  return "disabled";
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
  if (status === "disabled" || status === "draining") return indicator(status, "disabled");
  if (status === "unavailable") return indicator(status, "error");
  if (status === "cooldown" || status === "busy") return indicator(status, "warning");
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
  operationalStatus?: OperationalStatus | undefined;
  catalogRefreshFailed?: boolean;
};
type SourceRuntimeStatus = {
  available: boolean;
  halfOpen: boolean;
  nextRetryAtMs: number | null;
  quotaWait?: boolean;
  capacityWait?: boolean;
};

export function sourceStatus(source: SourceStatusEvidence, candidate?: SourceRuntimeStatus, nowMs?: number, enabled = source.enabled) {
  if (!enabled) return indicator("disabled", "disabled");
  if (source.secretAvailable === false) return indicator("keyMissing", "error");
  if (source.draining) return indicator("draining", "warning");
  if (source.lastErrorCode?.trim()) return indicator("error", "error");
  if (candidate?.halfOpen) return indicator("recovering", "info");
  if (source.operationalStatus === "quotaWait"
    || candidate?.available === false && candidate.quotaWait
    || candidate?.nextRetryAtMs != null && nowMs !== undefined && candidate.nextRetryAtMs > nowMs) {
    return indicator("retryWait", "warning");
  }
  if (candidate?.available === false && candidate.capacityWait) return indicator("busy", "warning");
  if (source.operationalStatus === "unavailable") return indicator("unavailable", "error");
  if (source.catalogRefreshFailed) return indicator("catalogRefreshFailed", "warning");
  return source.operationalStatus ? indicator("ready", "ready") : indicator("unchecked", "disabled");
}
