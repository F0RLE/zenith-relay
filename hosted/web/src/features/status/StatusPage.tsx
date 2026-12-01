import { useState } from "react";
import { statusStates, type ModelStatusSnapshot, type StatusState } from "../../api/modelStatus";
import { Models, RefreshCw, Search } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { StatusHistory } from "./StatusHistory";
import { StatusValue } from "./StatusValue";
import { statusIntervals } from "./history";
import type { StatusPeriod } from "./history";
import { groupSummary, statusGroups, statusRows, type StatusModel, type StatusRow } from "./model";
import { useModelStatus } from "./useModelStatus";
import "./status.css";

const metrics = [
  { id: "availability", label: "modelStatus.availability", column: "modelStatus.availability" },
  { id: "requests", label: "common.requests", column: "common.requests" },
  { id: "latency", label: "modelStatus.latency", column: "modelStatus.latency" },
  { id: "cache", label: "modelStatus.cacheHitRate", column: "modelStatus.cache" },
] as const;
const columns = [metrics[0], metrics[2], metrics[1], metrics[3]] as const;

export type StatusPreview = (models: readonly StatusModel[], period: StatusPeriod, endMs: number) => ModelStatusSnapshot;

export function StatusPage({ models = [], asOf, live = false, preview }: {
  models?: readonly StatusModel[]; asOf?: string; live?: boolean; preview?: StatusPreview | undefined;
}) {
  const { t, locale } = useLocale();
  const [period, setPeriod] = useState<StatusPeriod>("day");
  const [company, setCompany] = useState<string>();
  const [query, setQuery] = useState("");
  const [openedAt] = useState(Date.now);
  const suppliedAt = asOf ? Date.parse(asOf) : NaN;
  const endMs = Number.isFinite(suppliedAt) ? suppliedAt : openedAt;
  const { result, failed, refresh } = useModelStatus(live, period);
  const data = live ? result : preview?.(models, period, endMs);
  const pending = live && !data && !failed;
  const examples = live ? undefined : new Map(data?.items.map(row => [row.model, row]));
  const all: StatusRow[] = live ? statusRows(data?.items ?? [])
    : models.map(model => {
      const example = examples?.get(model.id);
      return { ...model, metrics: example?.metrics, intervals: example?.intervals ?? statusIntervals(period, endMs) };
    });
  const groups = statusGroups(all);
  const grouped = groups.some(group => group.provider !== "other");
  const companyLabel = (item: (typeof groups)[number]) => item.provider === "other" ? t("modelCatalog.otherCompany") : item.label;
  const group = grouped && company !== "all" ? groups.find(item => item.id === company) ?? groups[0] : undefined;
  const allCompanies = t("modelStatus.allCompanies");
  const latencyHint = t("modelStatus.latencyHint");
  const summaryLabel = t("modelStatus.summary");
  const scoped = group?.models ?? all;
  const summary = group ? groupSummary(scoped) : data?.summary;
  const summaryMetrics = group && scoped.length > 1 ? metrics.slice(0, 3) : metrics;
  const search = query.trim().toLocaleLowerCase(locale);
  const rows = scoped.filter(model => `${model.name} ${model.id}`.toLocaleLowerCase(locale).includes(search));
  function selectCompany(value: string) {
    if (value === (group?.id ?? "all")) return;
    setCompany(value);
    setQuery("");
  }
  function select(id: StatusPeriod) {
    if (id === period) return;
    setPeriod(id);
    if (live) refresh();
  }
  const tabs = <div className="relay-tabs model-status-period" role="group" aria-label={t("usage.periodUtc")}>
    {([ ["day", "period.24Hours"], ["week", "period.7Days"] ] as const).map(([id, label]) => <button type="button" key={id}
      className={period === id ? "active" : ""} aria-pressed={period === id} onClick={() => select(id)}>{t(label)}</button>)}
  </div>;

  return <section className="status-page" data-period={period}>
    <header className="page-heading status-heading"><h1>{t("common.status")}</h1>
      {live ? <div className="model-status-controls">{tabs}<button type="button" className="icon-button report-refresh"
        aria-label={t("modelStatus.refresh")} data-relay-tooltip={t("modelStatus.refresh")} disabled={!data} onClick={refresh}><RefreshCw aria-hidden="true" /></button></div> : tabs}
    </header>
    {pending || failed ? <div className="table-shell model-status-placeholder">
      {pending ? <span role="status">{t("unavailable.connecting")}</span> : <>
        <span role="alert">{t("unavailable.server")}</span><button type="button" className="button" onClick={refresh}>{t("common.retry")}</button>
      </>}
    </div> : <>
    <dl className="model-status-summary" data-columns={summaryMetrics.length}
      aria-label={grouped ? `${summaryLabel}: ${group ? companyLabel(group) : allCompanies}` : summaryLabel}>
      {summaryMetrics.map(metric => <div key={metric.id}><dt>
        {metric.id === "latency" ? <button type="button" className="model-status-metric-label" data-relay-tooltip={latencyHint}
          data-relay-tooltip-press="true">{t(metric.label)}</button> : t(metric.label)}
      </dt><dd><StatusValue metric={metric.id} values={summary} /></dd></div>)}
    </dl>

    <section className="model-status-models" aria-labelledby="status-models-title">
      <div className="model-status-toolbar">
        <div className="model-status-scope">
          <h2 id="status-models-title" className={grouped ? "sr-only" : undefined}>{t("nav.models")}</h2>
          {grouped && <OptionMenu label={t("modelStatus.companies")} value={group?.id ?? "all"} onChange={selectCompany}
            triggerClassName="model-company-trigger"
            options={[...groups.map(item => ({ value: item.id, label: companyLabel(item) })), { value: "all", label: allCompanies }]} />}
        </div>
        <ul className="model-status-legend" aria-label={t("modelStatus.legend")}>
          {(Object.keys(statusStates) as StatusState[]).map(state => <li key={state}><i className="model-status-dot" data-state={state} aria-hidden="true" />{t(statusStates[state])}</li>)}
        </ul>
        <label className="model-status-search"><Search aria-hidden="true" /><span className="sr-only">{t("modelStatus.search")}</span><input type="search" value={query} placeholder={t("modelStatus.search")} onChange={event => setQuery(event.currentTarget.value)} /></label>
      </div>
      {!rows.length ? <WorkspaceEmpty icon={all.length ? Search : Models}
        title={t(all.length ? "modelStatus.noMatches" : "modelStatus.noModels")} />
      : <div className="table-shell model-status-frame">
        <table className="model-status-table">
          <caption className="sr-only">{t("modelStatus.table")}</caption>
          <colgroup><col className="model-status-name-col" /><col className="model-status-history-col" />{columns.map(metric => <col key={metric.id} data-metric={metric.id} />)}</colgroup>
          <thead><tr><th scope="col">{t("common.model")}</th><th scope="col"><div className="model-status-axis"><span>{t(period === "day" ? "modelStatus.dayAgo" : "modelStatus.weekAgo")}</span><span>{t("modelStatus.now")}</span></div></th>{columns.map(metric => <th key={metric.id} scope="col"
            data-relay-tooltip={metric.id === "latency" ? latencyHint : undefined}>{t(metric.column)}</th>)}</tr></thead>
          <tbody>{rows.map(model => <tr key={model.id} className="model-status-row" data-state={model.metrics?.state ?? "unknown"}>
            <th scope="row"><strong className="model-status-name">{model.name}</strong></th>
            <td className="model-status-history-cell"><div className="model-status-axis model-status-mobile-axis" aria-hidden="true"><span>{t(period === "day" ? "modelStatus.dayAgo" : "modelStatus.weekAgo")}</span><span>{t("modelStatus.now")}</span></div><StatusHistory key={period} modelName={model.name} intervals={model.intervals} period={period} /></td>
            {columns.map(metric => <td className="model-status-value" key={metric.id} data-metric={metric.id}><span className="model-status-cell-label" aria-hidden="true">{t(metric.column)}</span><StatusValue metric={metric.id} values={model.metrics} /></td>)}
          </tr>)}</tbody>
        </table>
      </div>}
    </section></>}
  </section>;
}
