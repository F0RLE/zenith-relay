import type { PoolMember } from "../poolHelpers";
import { uniqueModelIds } from "../../../../../../shared/frontend/modelCatalog";
import { memberModelIsEnabled } from "../../../../../../shared/frontend/modelSelection";
import { sourcePriceModels } from "./sourcePriceEditorModel";

export { memberModelIsEnabled, modelSelectionPayload } from "../../../../../../shared/frontend/modelSelection";

export type ModelSelection = {
  modelIds: string[];
  enabledModels: string[];
};

export function modelSelectionForMember(member: PoolMember): ModelSelection {
  const modelIds = member.kind === "source" ? sourcePriceModels(member) : uniqueModelIds([
    ...member.models,
    ...member.allowedModels,
    ...member.excludedModels,
  ]);
  return {
    modelIds,
    enabledModels: modelIds.filter((model) => memberModelIsEnabled(member.allowedModels, member.excludedModels, model)),
  };
}
