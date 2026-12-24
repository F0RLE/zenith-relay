import { useMemo } from "react";
import { useLocale } from "./LocaleProvider";
import * as display from "./values";

/** Bind pure, exact formatters to the current React locale. */
export function useFormatters() {
  const { locale } = useLocale();
  return useMemo(() => ({
    formatCompact: (value: number | bigint) => display.formatCompact(value, locale),
    formatPercent: (value: number, digits?: number) => display.formatPercent(value, locale, digits),
    formatInteger: (value: number | bigint | null) => display.formatInteger(value, locale),
    formatMoney: (value: bigint | null, digits = 6) => display.formatMoney(value, digits, locale),
    formatUsd: (value: bigint | null) => display.formatUsd(value, locale),
    formatUsdCode: (value: bigint | null, digits: number) => display.formatUsdCode(value, digits, locale),
    formatTime: (iso: string) => display.formatTime(iso, locale),
    formatUtcMinute: (seconds: number) => display.formatUtcMinute(seconds, locale),
    formatDuration: (ms: number | null, digits = 0, unitDisplay?: "short" | "narrow") => display.formatDuration(ms, locale, digits, unitDisplay),
    formatSpeed: (value: number | null) => display.formatSpeed(value, locale),
  }), [locale]);
}
