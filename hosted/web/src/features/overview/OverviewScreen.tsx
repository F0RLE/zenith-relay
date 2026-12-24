import { useRef, useState, type ReactNode } from "react";
import { OverviewToolbar } from "@shared/usage/OverviewToolbar";
import { OverviewChartGroup, OverviewPlaceholder, type ChartLayout } from "@shared/usage/OverviewChart";
import { Tabs } from "@shared/ui/Tabs";
import type { Hours } from "@/api/usage/usageReport";
import { OptionMenu } from "@/components/OptionMenu";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceTitle } from "../app/WorkspaceTitle";
import { useWorkspaceReads } from "../app/WorkspaceReads";
import { overviewVisit, rememberOverview } from "./overviewVisit";
import { ReportRefreshButton, ReportStatus } from "../usage/ReportTools";
import { UsageCharts, type ProfitChart, type UsageChartData, type UsageIntervalNavigation } from "./UsageCharts";
import "./overview-layout.css";

const windows = [[24, "period.24Hours"], [168, "period.7Days"], [720, "period.30Days"]] as const;
type PeriodSelection = { disabled?: boolean } & (
  { hours: Hours | undefined; allTime?: false; onChange: (h: Hours) => void }
  | { hours: Hours | 0; allTime: true; onChange: (h: Hours | 0) => void });

export function OverviewHeading({ id, children }: { id: string; children: ReactNode }) {
  const { t } = useLocale();
  return <header className="page-heading overview-heading">
    <WorkspaceTitle id={id} className="overview-title">{t("nav.overview")}</WorkspaceTitle>
    {children}
  </header>;
}

export function OverviewScreen({
  id, owner, navigation, interval, model, models, onModelChange, periods, refresh, data, intervalNavigation, profit, error, cause, retry, beforeCharts, children,
}: {
  id: string; owner?: boolean; navigation?: ReactNode; interval?: string | undefined;
  model: string; models: readonly (string | { id: string; name: string })[]; onModelChange: (value: string) => void;
  periods: PeriodSelection;
  refresh?: { blocked: boolean; run: () => void };
  data?: UsageChartData | undefined; intervalNavigation?: UsageIntervalNavigation | undefined;
  error?: string | undefined; cause?: unknown; retry?: () => void;
  beforeCharts?: ReactNode; children?: ReactNode; profit?: ProfitChart | undefined;
}) {
  const { t } = useLocale();
  const activePeriod = useRef<HTMLButtonElement>(null);
  const reads = useWorkspaceReads();
  const [layout] = useState<ChartLayout>(() => overviewVisit(reads)?.layout ?? new Map());
  function open(href: string) {
    const hours = periods.hours;
    const pane = activePeriod.current?.closest(".relay-content");
    if (hours !== undefined && pane) {
      rememberOverview(reads, { filter: { hours, ...(model && { model }) }, layout, top: pane.scrollTop });
    }
    intervalNavigation?.open(href);
  }
  const options = models.map(item => typeof item === "string" ? { value: item, label: item } : { value: item.id, label: item.name });
  if (model && !options.some(option => option.value === model)) options.unshift({ value: model, label: model });
  const periodItems: { id: Hours | 0; label: string }[] = windows.map(([hours, key]) => ({ id: hours, label: t(key) }));
  if (periods.allTime) periodItems.push({ id: 0, label: t("period.allTime") });
  return <section className={`hosted-overview${owner ? " owner-overview" : ""}`} aria-labelledby={id}>
    <OverviewHeading id={id}>
      {navigation}
      <OverviewToolbar
        filter={(refresh || model || options.length > 1) && <OptionMenu label={t("overview.statisticsModel")} value={model} onChange={onModelChange}
          disabled={options.length === 0}
          options={[{ value: "", label: t("usage.allModels") }, ...options]} />}
        periods={<Tabs value={periods.hours} items={periodItems} label={t("overview.statisticsPeriod")}
          onChange={hours => {
            if (periods.disabled || periods.hours === hours) return;
            if (periods.allTime) periods.onChange(hours);
            else if (hours !== 0) periods.onChange(hours);
          }}
          buttonGroup={selected => ({
            "aria-disabled": periods.disabled || undefined,
            "data-relay-tooltip": selected && interval ? t("overview.intervalHint", { interval }) : undefined,
            ref: selected ? activePeriod : undefined,
          })} />}
        periodAction={refresh && <ReportRefreshButton label={t("usage.refreshUsage")} blocked={refresh.blocked} onRefresh={refresh.run} />} />
    </OverviewHeading>
    {beforeCharts}
    {data && error && <ReportStatus retained error={error} cause={cause} {...(retry && { retry })} />}
    <OverviewChartGroup layout={layout}>
      {data ? <>
        {model && !data.totals.requests && <button type="button" className="button overview-reset-filters" onClick={() => {
          onModelChange("");
          activePeriod.current?.focus({ preventScroll: true });
        }}>{t("usage.resetFilters")}</button>}
        <UsageCharts data={data} intervalNavigation={intervalNavigation && { ...intervalNavigation, open }} profit={profit} />
      </> : error ? <div className="overview-state"><ReportStatus error={error} {...(retry && { retry })} /></div>
        : <OverviewPending owner={!!owner} />}
    </OverviewChartGroup>
    {children}
  </section>;
}

function OverviewPending({ owner }: { owner: boolean }) {
  const { t } = useLocale();
  return <>
    <WorkspacePending className="sr-only" label={t("report.loadingUsage")} />
    <div className="overview-chart-stack" aria-hidden="true">
      {["tokens", "performance", "requests", owner ? "profit" : "cost"].map(tone => <OverviewPlaceholder key={tone} tone={tone} />)}
    </div>
  </>;
}
