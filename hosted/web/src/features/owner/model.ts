import type { ModelFlag } from "../../api/memberModels";
import type { OwnerAccountPresentation } from "./accountPresentation";
import type { OwnerProxy } from "./proxyPresentation";
import { sourceEndpoint, sourceModelIds, validSourceConfiguration } from "./sourcePresentation";
import type { OwnerSourceConfiguration, OwnerSourcePresentation } from "./sourcePresentation";
import type { OwnerMemberSettings } from "./poolMemberSettings";
import { validMemberSettings } from "./poolMemberSettings";
import type { OwnerPoolActivity } from "./poolActivity";
import type { OwnerModelRules } from "./modelRules";
import { previewSignInMethods, type PreviewAccountMethod, type PreviewSignInMethod } from "./previewAccounts";
import { setPreviewQuotaLimit, type PreviewQuotaLimits, type PreviewQuotaWindow } from "./previewQuotaLimits";

export interface OwnerConnection {
  id: string; name: string; family: string; kind: "account" | "api";
  models: string[]; inPool: boolean; paused: boolean; trashed: boolean;
  trashedAtMs?: number;
  /** Browser preview only: null means the Desktop file did not establish a comparable identity. */
  desktopIdentity?: string | null;
  previewMethods?: readonly PreviewAccountMethod[];
  /** Method that produced the direct quota observation in the preview snapshot. */
  previewQuotaMethod?: PreviewSignInMethod;
  previewQuotaLimits?: PreviewQuotaLimits;
  account?: OwnerAccountPresentation;
  source?: OwnerSourcePresentation;
  modelPolicy?: { allowedModels: string[]; excludedModels: string[] };
}
export interface OwnerCustomer { id: string; name: string; status: string; keys: number }
export interface OwnerEvent { id: string; at: string; action: string; target: string }
export interface OwnerSnapshot { connections: OwnerConnection[]; customers: OwnerCustomer[]; events: OwnerEvent[]; proxies?: OwnerProxy[]; poolActivity?: OwnerPoolActivity; modelRules?: OwnerModelRules; modelDisplayOrder?: string[] }

export type ConnectionAction =
  | { type: "add"; connection: OwnerConnection }
  | { type: "selectPreviewMethod"; id: string; method: PreviewSignInMethod }
  | { type: "savePreviewQuotaLimit"; id: string; window: PreviewQuotaWindow; limit: number }
  | { type: "addMembers"; ids: string[] }
  | { type: "saveSource"; id: string; configuration: OwnerSourceConfiguration }
  | { type: "saveSourceModels"; id: string; changes: ModelFlag[] }
  | { type: "saveMember"; id: string; settings: OwnerMemberSettings }
  | { type: "pool" | "pause" | "restore"; id: string }
  | { type: "trash"; id: string; atMs: number }
  | { type: "purge"; ids: string[] }
  | { type: "move"; id: string; direction: -1 | 1 };

// Only the explicitly injected demo store calls this reducer. No admission,
// authentication or service-state claim is made without a future server adapter.
export function updateConnections(current: OwnerConnection[], action: ConnectionAction, nowMs = Date.now()): OwnerConnection[] {
  if (action.type === "selectPreviewMethod") {
    const item = current.find(item => item.id === action.id && item.kind === "account" && !item.trashed);
    const method = item?.previewMethods?.find(entry => entry.method === action.method);
    const route = previewSignInMethods[action.method].route;
    if (!item?.account || !method || item.account.route === route) return current;
    const next = { ...item, desktopIdentity: method.desktopIdentity ?? null, account: { ...item.account, route } };
    return current.map(entry => entry === item ? next : entry);
  }
  if (action.type === "saveSourceModels") {
    const source = current.find(item => item.id === action.id && item.kind === "api" && !item.trashed);
    if (!source || !action.changes.length) return current;
    const known = new Set(sourceModelIds(source.source, source.models));
    const excluded = new Set(source.modelPolicy?.excludedModels);
    for (const { model, allowed } of action.changes) {
      if (!known.has(model) || allowed !== excluded.has(model)) return current;
      if (allowed) excluded.delete(model);
      else excluded.add(model);
    }
    return current.map(item => item !== source ? item : {
      ...source, modelPolicy: { allowedModels: [], excludedModels: [...excluded].sort() },
    });
  }
  if (action.type === "saveMember") {
    if (!validMemberSettings(action.settings)) return current;
    const member = current.find(item => item.id === action.id);
    if (!member || member.kind !== "account" || !member.inPool || member.trashed) return current;
    const { allowedModels, excludedModels, paused, purchaseCostMicroUsd } = action.settings;
    return current.map(item => item !== member ? item : {
      ...item, paused,
      modelPolicy: { allowedModels: [...allowedModels], excludedModels: [...excludedModels] },
      account: {
        plan: null, route: null, quota: { primary: null, secondary: null }, quotaStatus: "pending",
        subscriptionUntilMs: null, apiEquivalent: null, quotaWindowUsage: null,
        ...item.account, purchaseCostMicroUsd,
      },
    });
  }
  if (action.type === "addMembers") {
    const ids = new Set(action.ids);
    let changed = false;
    const next = current.map(item => {
      if (!ids.has(item.id) || item.inPool || item.trashed) return item;
      changed = true;
      return { ...item, inPool: true };
    });
    return changed ? next : current;
  }
  if (action.type === "saveSource") {
    if (!validSourceConfiguration(action.configuration)) return current;
    const previous = current.find(item => item.id === action.id);
    if (previous && (previous.kind !== "api" || previous.trashed)) return current;
    const { name, baseUrl, wireApi } = action.configuration;
    const previousSource = previous?.source;
    const sameRoute = previousSource && sourceEndpoint(previousSource.baseUrl) === sourceEndpoint(baseUrl)
      && previousSource.wireApi === wireApi;
    const connection: OwnerConnection = {
      ...(previous ?? { id: action.id, kind: "api", family: "connections.apiProvider", inPool: false, paused: false, trashed: false }),
      name: name.trim(), models: sameRoute ? previous?.models ?? [] : [],
      source: sameRoute ? previousSource : { baseUrl, wireApi, resolvedProtocolBindings: [], providerStats: null },
    };
    return previous ? current.map(item => item.id === action.id ? connection : item) : [...current, connection];
  }
  if (action.type === "add") return [...current, { ...action.connection, inPool: false, paused: false, trashed: false }];
  if (action.type === "purge") {
    const ids = new Set(action.ids);
    const remaining = current.filter(item => !item.trashed || !ids.has(item.id));
    return remaining.length === current.length ? current : remaining;
  }
  if (action.type === "move") {
    const positions = current.flatMap((item, index) => item.inPool && !item.trashed ? [index] : []);
    const index = current.findIndex(item => item.id === action.id);
    const poolIndex = positions.indexOf(index);
    if (poolIndex < 0) return current;
    const target = positions[poolIndex + action.direction];
    if (target === undefined) return current;
    const copy = [...current];
    [copy[index], copy[target]] = [copy[target]!, copy[index]!];
    return copy;
  }
  const item = current.find(entry => entry.id === action.id);
  if (!item || item.trashed !== (action.type === "restore")) return current;
  let next: OwnerConnection;
  if (action.type === "savePreviewQuotaLimit") next = setPreviewQuotaLimit(item, action.window, action.limit, nowMs);
  else if (action.type === "trash") next = { ...item, trashed: true, trashedAtMs: action.atMs, inPool: false };
  else if (action.type === "restore") {
    const { trashedAtMs, ...restored } = item;
    next = { ...restored, trashed: false, inPool: false };
  } else if (action.type === "pool") next = { ...item, inPool: !item.inPool };
  else next = { ...item, paused: !item.paused };
  return next === item ? current : current.map(entry => entry === item ? next : entry);
}
