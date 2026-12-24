import type { Rule, SupplierComponent, SupplierRates, SupplierTerms } from "@/api/models/catalog";
import { cacheWriteWindows } from "@shared/pricing/pricing";
import type { Translator } from "@/i18n/types";
import { priceLabels, rateComponentLabel } from "./priceLabels";
import type { ModelRateComponent, ModelRates } from "./model";

export function tariffBand(terms: SupplierTerms, inputs: number) {
  return terms.bands?.filter(band => inputs > band.after).at(-1);
}

export function termsAt(terms: SupplierTerms, inputs: number): SupplierRates {
  const { bands, ...base } = terms;
  return { ...base, ...tariffBand(terms, inputs)?.rates };
}

export function tariffRates(terms: SupplierTerms, after: number, protocol: Rule["wire"]): ModelRates {
  const rates = termsAt(terms, after + 1);
  return {
    input: rates.input ?? null, output: rates.output ?? null, cacheRead: rates.cached ?? null,
    ...supplierWrites(rates, protocol),
  };
}

export function quoteRates(terms: SupplierTerms, after: number, protocol: Rule["wire"]): Partial<Record<ModelRateComponent, string>> {
  const rates = tariffRates(terms, after, protocol);
  return Object.fromEntries(Object.entries(rates).filter((entry): entry is [string, string] => entry[1] != null));
}

export function supplierWrites(terms: SupplierRates | null | undefined, wire: Rule["wire"]) {
  if (!terms || (wire !== "responses" && wire !== "messages")) return {};
  const windows = cacheWriteWindows[wire];
  return {
    ...(terms.short !== undefined && { [windows.short]: terms.short }),
    ...(terms.long !== undefined && { [windows.long]: terms.long }),
  };
}

export function supplierPriceLabel(t: Translator, key: SupplierComponent, wire: Rule["wire"]) {
  if (key !== "short" && key !== "long") return t(priceLabels[key]);
  return wire === "messages" || wire === "responses"
    ? rateComponentLabel(cacheWriteWindows[wire][key], t) : t("modelCatalog.cacheWrite");
}
