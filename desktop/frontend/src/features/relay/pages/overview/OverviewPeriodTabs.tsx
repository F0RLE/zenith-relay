import { useTranslation } from "react-i18next";
import { Tabs } from "@shared/ui/Tabs";
import type { Range } from "./overviewAnalyticsModel";

export function OverviewPeriodTabs({ value, onChange }: { value: Range; onChange: (range: Range) => void }) {
  const { t } = useTranslation();
  return <Tabs<Range> value={value} label={t("overview.period")}
    onChange={next => { if (next !== value) onChange(next); }}
    items={[
      { id: "today", label: t("usage.daily") },
      { id: "week", label: t("usage.weekly") },
      { id: "month", label: t("usage.monthly") },
    ]} />;
}
