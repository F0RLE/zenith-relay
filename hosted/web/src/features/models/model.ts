import { formatNumber } from "@shared/formatting/numberFormatting";
import type { Locale } from "@/i18n/catalog";
import type { Listing, ModelFormats, SupplierTerms } from "@/api/models/catalog";
import type { Comparison, PricePair, PublishedComparisons } from "@/api/models/priceComparison";
import { higherRate, modelRate } from "@/pricing/retailRate";
import { tariffBand, tariffRates } from "./supplierTerms";
export { modelRate } from "@/pricing/retailRate";
import { PRICE_CONTEXT_THRESHOLDS, priceContextRanges, type PriceBand, type PriceSchedule, type TokenRateSet } from "@shared/pricing/pricing";

/** Exact decimal USD per million. Missing is not free. */
export type ModelRateComponent = keyof TokenRateSet;
export type ModelRates = Partial<Record<ModelRateComponent, string | null>>;

/** The server qualifies matching models, context bands, tiers and cache rules. */
export interface ModelPriceComparison {
  referenceRates: ModelRates;
  source?: string | null;
  /** Supplied by the server, never calculated or rounded up by this UI. */
  savingsPercent?: Partial<Record<ModelRateComponent, number | null>>;
}

export interface ModelPricing {
  rates: ModelRates;
  comparison?: ModelPriceComparison;
}

export function publishedComparison(reference: Comparison): ModelPriceComparison {
  const percent = (tenths: number | null) => tenths === null ? null : tenths / 10;
  return {
    referenceRates: { input: reference.input, output: reference.output },
    source: reference.source,
    savingsPercent: { input: percent(reference.discount_tenths.input), output: percent(reference.discount_tenths.output) },
  };
}

export function publishedPricing({ rates, official, base_reference }: PublishedComparisons & {
  rates: PricePair<string> & { cached?: string };
}): ModelPricing {
  const reference = official ?? base_reference;
  return {
    rates: { input: rates.input, output: rates.output, ...(rates.cached !== undefined && { cacheRead: rates.cached }) },
    ...(reference && { comparison: publishedComparison(reference) }),
  };
}

export function pricingAtRange(
  base: ModelPricing, after: number, terms: SupplierTerms,
  references: PublishedComparisons["band_references"], protocol?: Listing["protocol"],
): ModelPricing {
  // The group can split one model's band across several intervals.
  const band = tariffBand(terms, after + 1);
  const reference = band && references?.find(item => item.after === band.after)?.reference;
  const comparison = reference ? publishedComparison(reference) : band ? undefined : base.comparison;
  return { rates: tariffRates(terms, after, protocol), ...(comparison && { comparison }) };
}

/** Resolved customer offers, not raw provider quotes or proof of route support.
 * The host resolves core overlays and qualifies retail comparisons before publishing.
 * Tier identities and input-token bands come from the shared pricing contract. */
export interface ModelPricingVariant extends ModelPricing {
  id: string;
  tier: PriceSchedule;
  contextBand: PriceBand;
}

export interface CustomerModel extends ModelPricing {
  id: string;
  name: string;
  protocols: string[];
  formats?: ModelFormats;
  publishedTariff?: { terms: NonNullable<Listing["terms"]>; protocol: Listing["protocol"] };
  bandReferences?: Listing["band_references"];
  scheduledChange?: Listing["scheduled_change"];
  pricePublication?: Listing["price_publication"];
  publisher?: string;
  /** Stable company identity from Relay catalog metadata, never the account/source kind. */
  catalogProvider?: string | null;
  contextTokens?: number | null;
  pricingVariants?: readonly ModelPricingVariant[];
  defaultPricingVariantId?: string;
}

export function selectedModelVariant(model: CustomerModel, selectedId?: string) {
  const variants = model.pricingVariants ?? [];
  return variants.find(variant => variant.id === selectedId)
    ?? variants.find(variant => variant.id === model.defaultPricingVariantId) ?? variants[0];
}

/** Price bands describe input-token rates, not the model's maximum context. */
export function modelContextRanges(model: CustomerModel, tier: PriceSchedule) {
  const bands = [...new Set((model.pricingVariants ?? []).filter(variant => variant.tier === tier).map(variant => variant.contextBand))];
  const threshold = (band: PriceBand) => band === "base" ? 0 : PRICE_CONTEXT_THRESHOLDS[band];
  return priceContextRanges(bands.sort((left, right) => threshold(left) - threshold(right)));
}

export function pricePresentation(model: ModelPricing, component: ModelRateComponent) {
  const price = modelRate(model.rates[component]);
  const reference = modelRate(model.comparison?.referenceRates[component]);
  const supplied = model.comparison?.savingsPercent?.[component];
  // A verified pair is still useful when one side is equal or more expensive.
  const comparable = price !== null && reference !== null && (supplied == null || higherRate(reference, price));
  const discount = comparable && typeof supplied === "number" && Number.isFinite(supplied)
    && supplied > 0 && supplied <= 100 && (supplied < 100 || price === "0") ? supplied : null;
  return { price, reference: comparable ? reference : null, discount };
}

export function pricePairPresentation(pricing: ModelPricing) {
  const input = pricePresentation(pricing, "input"), output = pricePresentation(pricing, "output");
  return {
    rates: { input: input.price, output: output.price },
    reference: input.reference === null && output.reference === null ? null : {
      rates: { input: input.reference, output: output.reference },
      savings: { input: input.discount, output: output.discount },
      source: pricing.comparison?.source ?? null,
    },
  };
}

export type ModelPriceUnit = "million" | "thousand";

export function formatModelPrice(value: string | null, locale: Locale, minimumFractionDigits = 0, unit: ModelPriceUnit = "million"): string {
  const rate = modelRate(value);
  if (rate === null) return "—";
  let displayRate = rate;
  if (unit === "thousand") {
    // Move the decimal point without a floating-point round trip.
    const [whole, fraction = ""] = rate.split(".");
    const digits = whole!.padStart(4, "0");
    displayRate = `${digits.slice(0, -3)}.${digits.slice(-3)}${fraction}`;
  }
  return `$${formatNumber(displayRate as Intl.StringNumericLiteral, locale, {
    minimumFractionDigits, maximumFractionDigits: unit === "thousand" ? 15 : 12,
  })}`;
}
