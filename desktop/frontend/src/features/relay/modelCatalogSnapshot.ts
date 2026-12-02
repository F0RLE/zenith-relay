import { modelIdKey, uniqueModelIds } from "../../../../../shared/frontend/modelCatalog";
import type { ModelCatalogIdentity, ModelSummary, RuntimeSnapshot } from "./api/types";

/** Catalog metadata takes precedence over operational model rows. */
export function memberModelCatalog(gateway: RuntimeSnapshot["gateway"] | undefined) {
  return new Map<string, ModelCatalogIdentity>([
    ...(gateway?.models ?? []).map((model): [string, ModelCatalogIdentity] => [modelIdKey(model.id), model]),
    ...Object.entries(gateway?.modelCatalog ?? {}).map(([modelId, identity]): [string, ModelCatalogIdentity] => [modelIdKey(modelId), identity]),
  ]);
}

/**
 * Put IDs known by the current snapshot in backend order. IDs found only in a
 * member or usage inventory follow that inventory's first-seen order.
 * Complete catalog positions include disabled, excluded, and rule-only IDs.
 */
export function orderModelIdsBySnapshot(
  models: readonly string[],
  summaries: readonly ModelSummary[],
  catalog: RuntimeSnapshot["gateway"]["modelCatalog"] = undefined,
) {
  const remaining = new Map(uniqueModelIds(models).map((model) => [modelIdKey(model), model]));
  const catalogIds = Object.entries(catalog ?? {})
    .filter(([, identity]) => Number.isSafeInteger(identity.catalogOrder) && identity.catalogOrder! >= 0)
    .sort(([, left], [, right]) => left.catalogOrder! - right.catalogOrder!)
    .map(([modelId]) => modelId);
  const ordered: string[] = [];
  for (const modelId of [...catalogIds, ...summaries.map((model) => model.id)]) {
    const key = modelIdKey(modelId);
    const model = remaining.get(key);
    if (model === undefined) continue;
    ordered.push(model);
    remaining.delete(key);
  }
  return [...ordered, ...remaining.values()];
}
