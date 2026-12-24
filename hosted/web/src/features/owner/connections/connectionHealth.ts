import { accountConnectionStatus, sourceCardTone, sourceStatus, type ConnectionStatusTone } from "@shared/connections/connectionStatus";
import { accountQuotaMonitoring } from "@shared/quota/accountQuotaReference";
import { operationalStatusTone } from "@shared/pool/poolStatus";
import type { ObservedCatalog, SavedSource, Serving } from "@/api/connections/connections";
import type { LocalAccount } from "@/api/accounts/localAccounts";
import type { MessageKey } from "@/i18n/types";

export type ConnectionHealth = { tone: ConnectionStatusTone; label: MessageKey };

export function sourceHealth({ paused, revoked = false, draining = false, checked = false, inPool, catalog, catalogRefreshFailed = false }: {
  paused: boolean; revoked?: boolean; draining?: boolean | undefined; checked?: boolean; inPool: boolean;
  catalog?: ObservedCatalog | undefined; catalogRefreshFailed?: boolean | undefined;
}): ConnectionHealth {
  const { key, tone } = sourceStatus({
    enabled: !paused || draining, ...(revoked && { secretAvailable: false }), draining,
    operationalStatus: checked || catalog?.models.length ? "rotation" : undefined, catalogRefreshFailed,
  });
  switch (key) {
    case "keyMissing": return { tone, label: "connections.credentialRevoked" };
    case "disabled": return { tone, label: "connections.paused" };
    case "draining": return { tone, label: "sourceServing.draining" };
    case "catalogRefreshFailed": return { tone, label: "sourceCatalog.refreshFailed" };
    case "ready": return { tone: sourceCardTone(tone, inPool),
      label: inPool ? "connections.inPool" : "connections.sourceSaved" };
    case "unchecked": return { tone, label: catalog ? "sourceCatalog.empty" : "connections.sourceSaved" };
    default: return { tone, label: "common.unknown" };
  }
}

export function savedSourceHealth(source: SavedSource): ConnectionHealth {
  return sourceHealth({
    paused: source.serving != null && source.serving.state !== "enabled", draining: source.serving?.draining,
    revoked: source.credential_state === "revoked", checked: source.verified_models.length > 0,
    inPool: source.serving?.in_pool === true, catalog: source.observed_catalog, catalogRefreshFailed: source.catalog_refresh_failed,
  });
}

export function poolSourceHealth(serving: Serving, checked: boolean): ConnectionHealth {
  return sourceHealth({ paused: serving.state !== "enabled", draining: serving.draining, checked, inPool: serving.in_pool });
}

const localAccountLabels = {
  connected: "localAccounts.connected",
  identity_only: "localAccounts.identityOnly",
  sign_in_required: "localAccounts.signInRequired",
} as const;

export function savedAccountHealth(account: LocalAccount,
  monitoring = accountQuotaMonitoring(account.method, account.quota, account.last_error_code)
): ConnectionHealth & { state?: "draining" | "degraded" } {
  if (!account.enabled) return { label: "connections.disabled", tone: "disabled" };
  if (account.state === "sign_in_required") {
    return { label: localAccountLabels.sign_in_required, tone: accountConnectionStatus({ quotaStatus: "requires_reauth" }).tone };
  }
  if (account.in_pool && account.draining) return { state: "draining", label: "sourceServing.draining", tone: "warning" };
  if (account.pool_status === "disabled") return { label: "connections.paused", tone: "disabled" };
  if (account.health === "blocked" || account.health === "unhealthy" || account.pool_status === "error") {
    return { label: "localAccounts.accountUnavailable", tone: "error" };
  }
  if (monitoring.error) {
    return { label: "account.couldNotRefreshQuotas", tone: "warning" };
  }
  if (account.health === "degraded" && (!monitoring.ignoredPoll || monitoring.accountCode)) {
    return { state: "degraded", label: "localAccounts.refreshFailed", tone: "warning" };
  }
  if (account.pool_status === "waiting") return { label: "pool.rotation.waiting", tone: operationalStatusTone(account.pool_status) };
  return { label: localAccountLabels[account.state], tone: account.state === "connected" ? "ready" : "warning" };
}
