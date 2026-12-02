export type DefaultServiceTier = "standard" | "fast" | "ultrafast";

export const fullQuotaBasisPoints = 10_000;
export const quotaLimitStep = 10;

export type QuotaWindow = {
  kind: "primary" | "secondary";
  providerCycleId?: string | null;
  windowStartMs?: number | null;
  availableBasisPoints: number | null;
  explicitlyFull: boolean | null;
  resetAtMs: number | null;
  windowMinutes: number | null;
  observedAtMs: number;
};

export type SupplementalQuotaWindow = {
  id: string;
  label: string;
  serviceTier?: DefaultServiceTier | null;
  window: QuotaWindow;
};

export type QuotaSnapshot = {
  primary: QuotaWindow | null;
  secondary: QuotaWindow | null;
  supplemental?: SupplementalQuotaWindow[];
  limitReached: boolean;
  resetCreditsAvailable: number | null;
  /** Provider-reported credits in millionths of one credit; informational only. */
  availableCreditsMicroUnits?: number | null;
  /** Fresh positive or unlimited provider credits keep an exhausted account eligible. */
  providerCreditsAvailable?: boolean;
  providerCreditsUnlimited?: boolean;
  /** Complete ledger observation; passive quota headers never advance it. */
  providerCreditsObservedAtMs?: number | null;
  directBalanceMicroUsd?: number | null;
  updatedAtMs: number | null;
  error: { code: string; occurredAtMs: number } | null;
};

export type QuotaWindowUsage = {
  ledgerKey: string;
  kind: "primary" | "secondary";
  windowStartMs: number;
  observedAtMs: number;
  windowMinutes: number;
  resetAtMs: number;
  availableBasisPoints: number;
  calibration: {
    profileId: string;
    workload: string;
    cacheBand: number | null;
    outputBand: number | null;
    medianMicroUsd: number | null;
    lowMicroUsd: number;
    highMicroUsd: number;
    accountCount: number;
    profileCount?: number;
    pricingCoverageBasisPoints?: number;
    observedAtMs: number;
    validUntilMs: number;
  };
};
