import { useMemo } from "react";
import { ControlError } from "@/api/control";
import { localAccountCardId } from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { changeSavedProxies, importSavedProxies, readSavedProxies } from "@/api/connections/savedProxies";
import { useWorkspaceLoad } from "@/components/WorkspacePending";
import { OwnerProxies } from "./OwnerProxies";
import type { useLocalAccountInventory } from "../accounts/useLocalAccountInventory";
import { useOwnerInventory } from "../connections/useOwnerInventory";

export const savedProxiesCacheKey = "connections:saved-proxies";

export function SavedProxies({ csrf, importOpen, onCloseImport, local }: {
  csrf: string; importOpen: boolean; onCloseImport: () => void;
  local?: Pick<ReturnType<typeof useLocalAccountInventory>, "inventory" | "refresh" | "refreshing" | "unavailable"> | undefined;
}) {
  const { inventory: entries, unavailable: failed, readError, refreshing, refresh, refreshSaved, forgetCached } =
    useOwnerInventory(readSavedProxies, { cacheKey: savedProxiesCacheKey, retainOnRejection: true, pollMs: 8000 });
  const items = local?.inventory?.items;
  useWorkspaceLoad(!!local && !items && !local.unavailable && !failed);
  const { proxies, accounts } = useMemo(() => {
    const bindings = new Map<string, string[]>();
    const accounts = (items ?? []).flatMap(account => {
      const proxyId = account.proxy_id;
      if (!proxyId) return [];
      const id = localAccountCardId(account);
      const ids = bindings.get(proxyId);
      if (ids) ids.push(id);
      else bindings.set(proxyId, [id]);
      return [{ id, name: account.label }];
    });
    const proxies = (entries ?? []).map(({ label, ...entry }) => ({
      ...entry, ...(label ? { label } : {}), assignedAccountIds: bindings.get(entry.id) ?? [],
    }));
    return { proxies, accounts };
  }, [entries, items]);
  async function mutate<T>(command: () => Promise<T>) {
    try {
      const result = await command();
      forgetCached();
      refreshSaved();
      return result;
    } catch (error) {
      if (!(error instanceof ControlError && error.code === "proxy_import_not_authorized"))
        redirectOnOwnerUnauthorized(error);
      // Read again when an upload's reply is lost. Importing the same URLs is safe to retry.
      if (!(error instanceof ControlError) || error.status === 503 || error.code === "proxy_in_use") refresh();
      throw error;
    }
  }
  return <OwnerProxies entries={proxies} accounts={local ? accounts : undefined}
    active importOpen={importOpen} onCloseImport={onCloseImport} storage={{
    ready: entries !== undefined, accountBindingsReady: !local || items !== undefined, failed, readError: readError?.key,
    refresh: { run: () => { refresh(); local?.refresh(); }, disabled: refreshing || local?.refreshing === true },
    import: text => mutate(() => importSavedProxies(csrf, text)),
    rename: (id, label) => mutate(() => changeSavedProxies(csrf, { action: "rename", id, label })),
    remove: ids => mutate(() => changeSavedProxies(csrf, { action: "remove", ids })),
  }} />;
}
