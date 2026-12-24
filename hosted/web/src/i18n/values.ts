import { formatCompactPercent, formatNumber, getNumberFormatter } from "@shared/formatting/numberFormatting";
import { defaultLocale, translate, type Locale } from "./catalog";

export function formatInteger(value: number | bigint | null, locale: Locale = defaultLocale): string {
  return value === null ? "—" : formatNumber(value, locale);
}

export function formatCompact(value: number | bigint, locale: Locale): string {
  return formatNumber(value, locale, { notation: "compact", maximumFractionDigits: 1 });
}

export function formatPercent(value: number, locale: Locale, digits = 1): string {
  return formatNumber(value, locale, { style: "percent", maximumFractionDigits: digits });
}

export function formatMargin(revenue: bigint, cost: bigint, locale: Locale, digits = 1): string {
  return revenue > 0n ? formatCompactPercent(Number(revenue - cost) / Number(revenue), locale, digits) : "—";
}

function formatAmount(value: bigint | null, digits: number, locale: Locale, prefix: string): string {
  if (value === null) return "—";
  const negative = value < 0n;
  const magnitude = negative ? -value : value;
  const divisor = 10n ** BigInt(6 - digits);
  const rounded = (magnitude + divisor / 2n) / divisor;
  const base = 10n ** BigInt(digits);
  const formatter = getNumberFormatter(locale);
  const whole = `${negative ? "−" : ""}${prefix}${formatter.format(rounded / base)}`;
  if (!digits) return whole;
  const decimal = formatter.formatToParts(1.1).find(part => part.type === "decimal")!.value;
  return `${whole}${decimal}${(rounded % base).toString().padStart(digits, "0")}`;
}

export function formatMoney(value: bigint | null, digits = 6, locale: Locale = defaultLocale): string {
  return formatAmount(value, digits, locale, "");
}

export function formatUsdCode(value: bigint | null, digits: number, locale: Locale): string {
  return value === null ? "—" : translate(locale, "format.usd", { amount: formatMoney(value, digits, locale) });
}

export function formatUsd(
  value: bigint | null, locale: Locale = defaultLocale, style: "currency" | "decimal" = "currency",
): string {
  const digits = value !== null && value % 10_000n === 0n ? 2 : 6;
  return formatAmount(value, digits, locale, style === "currency" ? "$" : "");
}

export function formatTime(iso: string, locale: Locale = defaultLocale): string {
  return new Date(iso).toLocaleString(locale, { timeZone: "UTC", dateStyle: "short", timeStyle: "medium" });
}

export function formatUtc(time: string, locale: Locale): string {
  return translate(locale, "format.utc", { time });
}

const utcMinuteFormatters = new Map<Locale, Intl.DateTimeFormat>();

export function formatUtcMinute(seconds: number, locale: Locale = defaultLocale): string {
  let formatter = utcMinuteFormatters.get(locale);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale, { timeZone: "UTC", dateStyle: "medium", timeStyle: "short" });
    utcMinuteFormatters.set(locale, formatter);
  }
  return formatUtc(formatter.format(seconds * 1000), locale);
}

export function formatDuration(ms: number | null, locale: Locale = defaultLocale, minimumFractionDigits = 0,
  unitDisplay: "short" | "narrow" = "short"): string {
  return ms === null ? "—" : formatNumber(ms / 1000, locale, {
    style: "unit", unit: "second", unitDisplay, minimumFractionDigits, maximumFractionDigits: 2,
  });
}

export function formatSpeed(value: number | null, locale: Locale = defaultLocale): string {
  return value === null ? "—" : translate(locale, "usage.tokensPerSecond", {
    value: formatNumber(value, locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 }),
  });
}
