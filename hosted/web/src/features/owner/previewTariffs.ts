import type { Translator } from "../../i18n/types";
import { modelContextRanges, type CustomerModel, type ModelPricingVariant, type ModelRateComponent, type ModelRates } from "../models/model";
import { higherRate, modelRate } from "../models/retailRate";

const baseFields = ["input", "cacheRead", "output"] as const;
const cacheFields = ["cacheWrite", "cacheWrite5m", "cacheWrite1h"] as const;
const tierLabels = {
  standard: "modelCatalog.standardTier", flex: "modelCatalog.flexTier",
  priority: "modelCatalog.priorityTier", ultrafast: "modelCatalog.ultrafastTier",
} as const;

export const previewTariffKey = (model: string, variant?: ModelPricingVariant) => JSON.stringify([model, variant?.id]);
export const previewTariffFields = (rates: ModelRates) => [...baseFields, ...cacheFields.filter(key => rates[key] != null)];
export const previewTariffDiffers = (left: ModelRates, right: ModelRates, keys: readonly ModelRateComponent[]) =>
  keys.some(key => modelRate(left[key]) !== modelRate(right[key]));
export const previewTariffIncreases = (left: ModelRates, right: ModelRates) => previewTariffFields(left).some(key => {
  const before = modelRate(right[key]), after = modelRate(left[key]);
  return before !== null && after !== null && higherRate(after, before);
});

export function previewTariffLabel(model: CustomerModel, variant: ModelPricingVariant, t: Translator, locale: string) {
  const range = modelContextRanges(model, variant.tier).find(item => item.band === variant.contextBand);
  const bounds = [range?.min == null ? "" : `> ${range.min.toLocaleString(locale)}`,
    range?.max == null ? "" : `≤ ${range.max.toLocaleString(locale)}`].filter(Boolean).join(" – ");
  const band = bounds ? t("ownerCatalog.variantRange", { range: bounds }) : undefined;
  const mode = t(tierLabels[variant.tier]);
  return { mode, band, label: band ? `${mode} · ${band}` : mode };
}

export function previewRateLabel(key: ModelRateComponent, t: Translator) {
  return key === "cacheWrite5m" || key === "cacheWrite1h"
    ? `${t("modelCatalog.cacheWrite")} · ${t(`modelCatalog.${key}`)}` : t(`modelCatalog.${key}`);
}

export type PreviewPriceChange = { key: string; model: string; variant?: ModelPricingVariant | undefined; rates: ModelRates };
export type PlannedPreviewPrice = PreviewPriceChange & { effectiveAt: number };
