import type { PoolMember } from "../poolHelpers";
import { uniqueModelIds } from "@shared/models/modelCatalog";
import { enabledMemberModels } from "@shared/models/modelSelection";
import { sourcePriceModels } from "./sources/sourcePriceEditorModel";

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
    enabledModels: enabledMemberModels(modelIds, member.allowedModels, member.excludedModels),
  };
}
