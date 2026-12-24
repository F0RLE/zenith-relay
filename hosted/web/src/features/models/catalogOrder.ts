import { groupModels, reorderById, reorderModelGroups, type ModelGroup } from "@shared/models/modelCatalog";
import type { Translator } from "@/i18n/types";

export function catalogCompanyLabel(group: Pick<ModelGroup<unknown>, "provider" | "label">, t: Translator) {
  return group.provider === "other" ? t("modelCatalog.otherCompany") : group.label;
}

export type CatalogCompany = { catalogProvider?: string | null | undefined; publisher?: string | null | undefined };

/** Reuse Relay's company identity; never infer a provider from a model name. */
export function groupCatalogCompanies<T extends CatalogCompany>(models: readonly T[]) {
  return groupModels(models, { metadata: model => ({ catalogProvider: model.catalogProvider ?? model.publisher ?? null }) });
}

export type CatalogMove = { kind: "group" | "model"; source: string; target: string };

/** Persist complete provider blocks, including disabled models. A drag cannot change company. */
export function moveCatalogBlock<T extends { id: string }>(groups: readonly ModelGroup<T>[], move: CatalogMove): string[] | null {
  if (move.kind === "group") {
    return reorderModelGroups(groups, move.source, move.target)?.map(model => model.id) ?? null;
  }
  const group = groups.find(group => group.models.some(model => model.id === move.source));
  if (!group) return null;
  const reordered = reorderById(group.models, move.source, move.target);
  if (!reordered) return null;
  return groups.flatMap(item => (item.id === group.id ? reordered : item.models).map(model => model.id));
}
