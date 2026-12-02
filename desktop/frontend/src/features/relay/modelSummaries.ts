import type {
  AccountSummary,
  ModelSummary,
  RuntimeSnapshot,
  SourceSummary,
} from "./api/types";
import { groupModels, modelIdKey } from "../../../../../shared/frontend/modelCatalog";
import { orderModelIdsBySnapshot } from "./modelCatalogSnapshot";
import { sortReasoningEfforts } from "./poolFormatting";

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
  const addMember = (member: Pick<SourceSummary, "inPool" | "models" | "protocolBindings">) => {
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
    }
  };

  for (const model of runtime.gateway.models ?? []) add(model.id, model);
  for (const modelId of runtime.gateway.visibleModelIds) add(modelId);
  // Preserve the first spelling of shared IDs while merging inventories.
  for (const account of runtime.accounts) addMember(account);
  for (const source of runtime.sources) addMember(source);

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
  merged.catalogProvider = preferIncoming(existingSummary.catalogProvider, incomingSummary.catalogProvider) ?? null;
  merged.catalogSourceModelId = preferIncoming(existingSummary.catalogSourceModelId, incomingSummary.catalogSourceModelId) ?? null;
  merged.catalogCanonicalModelId = preferIncoming(existingSummary.catalogCanonicalModelId, incomingSummary.catalogCanonicalModelId) ?? null;
  merged.catalogFamily = preferIncoming(existingSummary.catalogFamily, incomingSummary.catalogFamily) ?? null;
  merged.catalogName = preferIncoming(existingSummary.catalogName, incomingSummary.catalogName) ?? null;
  merged.catalogReleaseDate = preferIncoming(existingSummary.catalogReleaseDate, incomingSummary.catalogReleaseDate) ?? null;
  merged.catalogLastUpdated = preferIncoming(existingSummary.catalogLastUpdated, incomingSummary.catalogLastUpdated) ?? null;
  merged.catalogStatus = preferIncoming(existingSummary.catalogStatus, incomingSummary.catalogStatus) ?? null;
  merged.catalogReasoning = preferIncoming(existingSummary.catalogReasoning, incomingSummary.catalogReasoning) ?? null;
  merged.catalogReasoningMethod = preferIncoming(existingSummary.catalogReasoningMethod, incomingSummary.catalogReasoningMethod) ?? null;
  merged.catalogReasoningEffortLevels = unionReasoningLevels(existingSummary.catalogReasoningEffortLevels, incomingSummary.catalogReasoningEffortLevels);
  merged.catalogDefaultReasoningEffort = preferIncoming(existingSummary.catalogDefaultReasoningEffort, incomingSummary.catalogDefaultReasoningEffort) ?? null;
  merged.catalogToolCall = preferIncoming(existingSummary.catalogToolCall, incomingSummary.catalogToolCall) ?? null;
  merged.catalogStructuredOutput = preferIncoming(existingSummary.catalogStructuredOutput, incomingSummary.catalogStructuredOutput) ?? null;
  merged.catalogAttachment = preferIncoming(existingSummary.catalogAttachment, incomingSummary.catalogAttachment) ?? null;
  merged.catalogOpenWeights = preferIncoming(existingSummary.catalogOpenWeights, incomingSummary.catalogOpenWeights) ?? null;
  merged.catalogInputModalities = unionArray(existingSummary.catalogInputModalities, incomingSummary.catalogInputModalities);
  merged.catalogOutputModalities = unionArray(existingSummary.catalogOutputModalities, incomingSummary.catalogOutputModalities);
  merged.catalogContextLimit = preferIncoming(existingSummary.catalogContextLimit, incomingSummary.catalogContextLimit) ?? null;
  merged.contextWindows = existingSummary.contextWindows ?? incomingSummary.contextWindows ?? null;
  merged.catalogInputLimit = preferIncoming(existingSummary.catalogInputLimit, incomingSummary.catalogInputLimit) ?? null;
  merged.catalogOutputLimit = preferIncoming(existingSummary.catalogOutputLimit, incomingSummary.catalogOutputLimit) ?? null;
  merged.inputMicroUsdPerMillion = preferIncoming(existingSummary.inputMicroUsdPerMillion, incomingSummary.inputMicroUsdPerMillion) ?? null;
  merged.cachedInputMicroUsdPerMillion = preferIncoming(existingSummary.cachedInputMicroUsdPerMillion, incomingSummary.cachedInputMicroUsdPerMillion) ?? null;
  merged.cacheWrite5mMicroUsdPerMillion = preferIncoming(existingSummary.cacheWrite5mMicroUsdPerMillion, incomingSummary.cacheWrite5mMicroUsdPerMillion) ?? null;
  merged.cacheWrite1hMicroUsdPerMillion = preferIncoming(existingSummary.cacheWrite1hMicroUsdPerMillion, incomingSummary.cacheWrite1hMicroUsdPerMillion) ?? null;
  merged.cacheWriteMicroUsdPerMillion = preferIncoming(existingSummary.cacheWriteMicroUsdPerMillion, incomingSummary.cacheWriteMicroUsdPerMillion) ?? null;
  merged.outputMicroUsdPerMillion = preferIncoming(existingSummary.outputMicroUsdPerMillion, incomingSummary.outputMicroUsdPerMillion) ?? null;
  merged.imageRequestPrices = unionImagePrices(existingSummary.imageRequestPrices, incomingSummary.imageRequestPrices);
  merged.reasoningLevels = unionReasoningLevels(existingSummary.reasoningLevels, incomingSummary.reasoningLevels);
  merged.reasoningSupportedLevels = unionReasoningLevels(existingSummary.reasoningSupportedLevels, incomingSummary.reasoningSupportedLevels);
  merged.reasoningAllowedLevels = unionReasoningLevels(existingSummary.reasoningAllowedLevels, incomingSummary.reasoningAllowedLevels);
  merged.reasoningConfigurable = (existingSummary.reasoningConfigurable ?? false) || (incomingSummary.reasoningConfigurable ?? false);
  merged.speedSupported = (existingSummary.speedSupported ?? false) || (incomingSummary.speedSupported ?? false);
  merged.speedTiers = unionArray(existingSummary.speedTiers, incomingSummary.speedTiers);
  merged.speedTier = existingSummary.speedTier ?? incomingSummary.speedTier ?? "standard";
  merged.speedConfigurable = (existingSummary.speedConfigurable ?? false) || (incomingSummary.speedConfigurable ?? false);
  return merged;
}

function preferIncoming<T>(existingValue: T | null | undefined, incomingValue: T | null | undefined) {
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
    const existingRoute = routes.get(key);
    if (!existingRoute) {
      routes.set(key, {
        ...route,
        ...(route.tokenLimits ? { tokenLimits: { ...route.tokenLimits } } : {}),
        features: { ...route.features },
        reasoningEfforts: [...route.reasoningEfforts],
      });
      continue;
    }
    const tokenLimits = existingRoute.tokenLimits || route.tokenLimits
      ? { ...route.tokenLimits, ...existingRoute.tokenLimits }
      : undefined;
    if (tokenLimits && route.tokenLimits) {
      for (const field of ["context", "input", "output"] as const) {
        if (tokenLimits[field] == null && route.tokenLimits[field] != null) {
          tokenLimits[field] = route.tokenLimits[field];
        }
      }
    }
    routes.set(key, {
      ...existingRoute,
      ...(tokenLimits ? { tokenLimits } : {}),
      features: { ...existingRoute.features, ...route.features },
      reasoningEfforts: unionReasoningLevels(existingRoute.reasoningEfforts, route.reasoningEfforts),
    });
  }
  return [...routes.values()];
}

function fallbackModelSummary(modelId: string): ModelSummary {
  return {
    id: modelId,
    enabled: true,
    memberCount: 0,
    codexVisible: false,
    codexDisplayName: modelId,
    catalogProvider: null,
    catalogSourceModelId: null,
    catalogCanonicalModelId: null,
    catalogFamily: null,
    catalogName: null,
    catalogReleaseDate: null,
    catalogLastUpdated: null,
    catalogStatus: null,
    catalogReasoning: null,
    catalogReasoningMethod: null,
    catalogReasoningEffortLevels: [],
    catalogDefaultReasoningEffort: null,
    catalogToolCall: null,
    catalogStructuredOutput: null,
    catalogAttachment: null,
    catalogOpenWeights: null,
    catalogInputModalities: [],
    catalogOutputModalities: [],
    catalogContextLimit: null,
    catalogInputLimit: null,
    catalogOutputLimit: null,
    inputMicroUsdPerMillion: null,
    cachedInputMicroUsdPerMillion: null,
    cacheWrite5mMicroUsdPerMillion: null,
    cacheWrite1hMicroUsdPerMillion: null,
    outputMicroUsdPerMillion: null,
    imageRequestPrices: [],
    customPrice: false,
    reasoningLevels: [],
    reasoningSupportedLevels: [],
    reasoningAllowedLevels: [],
    reasoningConfigurable: false,
    speedTiers: [],
    speedSupported: false,
    speedTier: "standard",
    speedConfigurable: false,
  };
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
