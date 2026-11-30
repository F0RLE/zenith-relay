import { modelIdKey, uniqueModelIds } from "./modelCatalog";

export type SourceWireApi = "responses" | "chat_completions" | "messages" | "gemini" | "gemini_interactions";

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

const sourceWireApis = [
  "responses",
  "chat_completions",
  "messages",
  "gemini",
  "gemini_interactions",
] as const satisfies readonly SourceWireApi[];

function isSourceWireApi(wireApiValue: string): wireApiValue is SourceWireApi {
  return sourceWireApis.includes(wireApiValue as SourceWireApi);
}

function normalizedCacheWriteTtl(binding: SourceProtocolBinding): CacheWriteTtl {
  return binding.cacheWriteTtl === "5m" || binding.cacheWriteTtl === "1h"
    ? binding.cacheWriteTtl
    : "provider";
}

function adapterBetween(client: SourceWireApi, upstream: SourceWireApi): SourceAdapter {
  const name = (wire: SourceWireApi) => wire === "gemini_interactions" ? "interactions" : wire;
  return client === upstream ? "native" : `${name(client)}_to_${name(upstream)}` as SourceAdapter;
}

function upstreamWireApi(binding: SourceProtocolBinding): SourceWireApi {
  const adapter = binding.adapter ?? "native";
  return sourceWireApis.find((upstream) => adapterBetween(binding.wireApi, upstream) === adapter) ?? binding.wireApi;
}

function normalizedModelIds(modelIds: readonly string[], availableModels: readonly string[]) {
  const availableModelsById = new Map(
    availableModels.map((model) => [modelIdKey(model), model] as const),
  );
  const models = uniqueModelIds(modelIds);
  if (availableModels.length && models.some((model) => !availableModelsById.has(modelIdKey(model)))) return null;
  return models.map((model) => (availableModelsById.get(modelIdKey(model)) ?? model).trim());
}

/** Prefer Rust's resolved routes; only a sole, unresolved legacy native route
 * may expand an empty model list to the source catalog. */
export function effectiveSourceProtocolBindings(
  source: ProtocolBindingSource,
): SourceProtocolBinding[] {
  const models = uniqueModelIds(source.models.map((model) => model.trim()));
  const bindings: readonly SourceProtocolBinding[] = source.resolvedProtocolBindings ?? (source.protocolBindings?.length
    ? source.protocolBindings
    : [{ wireApi: source.wireApi, modelIds: models }]);
  const expandLegacyModels = source.resolvedProtocolBindings == null && bindings.length === 1;
  const seenRouteKeys = new Set<string>();
  const normalized: SourceProtocolBinding[] = [];
  for (const binding of bindings) {
    const adapter = binding.adapter ?? "native";
    const routeKey = `${binding.wireApi}:${adapter}`;
    if (!isSourceWireApi(binding.wireApi) || seenRouteKeys.has(routeKey)) return [];
    const upstream = sourceWireApis.find((upstream) => adapterBetween(binding.wireApi, upstream) === adapter);
    const cacheWriteTtl = normalizedCacheWriteTtl(binding);
    if (!upstream || (cacheWriteTtl !== "provider" && upstream !== "messages")) return [];
    let modelIds = normalizedModelIds(binding.modelIds, models);
    if (modelIds === null) return [];
    if (!modelIds.length && expandLegacyModels && adapter === "native") modelIds = [...models];
    seenRouteKeys.add(routeKey);
    normalized.push({
      wireApi: binding.wireApi,
      modelIds,
      adapter,
      reasoningMode: adapter === "native" ? "disabled" : "adaptive",
      cacheWriteTtl,
    });
  }
  return normalized;
}

/**
 * Cache writes are an upstream Messages capability. Include both native
 * Messages routes and Responses routes translated by the Messages adapter.
 */
export function sourceModelsWithCacheWritePricing(source: ProtocolBindingSource) {
  const bindings = effectiveSourceProtocolBindings(source);
  const seenModelIds = new Set<string>();
  return bindings.flatMap((binding) => {
    const messagesUpstream = upstreamWireApi(binding) === "messages";
    if (!messagesUpstream) return [];
    return binding.modelIds.filter((model) => {
      const normalizedModelId = modelIdKey(model);
      if (seenModelIds.has(normalizedModelId)) return false;
      seenModelIds.add(normalizedModelId);
      return true;
    });
  });
}

/** Direct profiles bypass Relay; only native routes with models can launch. */
export function sourceProtocolCapabilities(source: ProtocolBindingSource): {
  protocols: readonly SourceWireApi[];
  nativeProtocols: ReadonlySet<SourceWireApi>;
} {
  const protocols: SourceWireApi[] = [];
  const nativeProtocols = new Set<SourceWireApi>();
  for (const binding of effectiveSourceProtocolBindings(source)) {
    protocols.push(binding.wireApi);
    if (binding.adapter === "native" && binding.modelIds.length > 0) nativeProtocols.add(binding.wireApi);
  }
  return { protocols, nativeProtocols };
}
