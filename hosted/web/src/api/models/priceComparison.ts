import { canonicalRetailRate, higherRate } from "@/pricing/retailRate";
import { record } from "../control";
import { publicHttpsUrl } from "../public/publicConfig";

export type PricePair<T> = { input: T; output: T };
export type Comparison = PricePair<string> & { source: string | null; discount_tenths: PricePair<number | null> };
export interface PublishedComparisons {
  official: (Comparison & { source: string }) | null;
  base_reference?: Comparison;
  band_references?: { after: number; reference: Comparison }[];
}

const invalid = (): never => { throw new Error("Invalid price comparison"); };

export function textRate(value: unknown) {
  const rate = canonicalRetailRate(value);
  return rate && rate.indexOf(".") <= 12 ? rate : null;
}

export function exactPricePair(row: Record<string, unknown>): PricePair<string> {
  const { input, output } = row;
  if (typeof input !== "string" || typeof output !== "string" || textRate(input) !== input || textRate(output) !== output) return invalid();
  return { input, output };
}

export function parseComparison(value: unknown, rates: PricePair<string>): Comparison {
  if (!record(value) || !record(value.discount_tenths)) return invalid();
  const reference = exactPricePair(value), values = value.discount_tenths;
  const discount = (side: keyof typeof reference) => {
    const amount = values[side];
    if (amount === null) return null;
    if (typeof amount !== "number" || !Number.isInteger(amount) || amount < 1 || amount > 1000 || !higherRate(reference[side], rates[side])
      || (amount === 1000) !== (rates[side] === "0.000000000000")) return invalid();
    return amount;
  };
  const source = value.source === null ? null : publicHttpsUrl(value.source);
  return { ...reference, source, discount_tenths: { input: discount("input"), output: discount("output") } };
}

export function parseComparisons(row: Record<string, unknown>, rates: PricePair<string>, baseOnly: boolean): PublishedComparisons {
  const { official, base_reference: base } = row;
  if (official == null && base === undefined) return { official: null };
  if (official != null && (baseOnly || base !== undefined)) return invalid();
  const pair = parseComparison(official ?? base, rates);
  if (base === undefined) return pair.source === null ? invalid() : { official: { ...pair, source: pair.source } };
  if (pair.source !== null && !baseOnly) return invalid();
  return { official: null, base_reference: pair };
}
