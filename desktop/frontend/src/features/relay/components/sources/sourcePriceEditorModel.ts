import type { ApiModelPriceOverride, SourceSummary } from "@/features/relay/api/types";
import { PRICE_CONTEXT_THRESHOLDS, type LongContextRates, type PriceContextBand, type ResolvedModelPrice, type TokenPrice, type TokenRateSet } from "@/features/relay/api/types/pricing";
import { formatEditableModelPrice, parseEditableModelPrice } from "@/features/relay/modelPricing";
import { modelIdKey, uniqueModelIds } from "@shared/models/modelCatalog";
import { cacheWriteComponents, priceComponents, priceRangeStarts, type PriceBand, type PriceSchedule } from "@shared/pricing/pricing";

export { priceContextRanges, type PriceBand, type PriceSchedule } from "@shared/pricing/pricing";

export type SourceRateDraft = {
  input: string;
  output: string;
  cached: string;
  cacheWrite5m: string;
  cacheWrite1h: string;
  cacheWrite30m?: string;
  cacheWrite12h?: string;
  cacheWrite?: string;
};
export type SourcePriceDraft = SourceRateDraft & {
  schedules?: Partial<Record<string, SourceRateDraft>>;
};

export type SourcePriceDrafts = Record<string, SourcePriceDraft>;
export type SourcePriceDraftField = keyof SourceRateDraft;

const emptyDraft = (): SourcePriceDraft => ({ input: "", output: "", cached: "", cacheWrite5m: "", cacheWrite1h: "" });
const contextBands = Object.keys(PRICE_CONTEXT_THRESHOLDS) as PriceContextBand[];
const hasRates = (rates: TokenRateSet | undefined) => rates != null && Object.values(rates).some((value) => value != null);

export function sourcePriceQuote(detected: ApiModelPriceOverride | undefined, resolved: ResolvedModelPrice | undefined): TokenPrice | undefined {
  // A saved manual fallback is displayed through drafts, not as an automatic
  // placeholder: resetting it must not expose that same price as "automatic".
  if (resolved) return resolved.source === "manual" ? undefined : resolved.quote ?? undefined;
  // Older snapshots can still use this source's discovered quote, but a
  // pool-wide model quote has no source ownership and must never leak here.
  return detected ? overridePriceQuote(detected) : undefined;
}

function overridePriceQuote(price: ApiModelPriceOverride): TokenPrice {
  const {
    inputMicroUsdPerMillion: input, outputMicroUsdPerMillion: output,
    cachedInputMicroUsdPerMillion: cacheRead, cacheWrite5mMicroUsdPerMillion: cacheWrite5m,
    cacheWrite1hMicroUsdPerMillion: cacheWrite1h,
    cacheWrite30mMicroUsdPerMillion: cacheWrite30m, cacheWrite12hMicroUsdPerMillion: cacheWrite12h,
    cacheWriteMicroUsdPerMillion: cacheWrite, ...schedules
  } = price;
  return {
    input, output, cacheRead: cacheRead ?? undefined, cacheWrite5m: cacheWrite5m ?? undefined,
    cacheWrite1h: cacheWrite1h ?? undefined, cacheWrite30m: cacheWrite30m ?? undefined,
    cacheWrite12h: cacheWrite12h ?? undefined, cacheWrite: cacheWrite ?? undefined, ...schedules,
  };
}

const hasDraftRates = (draft: SourceRateDraft | undefined) => draft != null && Object.values(draft).some((value) => typeof value === "string" && value.trim() !== "");

/** Tier pricing from a quote; route capabilities are checked separately. */
export function publishedPriceTiers(price: TokenPrice | undefined, draft?: SourcePriceDraft): PriceSchedule[] {
  return ["standard", ...(["flex", "priority", "ultrafast"] as const).filter((tier) =>
    hasRates(price?.[tier]) || hasDraftRates(draft?.schedules?.[tier])
    || contextBands.some((band) => hasRates(price?.[band]?.[tier]) || hasDraftRates(draft?.schedules?.[`${band}.${tier}`])))];
}

/** Price thresholds belong to a particular quote and tier, not the context limit. */
export function publishedPriceBands(price: TokenPrice | undefined, draft?: SourcePriceDraft, tier: PriceSchedule = "standard"): PriceBand[] {
  return ["base", ...contextBands.filter((band) =>
    hasRates(price?.[band]?.[tier]) || hasDraftRates(draft?.schedules?.[`${band}.${tier}`]))];
}

const threshold = (band: PriceBand) => band === "base" ? 0 : PRICE_CONTEXT_THRESHOLDS[band];

export function groupPriceBands(rows: readonly { bands: PriceBand[] }[]) {
  const byThreshold = new Map(rows.flatMap(row => row.bands.map(band => [threshold(band), band] as const)));
  return priceRangeStarts([...byThreshold.keys()]).map(start => byThreshold.get(start) ?? "base");
}

/** A group selection must never create a new manual schedule on a flatter model. */
export function applicablePriceBand(bands: PriceBand[], selected: PriceBand) {
  return bands.filter(band => threshold(band) <= threshold(selected)).at(-1) ?? "base";
}

export function sourcePriceCacheWrites(price: TokenPrice | undefined, draft?: SourcePriceDraft) {
  const rates = [price, price?.flex, price?.priority, price?.ultrafast, ...contextBands.flatMap((band) => Object.values(price?.[band] ?? {}))];
  const drafts = [draft, ...Object.values(draft?.schedules ?? {})];
  return cacheWriteComponents.filter(key =>
    rates.some(rate => rate?.[key] != null) || drafts.some(rate => rate?.[key]?.trim()));
}

export function sourcePriceModels(source: Pick<SourceSummary, "modelPriceOverrides" | "detectedModelPrices" | "allowedModels" | "excludedModels" | "models">) {
  // Rust projects the complete inventory in catalog/manual order. Filters and
  // prices must not move disabled models or replace their original spelling.
  return uniqueModelIds([
    ...source.models,
    ...source.allowedModels,
    ...source.excludedModels,
    ...Object.keys(source.modelPriceOverrides ?? {}),
    ...Object.keys(source.detectedModelPrices ?? {}),
  ]);
}

export function removeSourcePriceDraft(drafts: SourcePriceDrafts, model: string): SourcePriceDrafts {
  const updatedDrafts = { ...drafts };
  delete updatedDrafts[modelIdKey(model)];
  return updatedDrafts;
}

export function sourcePriceDrafts(prices: Record<string, ApiModelPriceOverride>): SourcePriceDrafts {
  return Object.fromEntries(Object.entries(prices).map(([model, price]) =>
    [modelIdKey(model), quoteDraft(overridePriceQuote(price))]));
}

export function parseSourcePriceDrafts(drafts: SourcePriceDrafts): Record<string, ApiModelPriceOverride> | null {
  const prices: Record<string, ApiModelPriceOverride> = {};
  for (const [model, draft] of Object.entries(drafts)) {
    const { input, output, cacheRead, ...writes } = parseRateDraft(draft) ?? {};
    if (input == null || output == null) return null;
    prices[model] = {
      inputMicroUsdPerMillion: input,
      outputMicroUsdPerMillion: output,
      ...(cacheRead == null ? {} : { cachedInputMicroUsdPerMillion: cacheRead }),
    };
    for (const field of cacheWriteComponents) {
      if (writes[field] != null) prices[model][`${field}MicroUsdPerMillion`] = writes[field];
    }
    for (const [key, schedule] of Object.entries(draft.schedules ?? {})) {
      if (!schedule) continue;
      const rates = parseRateDraft(schedule);
      if (rates === null) return null;
      if (!Object.keys(rates).length) continue;
      if (key === "flex" || key === "priority" || key === "ultrafast") prices[model][key] = rates;
      else {
        const [band, tier] = key.split(".");
        if (!isContextBand(band)
          || (tier !== "standard" && tier !== "flex" && tier !== "priority" && tier !== "ultrafast")) return null;
        const bands: LongContextRates = prices[model][band] ?? {};
        bands[tier] = rates;
        prices[model][band] = bands;
      }
    }
  }
  return prices;
}

export function priceScheduleKey(band: PriceBand, tier: PriceSchedule) {
  return band === "base" ? tier : `${band}.${tier}`;
}

function rateDraft(rates: TokenRateSet): SourceRateDraft {
  return {
    input: formatEditableModelPrice(rates.input),
    output: formatEditableModelPrice(rates.output),
    cached: formatEditableModelPrice(rates.cacheRead),
    cacheWrite5m: formatEditableModelPrice(rates.cacheWrite5m),
    cacheWrite1h: formatEditableModelPrice(rates.cacheWrite1h),
    ...(rates.cacheWrite30m == null ? {} : { cacheWrite30m: formatEditableModelPrice(rates.cacheWrite30m) }),
    ...(rates.cacheWrite12h == null ? {} : { cacheWrite12h: formatEditableModelPrice(rates.cacheWrite12h) }),
    ...(rates.cacheWrite == null ? {} : { cacheWrite: formatEditableModelPrice(rates.cacheWrite) }),
  };
}

function quoteDraft(price: TokenPrice): SourcePriceDraft {
  const schedules: Record<string, SourceRateDraft> = {};
  for (const tier of ["flex", "priority", "ultrafast"] as const) {
    if (price[tier]) schedules[tier] = rateDraft(price[tier]);
  }
  for (const band of contextBands) {
    for (const tier of ["standard", "flex", "priority", "ultrafast"] as const) {
      if (price[band]?.[tier]) schedules[`${band}.${tier}`] = rateDraft(price[band][tier]);
    }
  }
  return { ...rateDraft(price), schedules };
}

export function selectedPriceRates(price: TokenPrice | undefined, band: PriceBand, tier: PriceSchedule): TokenRateSet {
  if (!price) return {};
  const base: TokenRateSet = {};
  const schedule = tier === "standard" ? price : price[tier];
  for (const field of priceComponents) {
    if (schedule?.[field] != null) base[field] = schedule[field];
  }
  const above = band === "base" ? undefined : contextBands
    .filter((candidate) => PRICE_CONTEXT_THRESHOLDS[candidate] <= PRICE_CONTEXT_THRESHOLDS[band])
    .reverse().map((candidate) => price[candidate]?.[tier]).find(hasRates);
  // Match Rust's TokenRateSet::overlay: an absent field never erases a
  // same-tier base rate, while a measured zero remains a real override.
  return { ...base, ...Object.fromEntries(Object.entries(above ?? {}).filter(([, value]) => value != null)) };
}

export function updateSourcePriceScheduleDraft(
  drafts: SourcePriceDrafts, model: string, band: PriceBand, tier: PriceSchedule,
  field: SourcePriceDraftField, text: string, inherited?: TokenPrice,
): SourcePriceDrafts {
  const key = modelIdKey(model);
  const draft = drafts[key] ?? (inherited ? quoteDraft(inherited) : emptyDraft());
  if (band === "base" && tier === "standard") {
    return { ...drafts, [key]: { ...draft, [field]: text } };
  }
  const schedule = priceScheduleKey(band, tier);
  return {
    ...drafts,
    [key]: { ...draft, schedules: { ...draft.schedules, [schedule]: {
      ...(draft.schedules?.[schedule] ?? emptyDraft()), [field]: text,
    } } },
  };
}

function parseRateDraft(draft: SourceRateDraft): TokenRateSet | null {
  const rates: TokenRateSet = {};
  for (const field of priceComponents) {
    const value = optionalSourcePrice(draft[field === "cacheRead" ? "cached" : field]);
    if (value === null) return null;
    if (value !== undefined) rates[field] = value;
  }
  return rates;
}

function optionalSourcePrice(priceText: string | undefined) {
  const text = priceText ?? "";
  return text.trim() === "" ? undefined : parseEditableModelPrice(text);
}

function isContextBand(band: string | undefined): band is PriceContextBand {
  return band != null && Object.hasOwn(PRICE_CONTEXT_THRESHOLDS, band);
}
