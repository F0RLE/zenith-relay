import type { AccountSalePricing, TierBands } from "@shared/pricing/saleTypes";
import { PRICE_CONTEXT_THRESHOLDS, priceComponents, type PriceContextBand, type PriceSchedule, type TokenRateSet } from "@shared/pricing/pricing";

export { priceComponents };
export const salePriceTiers = ["standard", "flex", "priority", "ultrafast"] as const;
export type RateKey = typeof priceComponents[number];

export type TokenPriceReference = TokenRateSet & Partial<Record<Exclude<PriceSchedule, "standard">, TokenRateSet>>
  & Partial<Record<PriceContextBand, Partial<Record<PriceSchedule, TokenRateSet>>>>;
type RateDraft = Partial<Record<RateKey, string>>;
type ModelDraft = { discount: string; tiers: TierBands<RateDraft> };
export type AccountPricingDraft = { discount: string; models: Record<string, ModelDraft> };
export type SaleDiscounts = { groups?: Record<string, number>; models?: Record<string, number> };
export type SaleBand = { account_supply?: boolean; catalog?: TokenRateSet; inherited: TokenRateSet; minimum: TokenRateSet; maximum: TokenRateSet };
export type ModelSaleRates = Partial<Record<RateKey, string | null>>;

export const maxSaleRate = 1_000_000_000_000;
const maxPriceThreshold = 10_000_000;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);
const isIntegerIn = (value: unknown, max: number) =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 && value <= max;
const hasOnly = (value: Record<string, unknown>, keys: readonly string[]) =>
  Object.keys(value).every(key => keys.includes(key));
const isDiscount = (value: unknown) => value === undefined || isIntegerIn(value, 10_000);

// Match the local store's model_id_key without merging non-ASCII identifiers.
export const saleModelKey = (id: string) => id.trim().replace(/[A-Z]/g, c => c.toLowerCase());

export function isTokenRateSet(value: unknown): value is TokenRateSet {
  return isRecord(value) && hasOnly(value, priceComponents)
    && Object.values(value).every(rate => isIntegerIn(rate, maxSaleRate));
}

export function isSaleBand(value: unknown): value is SaleBand {
  if (!isRecord(value)) return false;
  const { catalog, inherited, minimum, maximum } = value;
  return (value.account_supply === undefined || typeof value.account_supply === "boolean")
    && (catalog === undefined || isTokenRateSet(catalog)) && isTokenRateSet(inherited) && isTokenRateSet(minimum) && isTokenRateSet(maximum)
    && priceComponents.every(key => minimum[key] === undefined ? maximum[key] === undefined
      : maximum[key] !== undefined && minimum[key] <= maximum[key]);
}

export function isTokenPriceReference(value: unknown): value is TokenPriceReference {
  return isRecord(value) && Object.entries(value).every(([key, rates]) => {
    if ((priceComponents as readonly string[]).includes(key)) return isIntegerIn(rates, maxSaleRate);
    if ((salePriceTiers as readonly string[]).slice(1).includes(key)) return isTokenRateSet(rates);
    return Object.hasOwn(PRICE_CONTEXT_THRESHOLDS, key) && isRecord(rates) && hasOnly(rates, salePriceTiers)
      && Object.values(rates).every(isTokenRateSet);
  });
}

type ModelCheck = (key: unknown) => boolean;
export function isSaleDiscounts(value: unknown, model: ModelCheck): value is SaleDiscounts {
  return isRecord(value) && hasOnly(value, ["groups", "models"])
    && (value["groups"] === undefined || isRecord(value["groups"]) && Object.entries(value["groups"])
      .every(([key, discount]) => /^[a-z0-9][a-z0-9_-]{0,63}$/.test(key) && isIntegerIn(discount, 10_000)))
    && (value["models"] === undefined || isRecord(value["models"]) && Object.entries(value["models"])
      .every(([key, discount]) => model(key) && key === saleModelKey(key) && isIntegerIn(discount, 10_000)));
}

export function isAccountSalePricing(value: unknown, model: ModelCheck): value is AccountSalePricing {
  return isRecord(value) && hasOnly(value, ["discountBps", "models"]) && isDiscount(value["discountBps"])
    && (value["models"] === undefined || isRecord(value["models"]) && Object.entries(value["models"])
      .every(([key, entry]) => model(key) && key === saleModelKey(key) && isRecord(entry)
        && hasOnly(entry, ["discountBps", "tiers"]) && isDiscount(entry["discountBps"])
        && (entry["tiers"] === undefined || isRecord(entry["tiers"]) && hasOnly(entry["tiers"], salePriceTiers)
          && Object.values(entry["tiers"]).every(bands => isRecord(bands) && Object.keys(bands).length > 0 && Object.keys(bands).length <= 8
            && Object.entries(bands).every(([threshold, rates]) => /^(0|[1-9]\d*)$/.test(threshold)
              && isIntegerIn(Number(threshold), maxPriceThreshold) && isTokenRateSet(rates) && Object.keys(rates).length > 0)))));
}

export function microRateText(value: number | undefined) {
  if (value === undefined) return "";
  return (value / 1_000_000).toFixed(6).replace(/0+$/, "").replace(/\.$/, "");
}

export function parseDiscount(value: string): number | null | undefined {
  const text = value.trim().replace(",", ".");
  if (!text) return undefined;
  const match = /^(\d{1,3})(?:\.(\d{1,2}))?$/.exec(text);
  if (!match) return null;
  const result = Number(match[1]) * 100 + Number((match[2] ?? "").padEnd(2, "0"));
  return result <= 10_000 ? result : null;
}

export function parsePriceCell(value: string): number | null | undefined {
  const text = value.trim().replace(",", ".");
  if (!text) return undefined;
  const match = /^(\d{1,7})(?:\.(\d{1,6}))?$/.exec(text);
  if (!match) return null;
  const result = Number(match[1]) * 1_000_000 + Number((match[2] ?? "").padEnd(6, "0"));
  return result <= maxSaleRate ? result : null;
}

export const discountText = (bps: number | undefined) => bps === undefined ? "" : String(bps / 100);
export const emptyModelPriceDraft = (): ModelDraft => ({ discount: "", tiers: {} });

export function salePricingDraft(saved: AccountSalePricing = {}): AccountPricingDraft {
  const models: AccountPricingDraft["models"] = Object.create(null);
  for (const [model, entry] of Object.entries(saved.models ?? {})) {
    const tiers: ModelDraft["tiers"] = {};
    for (const tier of salePriceTiers) {
      const bands = entry.tiers?.[tier];
      if (!bands) continue;
      tiers[tier] = Object.fromEntries(Object.entries(bands).map(([n, rates]) => [n, quoteRateText(rates)]));
    }
    models[model] = { discount: discountText(entry.discountBps), tiers };
  }
  return { discount: discountText(saved.discountBps), models };
}

export function parseSalePricing(draft: AccountPricingDraft): AccountSalePricing | null {
  const discountBps = parseDiscount(draft.discount);
  if (discountBps === null) return null;
  const models: NonNullable<AccountSalePricing["models"]> = Object.create(null);
  for (const [id, entry] of Object.entries(draft.models)) {
    const discount = parseDiscount(entry.discount);
    if (discount === null) return null;
    const tiers: TierBands<TokenRateSet> = {};
    for (const tier of salePriceTiers) {
      const bands: Record<number, TokenRateSet> = {};
      for (const [n, row] of Object.entries(entry.tiers[tier] ?? {})) {
        const threshold = Number(n);
        if (!Number.isSafeInteger(threshold) || threshold < 0 || threshold > maxPriceThreshold) return null;
        const rates: TokenRateSet = {};
        for (const component of priceComponents) {
          const rate = parsePriceCell(row[component] ?? "");
          if (rate === null) return null;
          if (rate !== undefined) rates[component] = rate;
        }
        if (Object.keys(rates).length) bands[threshold] = rates;
      }
      if (Object.keys(bands).length > 8) return null;
      if (Object.keys(bands).length) tiers[tier] = bands;
    }
    if (discount !== undefined || Object.keys(tiers).length)
      models[id] = { ...(discount !== undefined && { discountBps: discount }), ...(Object.keys(tiers).length && { tiers }) };
  }
  return { ...(discountBps !== undefined && { discountBps }), ...(Object.keys(models).length && { models }) };
}

export function referenceBands(reference: TokenPriceReference | undefined, tier: PriceSchedule) {
  const rates: Record<number, TokenRateSet> = {};
  if (reference) {
    const base = tier === "standard"
      ? Object.fromEntries(priceComponents.map(key => [key, reference[key]]))
      : reference[tier];
    if (base && Object.values(base).some(value => value !== undefined)) rates[0] = base;
    for (const [key, threshold] of Object.entries(PRICE_CONTEXT_THRESHOLDS)) {
      const above = reference[key as PriceContextBand]?.[tier];
      if (above && Object.values(above).some(value => value !== undefined)) rates[threshold] = { ...base, ...above };
    }
  }
  return rates;
}

// Only the catalog and existing overrides define bands. A stale selection
// (e.g. after resetting the model) must not create another price rule.
export function priceEditorSelection(reference: TokenPriceReference | undefined, tiers: ModelDraft["tiers"],
  selectedTier: PriceSchedule, selectedBand: number) {
  const eligible = salePriceTiers.filter(key => key === "standard" || tiers[key] || Object.keys(referenceBands(reference, key)).length);
  const tier = eligible.includes(selectedTier) ? selectedTier : "standard";
  const official = referenceBands(reference, tier);
  const overrides = tiers[tier] ?? {};
  const thresholds = [...new Set([0, ...Object.keys(official).map(Number), ...Object.keys(overrides).map(Number)])]
    .sort((a, b) => a - b);
  const bands = thresholds.filter((edge, index) => {
    const prior = thresholds[index - 1];
    return prior === undefined || overrides[edge] || overrides[prior]
      || priceComponents.some(key => official[edge]?.[key] !== official[prior]?.[key]);
  });
  const band = tier === selectedTier && bands.includes(selectedBand) ? selectedBand : 0;
  const source = thresholds.filter(edge => edge <= band && official[edge]).at(-1);
  return { eligible, tier, bands, band, references: source === undefined ? undefined : official[source] };
}

export const modelEntry = <T>(rows: Record<string, T> | undefined, key: string) =>
  rows && Object.hasOwn(rows, key) ? rows[key] : undefined;

export function inheritedDiscount(discounts: SaleDiscounts | undefined, model: string, publisher: string | null | undefined,
  account: number | null | undefined) {
  if (account != null) return { value: account, source: "accountDiscount" } as const;
  const override = modelEntry(discounts?.models, saleModelKey(model));
  if (override !== undefined) return { value: override, source: "modelDiscount" } as const;
  const group = modelEntry(discounts?.groups, publisher ?? "other");
  return { value: group ?? 0, source: group === undefined ? undefined : "groupDiscount" } as const;
}

export function discountedPrice(rate: number | undefined, bps: number) {
  if (rate === undefined) return undefined;
  return Number((BigInt(rate) * BigInt(10_000 - bps) + 9_999n) / 10_000n);
}

// A group/model price is independent of the supplier. Without a shared
// reference, conflicting quotes are not a tariff (not even the cheapest one).
export function modelSaleRates(band: SaleBand, bps: number | undefined): ModelSaleRates {
  const rates: ModelSaleRates = {};
  for (const key of priceComponents) {
    const price = discountedPrice(band.inherited[key], bps ?? 0);
    const min = band.minimum[key], max = band.maximum[key];
    const shared = bps === undefined ? undefined : discountedPrice(band.catalog?.[key], bps);
    const value = shared ?? price ?? min;
    if (value === undefined) continue;
    rates[key] = shared === undefined && min !== undefined && (min !== value || max !== value)
      ? null : microRateText(value);
  }
  return rates;
}

export function previewAccountRates(rates: TokenRateSet, inherited: TokenRateSet, bps: number) {
  const next = { ...rates };
  for (const key of priceComponents) {
    if (inherited[key] !== undefined) next[key] = discountedPrice(inherited[key], bps);
  }
  return next;
}

export function quoteRateText(rates: TokenRateSet): RateDraft {
  return Object.fromEntries(priceComponents.flatMap(key => rates[key] === undefined ? [] : [[key, microRateText(rates[key])]]));
}
