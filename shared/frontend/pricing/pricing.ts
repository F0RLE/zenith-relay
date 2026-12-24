export type ApiEquivalentSummary = {
  microUsd: number;
  pricedTokens: number;
  unpricedTokens: number;
};

export const cacheWriteWindows = {
  messages: { short: "cacheWrite5m", long: "cacheWrite1h" },
  responses: { short: "cacheWrite30m", long: "cacheWrite12h" },
} as const;
export const cacheWriteComponents = ["cacheWrite", ...Object.values(cacheWriteWindows.messages),
  ...Object.values(cacheWriteWindows.responses)] as const;
export const priceComponents = ["input", "output", "cacheRead", ...cacheWriteComponents] as const;
export type TokenRateSet = Partial<Record<typeof priceComponents[number], number | undefined>>;

const CONTEXT_PRICE_FIELDS = ["above100k", "above128k", "above200k", "above272k", "above512k"] as const;

export type PriceContextBand = (typeof CONTEXT_PRICE_FIELDS)[number];
/** The tariff field encodes its input-token threshold, not a context limit. */
export const PRICE_CONTEXT_THRESHOLDS = Object.fromEntries(
  CONTEXT_PRICE_FIELDS.map((field) => [field, Number(field.slice("above".length, -1)) * 1000]),
) as Readonly<Record<PriceContextBand, number>>;

export type PriceBand = "base" | PriceContextBand;
export type PriceSchedule = "standard" | "flex" | "priority" | "ultrafast";

/** A group changes price at every published threshold, including those on other pages. */
export function priceRangeStarts(thresholds: readonly number[]) {
  return [...new Set([0, ...thresholds])].sort((a, b) => a - b);
}

export function priceContextRanges(bands: readonly PriceBand[]) {
  return bands.map((band, index) => {
    const next = bands[index + 1];
    return {
      band,
      min: band === "base" ? undefined : PRICE_CONTEXT_THRESHOLDS[band],
      max: next && next !== "base" ? PRICE_CONTEXT_THRESHOLDS[next] : undefined,
    };
  });
}
