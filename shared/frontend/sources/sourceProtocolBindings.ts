import { modelIdKey, uniqueModelIds } from "../models/modelCatalog";

export type SourceWireApi = "responses" | "chat_completions" | "messages" | "gemini" | "gemini_interactions";
export type GroupProtocols = Record<string, SourceWireApi>;

export function applyGroupProtocolEdits(saved: Readonly<GroupProtocols> | undefined,
  edits: Readonly<Record<string, SourceWireApi | null | undefined>>): GroupProtocols {
  const choices = { ...saved };
  for (const [group, wire] of Object.entries(edits)) {
    if (wire) choices[group] = wire;
    else delete choices[group];
  }
  return choices;
}

export type SourceAdapter = "native" | "responses_to_messages" | "responses_to_gemini"
  | "responses_to_chat_completions" | "chat_completions_to_responses" | "chat_completions_to_messages"
  | "chat_completions_to_gemini" | "messages_to_responses" | "messages_to_chat_completions"
  | "messages_to_gemini" | "gemini_to_responses" | "gemini_to_chat_completions" | "gemini_to_messages"
  | "interactions_to_responses" | "interactions_to_chat_completions" | "interactions_to_messages"
  | "interactions_to_gemini" | "responses_to_interactions" | "chat_completions_to_interactions"
  | "messages_to_interactions" | "gemini_to_interactions";

export type MessagesReasoningMode = "disabled" | "budget" | "adaptive";
export type CacheWriteTtl = "provider" | "5m" | "1h";

export type SourceProtocolBinding = {
  wireApi: SourceWireApi;
  modelIds: string[];
  /** Omitted adapter metadata means native passthrough. */
  adapter?: SourceAdapter;
  reasoningMode?: MessagesReasoningMode;
  cacheWriteTtl?: CacheWriteTtl;
};

export type ProtocolBindingSource = {
  wireApi: SourceWireApi;
  models: string[];
  protocolBindings?: SourceProtocolBinding[];
  resolvedProtocolBindings?: SourceProtocolBinding[];
};

export const sourceWireApis = [
  "responses",
  "chat_completions",
  "messages",
  "gemini",
  "gemini_interactions",
] as const satisfies readonly SourceWireApi[];

export const sourceProtocolLabels = {
  responses: "Responses", chat_completions: "Chat Completions", messages: "Messages",
  gemini: "Generate Content", gemini_interactions: "Gemini Interactions",
} as const satisfies Record<SourceWireApi, string>;

function isSourceWireApi(wireApiValue: string): wireApiValue is SourceWireApi {
  return sourceWireApis.includes(wireApiValue as SourceWireApi);
}

function adapterBetween(client: SourceWireApi, upstream: SourceWireApi): SourceAdapter {
  const name = (wire: SourceWireApi) => wire === "gemini_interactions" ? "interactions" : wire;
  return client === upstream ? "native" : `${name(client)}_to_${name(upstream)}` as SourceAdapter;
}

function indexSourceModels(models: readonly string[]) {
  const available = new Map<string, string>();
  for (const model of models) {
    const key = modelIdKey(model);
    if (key && !available.has(key)) available.set(key, model.trim());
  }
  return available;
}

function normalizedModelIds(modelIds: readonly string[], available: ReadonlyMap<string, string>) {
  const models: string[] = [];
  const seen = new Set<string>();
  for (const model of modelIds) {
    const key = modelIdKey(model);
    if (!key || seen.has(key)) continue;
    const canonical = available.get(key);
    if (canonical === undefined && available.size) return null;
    seen.add(key);
    models.push(canonical ?? model.trim());
  }
  return models;
}

type EffectiveSourceRoute = Pick<SourceProtocolBinding, "wireApi" | "modelIds"> & { upstream: SourceWireApi };

/** Prefer Rust's resolved routes; only a sole, unresolved legacy native route
 * may expand an empty model list to the source catalog. */
function effectiveSourceRoutes(source: ProtocolBindingSource): EffectiveSourceRoute[] {
  const bindings: readonly SourceProtocolBinding[] = source.resolvedProtocolBindings ?? (source.protocolBindings?.length
    ? source.protocolBindings
    : [{ wireApi: source.wireApi, modelIds: [] }]);
  if (!bindings.length) return [];
  const available = indexSourceModels(source.models);
  const expandLegacyModels = source.resolvedProtocolBindings == null && bindings.length === 1;
  const seenRouteKeys = new Set<string>();
  const normalized: EffectiveSourceRoute[] = [];
  for (const binding of bindings) {
    const adapter = binding.adapter ?? "native";
    const routeKey = `${binding.wireApi}:${adapter}`;
    if (!isSourceWireApi(binding.wireApi) || seenRouteKeys.has(routeKey)) return [];
    const upstream = sourceWireApis.find((upstream) => adapterBetween(binding.wireApi, upstream) === adapter);
    const explicitCacheTtl = binding.cacheWriteTtl === "5m" || binding.cacheWriteTtl === "1h";
    if (!upstream || (explicitCacheTtl && upstream !== "messages")) return [];
    let modelIds = normalizedModelIds(binding.modelIds, available);
    if (modelIds === null) return [];
    if (!modelIds.length && expandLegacyModels && adapter === "native") modelIds = [...available.values()];
    seenRouteKeys.add(routeKey);
    normalized.push({ wireApi: binding.wireApi, modelIds, upstream });
  }
  return normalized;
}

/**
 * Cache writes are an upstream Messages capability. Include both native
 * Messages routes and Responses routes translated by the Messages adapter.
 */
export function sourceModelsWithCacheWritePricing(source: ProtocolBindingSource) {
  return uniqueModelIds(effectiveSourceRoutes(source)
    .flatMap((route) => route.upstream === "messages" ? route.modelIds : []));
}

/** Direct profiles bypass Relay; only native routes with models can launch. */
export function sourceProtocolCapabilities(source: ProtocolBindingSource): {
  protocols: readonly SourceWireApi[];
  nativeProtocols: ReadonlySet<SourceWireApi>;
} {
  const protocols: SourceWireApi[] = [];
  const nativeProtocols = new Set<SourceWireApi>();
  for (const binding of effectiveSourceRoutes(source)) {
    protocols.push(binding.wireApi);
    if (binding.wireApi === binding.upstream && binding.modelIds.length > 0) nativeProtocols.add(binding.wireApi);
  }
  return { protocols, nativeProtocols };
}
