import { useState } from "react";
import { WorkspacePending, WorkspaceRowsPending } from "@/components/WorkspacePending";
import { currentStates, statusStates, type StatusState } from "@/api/models/modelStatus";
import { Models, RefreshCw, Search } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceTitle } from "../app/WorkspaceTitle";
import { useCatalogCompany } from "../models/useCatalogCompany";
import { StatusHistory } from "./StatusHistory";
import { CurrentCondition, StatusValue } from "./StatusValue";
import { groupSummary, statusRows, type StatusPeriod } from "./model";
import { useModelStatus } from "./useModelStatus";
import "./status.css";

const metrics = [
  { id: "availability", label: "modelStatus.availability", column: "modelStatus.availability" },
  { id: "requests", label: "common.requests", column: "common.requests" },
  { id: "latency", label: "modelStatus.latency", column: "modelStatus.latency" },
  { id: "cache", label: "modelStatus.cacheHitRate", column: "modelStatus.cache" },
] as const;
const customerColumns = [metrics[0], metrics[2], metrics[1], metrics[3]] as const;
const publicColumns = [
  { id: "availability", column: "modelStatus.periodAvailability" }, { id: "current", column: "modelStatus.current" },
] as const;
const publicMetrics = [
  { id: "models", label: "nav.models" }, metrics[0], { id: "coverage", label: "modelStatus.coverage" },
] as const;

export function StatusPage({ audience = "customer" }: { audience?: "public" | "customer" }) {
  const { t, locale } = useLocale();
  const isPublic = audience === "public";
  const columns = isPublic ? publicColumns : customerColumns;
  const [requested, setRequested] = useState<StatusPeriod>("day");
  const [query, setQuery] = useState("");
  const { period, result: data, failed, refresh } = useModelStatus(requested, audience);
  const pending = !data && !failed;
  const all = statusRows(data?.items ?? []);
  const { group, menu, label } = useCatalogCompany(all, () => setQuery(""));
  const hints = { latency: t("modelStatus.latencyHint"), coverage: t("modelStatus.coverageHint") };
  const summaryLabel = t("modelStatus.summary");
  const scoped = group?.models ?? all;
  const filtered = scoped.length < all.length;
  const summary = filtered || isPublic ? groupSummary(scoped) : data?.summary;
  const summaryMetrics = isPublic ? publicMetrics : filtered && scoped.length > 1 ? metrics.slice(0, 3) : metrics;
  const search = query.trim().toLocaleLowerCase(locale);
  const rows = scoped.filter(model => `${model.name} ${model.id}`.toLocaleLowerCase(locale).includes(search));
  const tabs = <div className="relay-tabs model-status-period" role="group" aria-label={t("usage.periodUtc")}>
    {([ ["day", "period.24Hours"], ["week", "period.7Days"] ] as const).map(([id, label]) => <button type="button" key={id}
      className={period === id ? "active" : ""} aria-pressed={period === id} aria-busy={requested === id && period !== id || undefined}
      onClick={() => setRequested(id)}>{t(label)}</button>)}
  </div>;

  const axis = <><span>{t(period === "day" ? "modelStatus.dayAgo" : "modelStatus.weekAgo")}</span><span>{t("modelStatus.now")}</span></>;
  return <section className="status-page" data-period={period} data-audience={audience}>
    <header className="page-heading status-heading"><WorkspaceTitle>{t(isPublic ? "modelStatus.title" : "common.status")}</WorkspaceTitle>
      <div className="model-status-controls">{tabs}{!isPublic && <button type="button" className="icon-button report-refresh"
        aria-label={t("modelStatus.refresh")} data-relay-tooltip={t("modelStatus.refresh")} disabled={!data} onClick={refresh}><RefreshCw aria-hidden="true" /></button>}</div>
    </header>
    {failed ? <FailureNotice message={t("unavailable.server")}>
      <button type="button" className="button" onClick={refresh}>{t("common.retry")}</button>
    </FailureNotice> : <>
    <dl className="model-status-summary" data-columns={summaryMetrics.length} aria-hidden={pending || undefined}
      aria-label={label ? `${summaryLabel}: ${label}` : summaryLabel}>
      {summaryMetrics.map(metric => <div key={metric.id}><dt>
        {(metric.id === "latency" || metric.id === "coverage") && !pending ? <button type="button" className="model-status-metric-label" data-relay-tooltip={hints[metric.id]}
          data-relay-tooltip-press="true">{t(metric.label)}</button> : t(metric.label)}
      </dt><dd>{pending ? <i className="workspace-load-mark" /> : metric.id === "models" ? scoped.length.toLocaleString(locale)
        : <StatusValue metric={metric.id} values={summary} />}</dd></div>)}
    </dl>

    <section className="model-status-models" aria-labelledby="status-models-title">
      <div className="model-status-toolbar">
        <div className="model-status-scope">
          <h2 id="status-models-title" className={menu ? "sr-only" : undefined}>{label ?? t("nav.models")}</h2>
          {menu}
        </div>
        <ul className="model-status-legend" aria-label={t("modelStatus.legend")}>
          {(Object.keys(statusStates) as StatusState[]).map(state => <li key={state}><i className="model-status-dot" data-state={state} aria-hidden="true" />{t(statusStates[state])}</li>)}
        </ul>
        <label className="model-status-search"><Search aria-hidden="true" /><span className="sr-only">{t("modelStatus.search")}</span><input type="search" value={query} placeholder={t("modelStatus.search")} onChange={event => setQuery(event.currentTarget.value)} /></label>
      </div>
      {pending ? <><WorkspacePending className="sr-only" /><WorkspaceRowsPending /></>
      : !rows.length ? <WorkspaceEmpty icon={all.length ? Search : Models}
        title={t(all.length ? "modelStatus.noMatches" : "modelStatus.noModels")} />
      : <div className="table-shell model-status-frame">
        <table className="model-status-table">
          <caption className="sr-only">{t(isPublic ? "modelStatus.title" : "modelStatus.table")}</caption>
          <colgroup><col className="model-status-name-col" /><col className="model-status-history-col" />{columns.map(metric => <col key={metric.id} data-metric={metric.id} />)}</colgroup>
          <thead><tr><th scope="col">{t("common.model")}</th><th scope="col"><div className="model-status-axis">{axis}</div></th>{columns.map(metric => <th key={metric.id} scope="col"
            data-relay-tooltip={metric.id === "latency" ? hints.latency : undefined}>{t(metric.column)}</th>)}</tr></thead>
          <tbody>{rows.map(model => <tr key={model.id} className="model-status-row" data-state={model.current?.state ?? "unknown"}>
            <th scope="row">{!isPublic && model.current
              ? <button type="button" className="model-status-name" data-relay-tooltip-press="true"
                data-relay-tooltip={t(currentStates[model.current.state])}>{model.name}</button>
              : <strong className="model-status-name">{model.name}</strong>}</th>
            <td className="model-status-history-cell"><div className="model-status-axis model-status-mobile-axis" aria-hidden="true">{axis}</div>
              <StatusHistory key={period} modelName={model.name} intervals={model.intervals} period={period} /></td>
            {columns.map(metric => <td className="model-status-value" key={metric.id} data-metric={metric.id}>
              <span className="model-status-cell-label" aria-hidden="true">{t(metric.column)}</span>
              {metric.id === "current" ? model.current && <CurrentCondition current={model.current} />
                : <StatusValue metric={metric.id} values={model.metrics} />}</td>)}
          </tr>)}</tbody>
        </table>
      </div>}
    </section></>}
  </section>;
}
