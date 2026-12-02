import { modelIdKey } from "./modelCatalog";

/** A model is off only when a saved rule says so. A later exact model stays on. */
export function enabledMemberModels(
  modelIds: readonly string[], allowedModels: readonly string[], excludedModels: readonly string[],
) {
  const allowed = allowedModels.map(modelIdKey).filter(Boolean);
  const excluded = excludedModels.map(modelIdKey).filter(Boolean);
  const allowUnlisted = !allowed.length || (
    excluded.length > 0 && allowed.every(rule => !rule.includes("*")) && excluded.every(rule => !rule.includes("*"))
  );
  return modelIds.filter(model => {
    const key = modelIdKey(model);
    const matches = (rule: string) => rule.endsWith("*") ? key.startsWith(rule.slice(0, -1)) : rule === key;
    return !excluded.some(matches) && (allowUnlisted || allowed.some(matches));
  });
}

export function modelSelectionPayload(modelIds: readonly string[], enabledModels: readonly string[]) {
  const enabled = new Set(enabledModels.map((model) => model.toLocaleLowerCase()));
  return {
    allowedModels: [] as string[],
    excludedModels: modelIds.filter((model) => !enabled.has(model.toLocaleLowerCase())),
  };
}
