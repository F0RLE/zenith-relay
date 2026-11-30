import { modelIdKey } from "./modelCatalog";

/** A model is off only when a saved rule says so. A later exact model stays on. */
export function memberModelIsEnabled(allowedModels: readonly string[], excludedModels: readonly string[], model: string) {
  const key = modelIdKey(model);
  const allowed = allowedModels.map(modelIdKey).filter(Boolean);
  const excluded = excludedModels.map(modelIdKey).filter(Boolean);
  const matches = (rule: string) => rule.endsWith("*") ? key.startsWith(rule.slice(0, -1)) : rule === key;
  if (excluded.some(matches)) return false;
  if (!allowed.length || allowed.some(matches)) return true;
  return excluded.length > 0 && allowed.every((rule) => !rule.includes("*")) && excluded.every((rule) => !rule.includes("*"));
}

export function modelSelectionPayload(modelIds: readonly string[], enabledModels: readonly string[]) {
  const enabled = new Set(enabledModels.map((model) => model.toLocaleLowerCase()));
  const allEnabled = modelIds.every((model) => enabled.has(model.toLocaleLowerCase()));
  return {
    allowedModels: [] as string[],
    excludedModels: allEnabled ? [] : modelIds.filter((model) => !enabled.has(model.toLocaleLowerCase())),
  };
}
