import type { FormatText } from "../formatting/formatText";
import { fullQuotaBasisPoints, isQuotaBasisPoints, quotaComplement, quotaReserveReached, type DefaultServiceTier, type QuotaSnapshot, type QuotaWindow, type SupplementalQuotaWindow } from "./quota";
import { formatCompactPercent, formatNumber } from "../formatting/numberFormatting";

export function formatRemainingTime(targetMs: number, nowMs: number, t: FormatText) {
  const totalSeconds = Math.max(0, Math.floor((targetMs - nowMs) / 1_000));
  if (totalSeconds >= 86_400) return t("timeShort.days", { count: Math.floor(totalSeconds / 86_400) });
  if (totalSeconds >= 3_600) return `${t("timeShort.hours", { count: Math.floor(totalSeconds / 3_600) })} ${t("timeShort.minutes", { count: Math.floor(totalSeconds % 3_600 / 60) })}`;
  if (totalSeconds >= 60) return `${t("timeShort.minutes", { count: Math.floor(totalSeconds / 60) })} ${t("timeShort.seconds", { count: totalSeconds % 60 })}`;
  return t("timeShort.seconds", { count: totalSeconds });
}

export function formatDetailedRemainingTime(targetMs: number, nowMs: number, t: FormatText) {
  const totalMinutes = Math.max(0, Math.floor((targetMs - nowMs) / 60_000));
  if (totalMinutes < 1_440) return formatRemainingTime(targetMs, nowMs, t);
  return `${t("timeShort.days", { count: Math.floor(totalMinutes / 1_440) })} ${t("timeShort.hours", { count: Math.floor(totalMinutes % 1_440 / 60) })} ${t("timeShort.minutes", { count: totalMinutes % 60 })}`;
}

export function formatWindowDuration(minutes: number | null, locale: string, fallback: string) {
  if (!minutes) return fallback;
  const units: Array<[number, Intl.NumberFormatOptions["unit"]]> = [[10_080, "week"], [1_440, "day"], [60, "hour"], [1, "minute"]];
  const matching = units.find(([size]) => minutes % size === 0) ?? [1, "minute" as Intl.NumberFormatOptions["unit"]] as const;
  const [size, unit] = matching;
  return formatNumber(minutes / size, locale, { style: "unit", unit, unitDisplay: "long", maximumFractionDigits: 1 });
}

export function formatQuotaRemaining(basisPoints: number | null, locale: string) {
  return basisPoints == null ? "—" : formatCompactPercent(basisPoints / fullQuotaBasisPoints, locale, 1);
}

export function quotaMeterReading(window: Pick<QuotaWindow, "availableBasisPoints" | "resetAtMs"> | null, nowMs?: number) {
  const available = window?.availableBasisPoints ?? null;
  const remaining = isQuotaBasisPoints(available) ? available : null;
  const percent = remaining === null ? null : remaining / (fullQuotaBasisPoints / 100);
  const rounded = percent === null ? null : Math.round(percent);
  const label = percent === null ? null : percent > 0 && percent < 1 ? "<1"
    : percent > 99 && percent < 100 ? ">99" : String(rounded);
  const level = rounded === null ? "unknown" : rounded <= 5 ? "critical" : rounded <= 20 ? "low" : "normal";
  const deadline = window?.resetAtMs ?? 0;
  const resetAtMs = deadline > 0 && deadline <= 8.64e15 ? deadline : null;
  return { remaining, percent, label, level, resetAtMs, expired: resetAtMs !== null && nowMs !== undefined && resetAtMs <= nowMs };
}

/** `remaining` is null when there is no current observation for this limit. */
export function quotaLimitPresentation(limit: number, remaining: number | null, locale: string, scale: "spent" | "remaining" = "spent") {
  const reserve = scale === "remaining" ? limit : quotaComplement(limit);
  return {
    limited: reserve > 0,
    reached: quotaReserveReached(reserve, remaining),
    percent: formatQuotaRemaining(limit, locale),
  };
}

export function isFastSupplementalQuota(item: { label: string; serviceTier?: DefaultServiceTier | null }) {
  return item.serviceTier === "fast"
    || item.serviceTier === "ultrafast"
    || /\b(priority|fast|ultrafast)\b/i.test(item.label);
}

/** Account cards show base and feature quotas; fast-tier readings stay in diagnostics. */
export function quotaDisplayWindows(quota: Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental">) {
  const windows: (SupplementalQuotaWindow & { slot?: QuotaWindow["kind"] })[] = [];
  for (const slot of ["primary", "secondary"] as const) {
    const window = quota[slot];
    if (window) windows.push({ id: slot, slot, label: "", window });
  }
  for (const item of quota.supplemental ?? []) {
    if (!isFastSupplementalQuota(item)) windows.push(item);
  }
  return windows;
}

export function hasBaseQuotaCounters(quota: Pick<QuotaSnapshot, "primary" | "secondary" | "supplemental">): boolean {
  return quota.primary?.availableBasisPoints != null
    || quota.secondary?.availableBasisPoints != null
    || (quota.supplemental?.some((item) =>
      item.window.availableBasisPoints != null && !isFastSupplementalQuota(item)) ?? false);
}

export function quotaWindowLabel(window: QuotaWindow | null, kind: "primary" | "secondary", t: FormatText) {
  const minutes = window?.windowMinutes;
  if (!minutes) return t(`quota.${kind}`);
  if (minutes % 10_080 === 0) {
    const weeks = minutes / 10_080;
    return weeks === 1 ? t("quota.week") : t("quota.weeks", { count: weeks });
  }
  if (minutes % 1_440 === 0) return t("quota.days", { count: minutes / 1_440 });
  if (minutes % 60 === 0) return t("quota.hours", { count: minutes / 60 });
  return t("quota.minutes", { count: minutes });
}

export function formatSupplementalQuotaLabel(
  label: string,
  serviceTier: DefaultServiceTier | null | undefined,
  t: FormatText,
) {
  const normalized = label.trim();
  if (serviceTier !== "fast" && serviceTier !== "ultrafast") return normalized;
  const tierPattern = serviceTier === "ultrafast" ? /\bultrafast\b/gi : /\b(priority|fast)\b/gi;
  const baseLabel = normalized
    .replace(tierPattern, "")
    .replace(/\s{2,}/g, " ")
    .replace(/\s*[·-]\s*$/u, "")
    .trim();
  const tierLabel = t(serviceTier === "ultrafast" ? "quota.ultrafastTier" : "quota.fastTier");
  return baseLabel ? `${baseLabel} · ${tierLabel}` : tierLabel;
}
