import type { Translator } from "@/i18n/types";
import type { ModelPriceUnit, ModelRateComponent } from "./model";

export function pricePairUnit(unit: ModelPriceUnit, baseOnly: boolean) {
  if (baseOnly) return unit === "thousand" ? "landing.basePriceUnitThousand" : "landing.basePriceUnit";
  return unit === "thousand" ? "modelCatalog.pricePairThousand" : "landing.priceUnit";
}

export const priceLabels = { input: "modelCatalog.input", cached: "modelCatalog.cacheRead", output: "modelCatalog.output" } as const;

export const tierLabels = {
  standard: "modelCatalog.standardTier", flex: "modelCatalog.flexTier",
  priority: "modelCatalog.priorityTier", ultrafast: "modelCatalog.ultrafastTier",
} as const;

export function rateComponentLabel(key: ModelRateComponent, t: Translator) {
  if (key === "cacheWrite30m" || key === "cacheWrite12h") return t(`accountPricing.${key}`);
  return key === "cacheWrite5m" || key === "cacheWrite1h"
    ? `${t("modelCatalog.cacheWrite")} · ${t(`modelCatalog.${key}`)}` : t(`modelCatalog.${key}`);
}

export function inputRangeLabel(min: number | undefined, max: number | undefined, locale: string) {
  return [min ? `> ${min.toLocaleString(locale)}` : "", max === undefined ? "" : `≤ ${max.toLocaleString(locale)}`]
    .filter(Boolean).join(" – ");
}

export function inputRangeOptions(starts: readonly number[], locale: string) {
  return starts.map((after, index) => ({
    value: String(after), label: inputRangeLabel(after, starts[index + 1], locale),
  }));
}
