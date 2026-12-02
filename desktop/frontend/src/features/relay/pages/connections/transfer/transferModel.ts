import type { AccountExportFormat, AccountSummary, ImportSession } from "../../../api/types";
import { accountRouteConnections } from "../../../accountRoutes";
import { canAccountJoinPool } from "../../../poolMembership";

// Same limit as MAX_ACCOUNT_EXPORT_ITEMS in relay-core.
export const maxExportConnections = 256;

const exportFormats: { value: AccountExportFormat; label: string; multiple: boolean }[] = [
  { value: "zenith", label: "Zenith", multiple: true },
  { value: "sub2api", label: "sub2api", multiple: true },
  { value: "cockpit", label: "Cockpit Tools", multiple: true },
  { value: "cpa", label: "CLIProxyAPI", multiple: false },
  { value: "9router", label: "9router", multiple: true },
  { value: "codex", label: "Codex", multiple: false },
  { value: "axon_hub", label: "AxonHub", multiple: false },
  { value: "codex_manager", label: "Bulk JSON", multiple: true },
];

export function compatibleFormats(selected: readonly AccountSummary[]) {
  if (!selected.length) return [];
  const kinds = new Set(selected.map((account) => account.oauthClientKind));
  return exportFormats.filter(({ value, multiple }) =>
    (multiple || selected.length === 1)
    && (!kinds.has("siwc") || value === "zenith")
    && (!kinds.has("excel_bps") || value === "zenith" || value === "sub2api"));
}

export function exportGroups(ids: readonly string[], accounts: readonly AccountSummary[]) {
  const byId = new Map(accounts.map((account) => [account.id, account]));
  const seen = new Set<string>();
  return ids.flatMap((id) => {
    const account = byId.get(id);
    if (!account || seen.has(id)) return [];
    const connections = accountRouteConnections(account, accounts).filter((connection) => {
      if (seen.has(connection.id)) return false;
      seen.add(connection.id);
      return true;
    });
    const peers = new Map<AccountSummary["oauthClientKind"], string[]>();
    for (const connection of connections) {
      const ids = peers.get(connection.oauthClientKind);
      if (ids) ids.push(connection.id);
      else peers.set(connection.oauthClientKind, [connection.id]);
    }
    const ordinals = new Map<string, number>();
    for (const ids of peers.values()) {
      if (ids.length > 1) ids.sort().forEach((id, index) => ordinals.set(id, index + 1));
    }
    return [{ account, connections, ordinals }];
  });
}

export type ExportGroup = ReturnType<typeof exportGroups>[number];
export type ImportRow = ImportSession["preview"]["rows"][number];
export const isImportable = (row: ImportRow) => row.selectable && row.status !== "invalid"
  && (!row.existing || row.restoreNotes || (row.oauthClientKind !== "siwc"
    && (row.sourceName !== "zenith" || row.authMode === "api_key")));
export const defaultImportIds = (session?: ImportSession) =>
  session?.preview.rows.filter((row) => isImportable(row) && row.defaultSelected).map((row) => row.itemId) ?? [];

export function importGroups(rows: readonly ImportRow[]) {
  const groups = new Map<string, ImportRow[]>();
  for (const row of rows) {
    const key = row.bundleRoute ? `bundle:${row.bundleRoute.group}` : row.itemId;
    const group = groups.get(key);
    if (group) group.push(row);
    else groups.set(key, [row]);
  }
  return Array.from(groups, ([key, methods]) => ({
    key, methods, account: methods.find((row) => row.bundleRoute?.selected) ?? methods[0]!,
  }));
}

export function importSelection(rows: readonly ImportRow[], ids: readonly string[], fileProxies?: boolean) {
  const checked = new Set(ids);
  const selected = rows.filter((row) => isImportable(row) && checked.has(row.itemId));
  const newConnections = selected.filter((row) => !row.restoreNotes);
  const hasFileProxy = newConnections.some((row) => Boolean(row.bundleProxyEndpoint));
  return {
    ids: selected.map((row) => row.itemId),
    pool: new Set(newConnections.filter((row) => (!row.bundleRoute || row.bundleRoute.selected) && row.oauthClientKind !== "siwc"
      && row.oauthClientKind !== "codex" && (row.authMode === "api_key" || canAccountJoinPool(row))).map((row) => row.itemId)),
    localProxy: new Set(newConnections.filter((row) => !row.existing && row.authMode !== "api_key"
      && !(fileProxies && row.bundleProxyEndpoint)).map((row) => row.itemId)),
    hasFileProxy,
    needsProxyChoice: newConnections.some((row) => !row.existing && Boolean(row.bundleProxyEndpoint)),
  };
}
