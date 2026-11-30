import { modelIdKey } from "./modelCatalog";
import { memberModelIsEnabled } from "./modelSelection";

type Target = {
  models: readonly string[];
  allowedModels: readonly string[];
  excludedModels: readonly string[];
};

export function selectAutomationTargetModels(targets: readonly Target[], requireEveryTarget: boolean) {
  const modelSets = targets.map(({ models, allowedModels, excludedModels }) =>
    models.filter(model => memberModelIsEnabled(allowedModels, excludedModels, model)));
  if (!requireEveryTarget || modelSets.length <= 1) return modelSets.flat();
  const [first = [], ...others] = modelSets;
  const keys = others.map(models => new Set(models.map(modelIdKey)));
  return first.filter(model => {
    const key = modelIdKey(model);
    return keys.every(set => set.has(key));
  });
}
