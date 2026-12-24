import type { ApiEquivalentSummary, PriceContextBand, TokenRateSet } from "@shared/pricing/pricing";
export { PRICE_CONTEXT_THRESHOLDS, type ApiEquivalentSummary, type PriceContextBand, type TokenRateSet } from "@shared/pricing/pricing";
export type { QuotaSnapshot, QuotaWindow, QuotaWindowUsage, SupplementalQuotaWindow } from "@shared/quota/quota";

export type ConsumeResetCreditResponse = {
  refreshed: boolean;
  refreshError?: string;
};

/** Components of the same API-price estimate, not separate billed charges. */
export type ApiEquivalentBreakdown = {
  input: ApiEquivalentSummary | null;
  uncachedInput: ApiEquivalentSummary | null;
  cacheRead: ApiEquivalentSummary | null;
  cacheWrite: ApiEquivalentSummary | null;
  output: ApiEquivalentSummary | null;
  image?: {
    inputText: ApiEquivalentSummary | null;
    inputImage: ApiEquivalentSummary | null;
    outputText: ApiEquivalentSummary | null;
    outputImage: ApiEquivalentSummary | null;
    svgInput: ApiEquivalentSummary | null;
    svgOutput: ApiEquivalentSummary | null;
  } | null;
};

export type PricingSourceSummary =
  | "provider"
  | "liteLlmExact"
  | "liteLlmCanonical"
  | "manual"
  | "mixed"
  | "unpriced";

export type CatalogStatus = "current" | "stale" | "updating" | "unloaded" | "error";

/** Freshness and provenance of the LiteLLM-backed API-equivalent estimate. */
export type PricingMetadata = {
  catalogRevision?: string | null;
  catalogFetchedAtMs?: number | null;
  /** Optional so snapshots produced before the pricing contract remain readable. */
  catalogStale?: boolean;
  catalogStatus?: CatalogStatus;
  priceSource?: PricingSourceSummary;
  unpricedTokens?: number;
};

export type PriceSchedules = {
  flex?: TokenRateSet | undefined;
  priority?: TokenRateSet | undefined;
  ultrafast?: TokenRateSet | undefined;
} & Partial<Record<PriceContextBand, LongContextRates | undefined>>;

export type ApiModelPriceOverride = PriceSchedules & {
  inputMicroUsdPerMillion: number;
  cachedInputMicroUsdPerMillion?: number | null | undefined;
  cacheWrite5mMicroUsdPerMillion?: number | null | undefined;
  cacheWrite1hMicroUsdPerMillion?: number | null | undefined;
  cacheWrite30mMicroUsdPerMillion?: number | null | undefined;
  cacheWrite12hMicroUsdPerMillion?: number | null | undefined;
  cacheWriteMicroUsdPerMillion?: number | null | undefined;
  outputMicroUsdPerMillion: number;
};

export type LongContextRates = {
  standard?: TokenRateSet;
  flex?: TokenRateSet;
  priority?: TokenRateSet;
  ultrafast?: TokenRateSet;
};

export type TokenPrice = TokenRateSet & PriceSchedules & {
  input: number;
  output: number;
};

/** Query-time price evidence scoped to one source. */
export type ResolvedModelPrice = {
  quote: TokenPrice | null;
  source: Exclude<PricingSourceSummary, "mixed">;
  catalogRevision: string | null;
  catalogFetchedAtMs: number | null;
  stale: boolean;
};
