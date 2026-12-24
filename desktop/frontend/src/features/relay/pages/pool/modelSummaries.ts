import type {
  AccountSummary,
  ModelSummary,
  RuntimeSnapshot,
  SourceSummary,
} from "@/features/relay/api/types";
import { groupModels, modelIdKey } from "@shared/models/modelCatalog";
import { priceComponents } from "@shared/pricing/pricing";
import { orderModelIdsBySnapshot } from "@/features/relay/modelCatalogSnapshot";
import { sortReasoningEfforts } from "@/features/relay/poolFormatting";

export function modelSummaries(runtime: RuntimeSnapshot): ModelSummary[] {
  return summarizeModels(runtime, "all");
}

/** Order the complete pool inventory, including temporarily unavailable members. */
export function currentPoolModelSummaries(runtime: RuntimeSnapshot): ModelSummary[] {
  return summarizeModels(runtime, "pool");
}

function summarizeModels(runtime: RuntimeSnapshot, scope: "all" | "pool"): ModelSummary[] {
  // `gateway.models` is a derived projection and can lag a source/account
  // refresh. Merge it with the catalogs carried by the current members even
  // when the derived array is non-empty. Apply the complete backend order
  // after merging, so temporarily unavailable members keep their position.
  const summaries = new Map<string, ModelSummary>();
  const memberCounts = new Map<string, number>();
  const catalog = new Map(
    Object.entries(runtime.gateway.modelCatalog ?? {}).map(([modelId, identity]) => [modelIdKey(modelId), identity]),
  );
  const add = (modelId: string, incomingModelSummary?: ModelSummary) => {
    const normalizedModelId = modelIdKey(modelId);
    if (!normalizedModelId) return;
    const incomingSummary = incomingModelSummary
      ? normalizeModelSummary(incomingModelSummary)
      : fallbackModelSummary(modelId.trim());
    const identity = catalog.get(normalizedModelId);
    // A source/account model can arrive before the derived gateway row. Keep
    // its catalog provider so the pool view still groups it correctly.
    if (identity && !incomingSummary.catalogProvider) {
      incomingSummary.catalogProvider = identity.catalogProvider ?? null;
      incomingSummary.catalogFamily = identity.catalogFamily ?? null;
    }
    const existingSummary = summaries.get(normalizedModelId);
    summaries.set(normalizedModelId, existingSummary
      ? mergeModelSummary(existingSummary, incomingSummary)
      : incomingSummary);
    return normalizedModelId;
  };
  const addMember = (member: Pick<SourceSummary, "inPool" | "models" | "protocolBindings">, api = false) => {
    const countedIds = scope === "all" || member.inPool ? new Set<string>() : undefined;
    for (const modelId of member.models) {
      const key = add(modelId);
      if (key) countedIds?.add(key);
    }
    // A partially migrated source can have the model only on its binding.
    for (const binding of member.protocolBindings ?? []) {
      for (const modelId of binding.modelIds) {
        const key = add(modelId);
        if (scope === "pool" && key) countedIds?.add(key);
      }
    }
    if (!countedIds) return;
    for (const key of countedIds) {
      memberCounts.set(key, (memberCounts.get(key) ?? 0) + 1);
      if (api && scope === "pool") summaries.get(key)!.hasApiSource = true;
    }
  };

  for (const model of runtime.gateway.models ?? []) add(model.id, model);
  for (const modelId of runtime.gateway.visibleModelIds) add(modelId);
  // Preserve the first spelling of shared IDs while merging inventories.
  for (const account of runtime.accounts) addMember(account);
  for (const source of runtime.sources) addMember(source, true);

  const order = orderModelIdsBySnapshot([...summaries.keys()], runtime.gateway.models ?? [], runtime.gateway.modelCatalog);
  const result: ModelSummary[] = [];
  for (const modelId of order) {
    const memberCount = memberCounts.get(modelId);
    if (scope === "pool" && memberCount === undefined) continue;
    const summary = summaries.get(modelId)!;
    result.push(memberCount === undefined ? summary : { ...summary, memberCount });
  }
  return result;
}

function normalizeModelSummary(model: ModelSummary): ModelSummary {
  return {
    ...model,
    codexVisible: model.codexVisible ?? false,
    codexDisplayName: model.codexDisplayName || model.id,
    reasoningLevels: model.reasoningLevels ?? [],
    reasoningSupportedLevels: model.reasoningSupportedLevels ?? [],
    reasoningAllowedLevels: model.reasoningAllowedLevels ?? [],
    reasoningConfigurable: model.reasoningConfigurable ?? false,
    speedSupported: model.speedSupported ?? false,
    speedTiers: model.speedTiers ?? [],
    speedTier: model.speedTier ?? "standard",
    speedConfigurable: model.speedConfigurable ?? false,
  };
}

function mergeModelSummary(existingSummary: ModelSummary, incomingSummary: ModelSummary): ModelSummary {
  const merged = { ...existingSummary };
  merged.memberCount = Math.max(existingSummary.memberCount, incomingSummary.memberCount);
  merged.protocolRoutes = mergeProtocolRoutes(existingSummary.protocolRoutes, incomingSummary.protocolRoutes);
  merged.codexDisplayName = existingSummary.codexDisplayName === existingSummary.id
    ? incomingSummary.codexDisplayName
    : existingSummary.codexDisplayName;
  // Keep zero budgets and explicit false flags. Lists have union semantics below.
  function fillMissing<K extends keyof ModelSummary>(field: K) {
    merged[field] = preferIncoming(existingSummary[field], incomingSummary[field]);
  }
  for (const key of Object.keys(incomingSummary)) {
    if (key.startsWith("catalog")) fillMissing(key as keyof ModelSummary);
  }
  for (const key of ["catalogReasoningEffortLevels", "reasoningLevels", "reasoningSupportedLevels", "reasoningAllowedLevels"] as const) {
    merged[key] = unionReasoningLevels(existingSummary[key], incomingSummary[key]);
  }
  for (const key of ["catalogInputModalities", "catalogOutputModalities"] as const) {
    merged[key] = unionArray(existingSummary[key], incomingSummary[key]);
  }
  if (incomingSummary.context) merged.context ??= incomingSummary.context;
  for (const component of priceComponents) {
    const field = `${component === "cacheRead" ? "cachedInput" : component}MicroUsdPerMillion` as const;
    merged[field] = preferIncoming(existingSummary[field], incomingSummary[field]) ?? null;
  }
  merged.imageRequestPrices = unionImagePrices(existingSummary.imageRequestPrices, incomingSummary.imageRequestPrices);
  for (const key of ["reasoningConfigurable", "speedSupported", "speedConfigurable"] as const) {
    merged[key] = existingSummary[key] || incomingSummary[key] || false;
  }
  merged.speedTiers = unionArray(existingSummary.speedTiers, incomingSummary.speedTiers);
  merged.speedTier = existingSummary.speedTier ?? incomingSummary.speedTier ?? "standard";
  return merged;
}

function preferIncoming<T>(existingValue: T, incomingValue: T): T {
  return existingValue == null || existingValue === "" ? incomingValue : existingValue;
}

function unionArray<T>(existingValues: readonly T[] | undefined, incomingValues: readonly T[] | undefined) {
  return [...new Set([...(existingValues ?? []), ...(incomingValues ?? [])])];
}

function unionReasoningLevels(existingLevels: readonly string[] | undefined, incomingLevels: readonly string[] | undefined) {
  return sortReasoningEfforts([...(existingLevels ?? []), ...(incomingLevels ?? [])]);
}

function unionImagePrices(existingPrices: ModelSummary["imageRequestPrices"], incomingPrices: ModelSummary["imageRequestPrices"]) {
  const prices = new Map<string, NonNullable<ModelSummary["imageRequestPrices"]>[number]>();
  for (const price of [...(existingPrices ?? []), ...(incomingPrices ?? [])]) {
    const key = `${price.operation}:${price.quality}:${price.size}:${price.microUsd}`;
    if (!prices.has(key)) prices.set(key, price);
  }
  return [...prices.values()];
}

function mergeProtocolRoutes(
  existingRoutes: ModelSummary["protocolRoutes"],
  incomingRoutes: ModelSummary["protocolRoutes"],
): NonNullable<ModelSummary["protocolRoutes"]> {
  const routes = new Map<string, NonNullable<ModelSummary["protocolRoutes"]>[number]>();
  for (const route of [...(existingRoutes ?? []), ...(incomingRoutes ?? [])]) {
    const key = `${route.clientWireApi}:${route.upstreamWireApi}`;
    const merged = routes.get(key);
    if (!merged) {
      routes.set(key, structuredClone(route));
      continue;
    }
    if (route.tokenLimits) {
      const limits = merged.tokenLimits ??= {};
      for (const field of ["context", "input", "output"] as const) {
        const value = route.tokenLimits[field];
        if (value !== undefined) limits[field] ??= value;
      }
    }
    Object.assign(merged.features, route.features);
    merged.reasoningEfforts = unionReasoningLevels(merged.reasoningEfforts, route.reasoningEfforts);
  }
  return [...routes.values()];
}

function fallbackModelSummary(modelId: string): ModelSummary {
  return normalizeModelSummary({
    id: modelId,
    enabled: true,
    memberCount: 0,
    codexVisible: false,
    codexDisplayName: modelId,
    inputMicroUsdPerMillion: null,
    outputMicroUsdPerMillion: null,
    customPrice: false,
  });
}

export function groupModelSummaries(
  models: ModelSummary[],
  accounts: AccountSummary[],
) {
  const chatGptModelIds = new Set(
    accounts.flatMap((account) => account.models.map((model) => modelIdKey(model))),
  );
  return groupModels(
    models,
    {
      metadata: (model) => model,
      isNativeChatGpt: (model) => chatGptModelIds.has(modelIdKey(model.id)),
    },
  );
}
