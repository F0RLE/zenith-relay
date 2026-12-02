import { useRef, type ComponentProps, type ReactNode } from "react";
import { Activity, Search } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { ReportPeriods, ReportRefreshButton, ReportStatus } from "../usage/ReportTools";
import { UsageCharts, type UsageChartData } from "./UsageCharts";
import "./overview-layout.css";

export function OverviewScreen({
  id, owner, interval, model, models, onModelChange, periods, refresh, data, intervalLink, error, retry, beforeCharts, children,
}: {
  id: string; owner?: boolean; interval?: string | undefined;
  model: string; models: readonly (string | { id: string; name: string })[]; onModelChange: (value: string) => void;
  periods: ComponentProps<typeof ReportPeriods>;
  refresh?: { blocked: boolean; run: () => void };
  data?: UsageChartData | undefined; intervalLink?: ((bucket: number) => string) | undefined;
  error?: string | undefined; retry?: () => void;
  beforeCharts?: ReactNode; children?: ReactNode;
}) {
  const { t } = useLocale();
  const heading = useRef<HTMLHeadingElement>(null);
  const options = models.map(item => typeof item === "string" ? { value: item, label: item } : { value: item.id, label: item.name });
  if (model && !options.some(option => option.value === model)) options.unshift({ value: model, label: model });
  return <section className={`hosted-overview${owner ? " owner-overview" : ""}`} aria-labelledby={id}>
    <header className="page-heading overview-heading">
      <div className="overview-title">
        <h1 id={id} ref={heading} tabIndex={interval ? 0 : -1}
          data-relay-tooltip={interval ? t("overview.intervalHint", { interval }) : undefined}>{t("nav.overview")}</h1>
      </div>
      {(model || options.length > 1) && <OptionMenu label={t("overview.statisticsModel")} value={model} onChange={onModelChange}
        options={[{ value: "", label: t("usage.allModels") }, ...options]} />}
      <div className="overview-period" data-all-time={periods.allTime || undefined}>
        <ReportPeriods {...periods} compact />
        {refresh && <ReportRefreshButton label={t("usage.refreshUsage")} blocked={refresh.blocked} onRefresh={refresh.run} />}
      </div>
    </header>
    {beforeCharts}
    {data ? data.totals.requests ? <UsageCharts data={data} intervalLink={intervalLink} />
      : <WorkspaceEmpty icon={model ? Search : Activity} title={t("usage.noRequestsFound")}
        action={model && <button type="button" className="button" onClick={() => {
          onModelChange("");
          heading.current?.focus({ preventScroll: true });
        }}>{t("usage.resetFilters")}</button>} />
      : <div className="overview-state">
        {error ? <ReportStatus error={error} {...(retry && { retry })} /> : <p role="status">{t("report.loadingUsage")}</p>}
    </div>}
    {children}
  </section>;
}
