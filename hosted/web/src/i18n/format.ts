import { useMemo } from "react";
import { useLocale } from "./LocaleProvider";
import * as display from "./values";

/** Bind pure, exact formatters to the current React locale. */
export function useFormatters() {
  const { locale } = useLocale();
  return useMemo(() => ({
    formatCompact: (value: number | bigint) => new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 }).format(value),
    formatPercent: (value: number, digits = 1) => new Intl.NumberFormat(locale, { style: "percent", maximumFractionDigits: digits }).format(value),
    formatInteger: (value: number | bigint | null) => display.formatInteger(value, locale),
    formatMoney: (value: bigint | null, digits = 6) => display.formatMoney(value, digits, locale),
    formatUsd: (value: bigint | null) => display.formatUsd(value, locale),
    formatTime: (iso: string) => display.formatTime(iso, locale),
    formatUtcMinute: (seconds: number) => display.formatUtcMinute(seconds, locale),
    formatDuration: (ms: number | null, digits = 0) => display.formatDuration(ms, locale, digits),
    formatSpeed: (value: number | null) => display.formatSpeed(value, locale),
  }), [locale]);
}
