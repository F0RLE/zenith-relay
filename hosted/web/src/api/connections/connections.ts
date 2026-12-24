import { isHostedModelId, isSortedHostedModelIds, maxHostedSourceModels } from "@shared/hosted/hostedModels";
import { modelIdKey } from "@shared/models/modelCatalog";
import { control, isUnixMillis as timestamp, isUuid, record } from "../control";
import { postOwnerOperation } from "../owner/ownerSession";
import { qualifiedSourceEndpoint } from "./sourceIntake";
import { isNonnegativeI64 } from "../wireDecimal";

export type Serving = {
  revision: string;
  state: "enabled" | "paused" | "trashed";
  in_pool: boolean;
  draining: boolean;
};
export const servingActions = ["pause", "resume", "park", "trash", "restore", "remove"] as const;
export type ServingChange = {
  expected_revision: string;
  operation_id: string;
  action: typeof servingActions[number];
};

export type ObservedCatalog = {
  models: string[];
  revision: string;
  observed_at_ms?: number;
  changes?: { at_ms: number; added: string[]; removed: string[] };
};

export interface SavedSource {
  id: string;
  label: string | null;
  credential_state: "stored" | "revoked";
  proxy_bound: boolean;
  verified_models: string[];
  serving: Serving | null;
  trashed_at_ms?: number;
  endpoint?: string;
  declared_models?: string[];
  observed_catalog?: ObservedCatalog;
  catalog_refresh_failed?: true;
}
export interface ConnectionPage { items: SavedSource[]; next_after: string | null }
export type ConnectionView = "api" | "proxies" | "trash";
const invalid = (): never => { throw new Error("Invalid connection inventory"); };
const sortedSourceModels = (value: unknown): value is string[] => isSortedHostedModelIds(value, maxHostedSourceModels);

function parseObservedCatalog(value: unknown): ObservedCatalog {
  if (!record(value) || !isNonnegativeI64(value.revision) || value.revision === "0"
    || !sortedSourceModels(value.models)) return invalid();
  const result: ObservedCatalog = { models: value.models, revision: value.revision };
  if (value.observed_at_ms !== undefined) {
    if (!timestamp(value.observed_at_ms)) return invalid();
    result.observed_at_ms = value.observed_at_ms;
  }
  if (value.changes !== undefined) {
    const change = value.changes;
    if (!record(change) || !timestamp(change.at_ms) || result.observed_at_ms === undefined
      || change.at_ms > result.observed_at_ms || !sortedSourceModels(change.added) || !sortedSourceModels(change.removed)
      || (!change.added.length && !change.removed.length)) return invalid();
    const current = new Set(result.models);
    if (change.added.some(id => !current.has(id)) || change.removed.some(id => current.has(id))) return invalid();
    result.changes = { at_ms: change.at_ms, added: change.added, removed: change.removed };
  }
  return result;
}

export function parseServing(value: unknown): Serving | null {
  if (value === null) return null;
  if (!record(value) || !isNonnegativeI64(value.revision)
    || (value.state !== "enabled" && value.state !== "paused" && value.state !== "trashed")
    || typeof value.in_pool !== "boolean" || typeof value.draining !== "boolean"
    || (value.revision === "0" && value.state !== "enabled") || (value.state === "enabled" && value.draining)
    || (value.state === "trashed" && value.in_pool)) return invalid();
  return { revision: value.revision, state: value.state, in_pool: value.in_pool, draining: value.draining };
}

export function parseConnections(raw: unknown, after?: string, view?: ConnectionView): ConnectionPage {
  if (!record(raw) || !Array.isArray(raw.items) || raw.items.length > 32) return invalid();
  let previous = after ?? "";
  const items = raw.items.map((v: unknown): SavedSource => {
    if (!record(v) || !isUuid(v.id) || v.id <= previous
      || (v.label !== null && (typeof v.label !== "string" || !v.label || v.label.trim() !== v.label
        || v.label.length > 96 || /\p{Cc}/u.test(v.label)))
      || (v.credential_state !== "stored" && v.credential_state !== "revoked") || typeof v.proxy_bound !== "boolean"
      || !sortedSourceModels(v.verified_models)
      || (v.credential_state === "revoked" && v.verified_models.length !== 0)) return invalid();
    const serving = parseServing(v.serving);
    if ((serving === null) !== (v.credential_state === "revoked")) return invalid();
    if (view && (view === "trash") !== (serving?.state === "trashed")) return invalid();
    if (view === "proxies" && (!serving || v.proxy_bound !== true)) return invalid();
    const trashedAt = v.trashed_at_ms;
    if (trashedAt !== undefined && (!timestamp(trashedAt) || serving?.state !== "trashed")) return invalid();
    const intake = v.endpoint !== undefined || v.declared_models !== undefined;
    let spec: Pick<SavedSource, "endpoint" | "declared_models" | "observed_catalog" | "catalog_refresh_failed"> = {};
    if (intake) {
      if (typeof v.endpoint !== "string" || qualifiedSourceEndpoint(v.endpoint) !== v.endpoint
        || !Array.isArray(v.declared_models) || v.declared_models.length > maxHostedSourceModels
        || !v.declared_models.every(isHostedModelId)
        || new Set(v.declared_models.map(modelIdKey)).size !== v.declared_models.length) return invalid();
      spec = { endpoint: v.endpoint, declared_models: v.declared_models };
    }
    if (v.observed_catalog !== undefined || v.catalog_refresh_failed !== undefined) {
      if (!intake || serving?.state !== "enabled") return invalid();
      if (v.observed_catalog !== undefined) spec.observed_catalog = parseObservedCatalog(v.observed_catalog);
      if (v.catalog_refresh_failed !== undefined) {
        if (v.catalog_refresh_failed !== true) return invalid();
        spec.catalog_refresh_failed = true;
      }
    }
    previous = v.id;
    return { id: v.id, label: v.label, credential_state: v.credential_state, proxy_bound: v.proxy_bound,
      verified_models: v.verified_models, serving, ...spec, ...(trashedAt === undefined ? {} : { trashed_at_ms: trashedAt }) };
  });
  const next = raw.next_after;
  if (next !== null && (!isUuid(next) || items.length !== 32 || next !== previous)) return invalid();
  return { items, next_after: next };
}

export async function readConnections(view: ConnectionView, after?: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ view });
  if (after) query.set("after", after);
  return parseConnections(await control(`admin/connections?${query}`, signal ? { signal } : undefined), after, view);
}

export async function readApiSources(cancel: AbortSignal) {
  const signal = AbortSignal.any([cancel, AbortSignal.timeout(12000)]);
  const items: SavedSource[] = [];
  let after: string | undefined;
  do {
    const page = await readConnections("api", after, signal);
    items.push(...page.items);
    after = page.next_after ?? undefined;
  } while (after);
  return items;
}

function servingPath(source: string) {
  if (!isUuid(source)) return invalid();
  return `admin/connections/${source}/serving`;
}

export function changeSourceServing(source: string, csrf: string, command: ServingChange) {
  return postOwnerOperation(servingPath(source), csrf, command);
}

export function checkSourceServing(source: string, csrf: string, command: ServingChange) {
  return postOwnerOperation(`${servingPath(source)}/receipt`, csrf, command);
}
