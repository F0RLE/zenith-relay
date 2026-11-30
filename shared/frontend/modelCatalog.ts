export type ModelGroup<T> = {
  id: string;
  provider: string;
  label: string;
  models: T[];
};

type GroupModelsOptions<T> = {
  metadata?: (model: T) => { catalogProvider?: string | null } | null | undefined;
  isNativeChatGpt?: (model: T) => boolean;
};

const OTHER_PROVIDER = "other";

/** Model ids compare trimmed and case-insensitively. Callers keep the original spelling. */
export function modelIdKey(modelId: string) {
  return modelId.trim().toLowerCase();
}

/** Group by provider without changing the supplied provider or model order. */
export function groupModels<T>(
  models: readonly T[],
  options: GroupModelsOptions<T> = {},
): ModelGroup<T>[] {
  const groups = new Map<string, ModelGroup<T>>();
  for (const model of models) {
    const metadata = options.metadata?.(model);
    const provider = normalizeCatalogValue(metadata?.catalogProvider)
      ?? (options.isNativeChatGpt?.(model) ? "openai" : OTHER_PROVIDER);
    let group = groups.get(provider);
    if (!group) {
      group = {
        id: `catalog-${encodeURIComponent(provider)}`,
        provider,
        label: provider === OTHER_PROVIDER ? "Other" : displayCatalogValue(provider),
        models: [],
      };
      groups.set(provider, group);
    }
    group.models.push(model);
  }
  return [...groups.values()];
}

/** Deduplicate model IDs without applying a second presentation order. */
export function uniqueModelIds(models: readonly string[]) {
  const seenModelIds = new Set<string>();
  return models.filter((model) => {
    const key = modelIdKey(model);
    return Boolean(key) && !seenModelIds.has(key) && seenModelIds.add(key);
  });
}

/** Move a row to the target index without mutating the input. */
export function reorderById<T extends { id: string }>(rows: readonly T[], sourceId: string, targetId: string) {
  if (sourceId === targetId) return null;
  const sourceIndex = rows.findIndex((modelRow) => modelRow.id === sourceId);
  const targetIndex = rows.findIndex((modelRow) => modelRow.id === targetId);
  if (sourceIndex < 0 || targetIndex < 0) return null;
  const reorderedRows = [...rows];
  const [moved] = reorderedRows.splice(sourceIndex, 1);
  reorderedRows.splice(targetIndex, 0, moved!);
  return reorderedRows;
}

function normalizeCatalogValue(catalogValue: string | null | undefined) {
  const normalizedProvider = catalogValue?.trim().toLowerCase();
  if (!normalizedProvider) return null;
  if (normalizedProvider === "x-ai" || normalizedProvider === "x_ai") return "xai";
  return normalizedProvider;
}

function displayCatalogValue(providerId: string) {
  return providerId
    .split(/[-_]+/)
    .filter(Boolean)
    .map(displayCatalogPart)
    .join(" ");
}

function displayCatalogPart(part: string) {
  if (part === "openai") return "OpenAI";
  if (part === "xai") return "xAI";
  if (part === "zai") return "Z.ai";
  if (part === "deepseek") return "DeepSeek";
  if (part === "moonshotai") return "Moonshot AI";
  if (part === "minimax") return "MiniMax";
  if (part === "nvidia") return "NVIDIA";
  if (part === "stepfun") return "StepFun";
  if (part === "bytedance") return "ByteDance";
  if (part === "nousresearch") return "Nous Research";
  return `${part[0]!.toUpperCase()}${part.slice(1)}`;
}
