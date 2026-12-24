import { uniqueModelIds } from "@shared/models/modelCatalog";
import type { DefaultServiceTier, ModelSummary } from "@/features/relay/api/types";
import { normalizeReasoningEffort } from "@/features/relay/poolFormatting";

/** Reset optimistic ordering for visible rule changes, not unrelated pricing refreshes. */
export function modelSignature(models: ModelSummary[]) {
  return JSON.stringify(models.map((model) => [
    model.id,
    model.hasApiSource,
    model.enabled,
    model.speedSupported,
    model.speedTiers,
    model.speedTier,
    model.speedConfigurable,
    model.codexDisplayName,
    model.catalogProvider,
    model.catalogFamily,
    model.catalogName,
    model.context,
    model.catalogOutputModalities,
    model.reasoningLevels,
    model.reasoningSupportedLevels,
    model.reasoningAllowedLevels,
    model.reasoningConfigurable,
  ]));
}

/** Keep every current pool model in the persisted order. */
export function completeModelDisplayOrder(
  reordered: readonly ModelSummary[],
  catalog: readonly ModelSummary[],
) {
  return uniqueModelIds([...reordered, ...catalog].map(model => model.id.trim()));
}

export function supportedReasoningLevels(model: Pick<ModelSummary, "reasoningSupportedLevels" | "reasoningLevels">) {
  const levels = model.reasoningSupportedLevels ?? model.reasoningLevels ?? [];
  return [...new Set(levels.map(normalizeReasoningEffort).filter(Boolean))];
}

/** Image generation has no effort selector. Other models show one only when levels exist. */
export function modelShowsReasoningControl(model: Pick<ModelSummary, "id" | "catalogFamily" | "catalogOutputModalities" | "reasoningLevels" | "reasoningSupportedLevels">) {
  if (isImageGenerationModel(model)) return false;
  return supportedReasoningLevels(model).length > 0;
}

export function isImageGenerationModel(model: Pick<ModelSummary, "id" | "catalogFamily" | "catalogOutputModalities">) {
  const outputs = (model.catalogOutputModalities ?? []).map((modality) => modality.toLowerCase());
  if (outputs.includes("image") && !outputs.includes("text")) return true;
  const family = model.catalogFamily?.toLowerCase() ?? "";
  const familyTokens = family.split(/[^a-z0-9]+/).filter(Boolean);
  if (familyTokens.includes("image") || familyTokens.includes("dalle")) return true;
  const modelId = model.id.toLowerCase();
  return modelId.startsWith("gpt-image") || modelId.startsWith("dall-e") || modelId.startsWith("dalle");
}

/** Keep selected values in provider order and remove stale policy values. */
export function normalizeReasoningSelection(supported: readonly string[], selected: readonly string[]) {
  const selectedSet = new Set(selected.map((level) => normalizeReasoningEffort(level)));
  return supported.filter((level) => selectedSet.has(level));
}

const MODEL_SPEED_ORDER = ["standard", "fast", "ultrafast"] as const satisfies readonly DefaultServiceTier[];

/** Show only the speed modes supplied by the runtime. */
export function modelSpeedTiers(model: Pick<ModelSummary, "speedSupported" | "speedTiers">): DefaultServiceTier[] {
  const declared = new Set(model.speedTiers ?? []);
  const ordered = MODEL_SPEED_ORDER.filter((tier) => declared.has(tier));
  return ordered.length ? ordered : ["standard"];
}

/** Shown switch state: the pending click wins until the runtime snapshot confirms it. */
export function pendingModelEnabled(
  pending: Readonly<Record<string, boolean>>,
  model: { id: string; enabled: boolean },
) {
  return pending[model.id] ?? model.enabled;
}
