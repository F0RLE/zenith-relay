import type { Translator } from "@/i18n/types";

export type UsagePeriod = "today" | "24h" | "week" | "month" | "all";

const usagePeriods = [
  { value: "today", label: "period.today" },
  { value: "24h", label: "period.last24Hours", shortLabel: "period.24Hours" },
  { value: "week", label: "period.last7Days", shortLabel: "period.7Days" },
  { value: "month", label: "period.last30Days", shortLabel: "period.30Days" },
  { value: "all", label: "period.allTime" },
] as const;

export function usagePeriodOptions(t: Translator, available?: readonly UsagePeriod[]) {
  return usagePeriods.filter(item => !available || available.includes(item.value)).map(item => ({
    value: item.value, label: t(item.label),
    ...("shortLabel" in item && { shortLabel: t(item.shortLabel) }),
  }));
}
