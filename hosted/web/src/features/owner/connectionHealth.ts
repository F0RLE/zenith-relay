import { accountConnectionStatus, sourceStatus, type ConnectionStatusTone } from "../../../../../shared/frontend/connectionStatus";
import type { ObservedCatalog, SavedSource, Serving } from "../../api/connections";
import type { MessageKey } from "../../i18n/types";
import type { OwnerConnection } from "./model";
import { previewMethodForRoute } from "./previewAccounts";

type ConnectionHealth = { tone: ConnectionStatusTone; label: MessageKey };
const accountLabels: Partial<Record<ReturnType<typeof accountConnectionStatus>["key"], MessageKey>> = {
  ready: "connections.accountChecked",
  disabled: "connections.suspended",
  pending: "connections.healthUnchecked",
  unchecked: "connections.healthUnchecked",
  refreshing: "account.refreshingQuotas",
  failed: "account.couldNotRefreshQuotas",
  requires_reauth: "account.signInAgain",
};

export function ownerConnectionHealth(connection: OwnerConnection): ConnectionHealth {
  if (connection.kind === "api") {
    return sourceHealth({ paused: connection.paused, catalog: connection.source?.observedCatalog });
  }
  const account = connection.account;
  const quotaStatus = connection.previewQuotaMethod && connection.previewQuotaMethod !== previewMethodForRoute(account?.route)
    ? undefined : account?.quotaStatus;
  const { key, tone } = accountConnectionStatus({
    status: connection.paused ? "disabled" : quotaStatus === "updated" ? "rotation" : undefined,
    quotaStatus,
  });
  return { tone, label: accountLabels[key] ?? "common.unknown" };
}

function sourceHealth({ paused, revoked = false, draining = false, checked = false, catalog, catalogRefreshFailed = false }: {
  paused: boolean; revoked?: boolean; draining?: boolean | undefined; checked?: boolean;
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
    case "ready": return { tone, label: checked ? "connections.sourceChecked" : "sourceCatalog.received" };
    case "unchecked": return { tone, label: catalog ? "sourceCatalog.empty" : "connections.healthUnchecked" };
    default: return { tone, label: "common.unknown" };
  }
}

export function savedSourceHealth(source: SavedSource): ConnectionHealth {
  return sourceHealth({
    paused: source.serving != null && source.serving.state !== "enabled", draining: source.serving?.draining,
    revoked: source.credential_state === "revoked", checked: source.verified_models.length > 0,
    catalog: source.observed_catalog, catalogRefreshFailed: source.catalog_refresh_failed,
  });
}

export function poolSourceHealth(serving: Serving, checked: boolean): ConnectionHealth {
  return sourceHealth({ paused: serving.state !== "enabled", draining: serving.draining, checked });
}
