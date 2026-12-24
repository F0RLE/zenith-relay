import type { PriceSchedule, TokenRateSet } from "./pricing";

export type TierBands<T> = Partial<Record<PriceSchedule, Record<number, T>>>;
export type AccountSalePricing = {
  discountBps?: number;
  models?: Record<string, { discountBps?: number; tiers?: TierBands<TokenRateSet> }>;
};
export type PoolSaleDiscounts = { discountBps?: number; models?: Record<string, number> };
