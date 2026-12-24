import { formatNumber } from "../formatting/numberFormatting";

/** Refresh evidence only; does not determine whether inference can be routed. */
export type RefreshStatus = "unknown" | "fresh" | "stale" | "unsupported";

export type SourceStats = {
  provider: "zenith" | "openrouter" | "sub2api" | "new_api" | "billing" | "deepseek" | "siliconflow" | "moonshot" | "unsupported";
  balanceMicroUsd: number | null;
  spentMicroUsd: number | null;
  requests: number | null;
  totalTokens: number | null;
  status?: SourceStatsStatus;
  balanceKind?: "wallet" | "key_quota" | "subscription";
  balanceUnlimited?: boolean;
  amounts?: SourceStatsAmount[];
  asOfMs?: number | null;
  stale?: boolean;
  refreshError?: SourceStatsStatus | null;
};

export type SourceStatsStatus = "available" | "unsupported" | "unauthorized" | "rate_limited" | "unavailable" | "invalid_response";
export type SourceStatsAmount = {
  currency: "USD" | "CNY" | "CREDITS";
  balanceMicros: number | null;
  spentMicros: number | null;
};

export type SourceObservations = {
  /** Models and balance have independent freshness. */
  refreshState?: { models: RefreshStatus; balance: RefreshStatus };
  /** Cached provider observations, not a new provider request. */
  providerStats?: SourceStats | null;
};

export function sourceStatsStatus(stats: SourceStats): SourceStatsStatus {
  const status = stats.status ?? "available";
  return status === "available" && stats.provider === "unsupported" ? "unsupported" : status;
}

export function sourceStatsAmounts(stats: SourceStats | null | undefined): SourceStatsAmount[] {
  if (!stats || sourceStatsStatus(stats) !== "available") return [];
  if (stats.amounts?.length) return stats.amounts;
  return [{ currency: "USD", balanceMicros: stats.balanceMicroUsd, spentMicros: stats.spentMicroUsd }];
}

export function formatSourceAmount(micros: number, currency: SourceStatsAmount["currency"], locale: string): string {
  return formatNumber(micros / 1_000_000, locale, currency === "CREDITS"
    ? { maximumFractionDigits: 2 }
    : { style: "currency", currency, minimumFractionDigits: 2, maximumFractionDigits: 2 });
}
