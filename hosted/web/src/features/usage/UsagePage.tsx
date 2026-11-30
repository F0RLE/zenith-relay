import { useMemo, useState, useSyncExternalStore, type ComponentProps } from "react";
import { ChevronRight } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { Pagination } from "../../components/Pagination";
import { inUsagePeriod, usagePeriods } from "./period";
import type { UsagePeriod } from "./period";
import { accountingLabels, executionLabels, generationSpeed, tokenTotal, usageTotals } from "./model";
import type { RequestRecord } from "./model";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import type { MessageKey } from "../../i18n/types";
import { RequestTable } from "./RequestTable";
import { UsageFilterPopover } from "./UsageFilterPopover";
import "./usage-filters.css";

type View = "requests" | "models" | "keys" | "errors";
const viewNames: Record<View, MessageKey> = { requests: "common.requests", models: "nav.models", keys: "nav.keys", errors: "common.errors" };
const emptyFilters = { range: "today" as UsagePeriod, status: "all", model: "all", key: "all", protocol: "all", transport: "all", accounting: "all", query: "" };
const compactFilterQuery = "(max-width: 639px)";
const compactFilters = () => matchMedia(compactFilterQuery).matches;

function subscribeToFilterLayout(notify: () => void) {
  const media = matchMedia(compactFilterQuery);
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

function FilterField({ caption = true, ...props }: ComponentProps<typeof OptionMenu> & { caption?: boolean }) {
  const menu = <OptionMenu {...props} />;
  return caption ? <div className="usage-extra-field"><span aria-hidden="true">{props.label}</span>{menu}</div> : menu;
}

function Metric({ label, value, note }: { label: MessageKey; value: string; note: string }) {
  const { t } = useLocale();
  return <article className="usage-metric" data-relay-tooltip={note} tabIndex={0}><div className="usage-metric-copy"><span>{t(label)}</span><strong>{value}</strong></div></article>;
}

export function UsagePage({ records, asOf, onSelectRequest }: { records: readonly RequestRecord[]; asOf: string; onSelectRequest: (record: RequestRecord) => void }) {
  const { t, localize } = useLocale();
  const { formatInteger, formatUsd, formatSpeed, formatCompact: compact, formatPercent } = useFormatters();
  const [view, setView] = useState<View>("requests");
  const [filters, setFilters] = useState(emptyFilters);
  const [page, setPage] = useState(1);
  const [size, setSize] = useState(8);
  const errorsOnly = view === "errors";
  const compactLayout = useSyncExternalStore(subscribeToFilterLayout, compactFilters, () => false);
  const changedFilters = (Object.keys(emptyFilters) as (keyof typeof emptyFilters)[]).filter(field => filters[field] !== emptyFilters[field]);
  const extraFilterCount = changedFilters.filter(field => {
    if (field === "range" || field === "query") return false;
    if (field === "status") return compactLayout && !errorsOnly;
    return compactLayout || (field !== "model" && field !== "key");
  }).length;
  const modelIds = useMemo(() => [...new Set(records.map(row => row.model.id))], [records]);
  const keys = useMemo(() => [...new Map(records.map(row => [row.key.id, row.key])).values()], [records]);
  const selectedKey = keys.find(key => key.id === filters.key);
  function change(field: keyof typeof emptyFilters, value: string) { setFilters(current => ({ ...current, [field]: value })); setPage(1); }
  function resetFilters() { setFilters(emptyFilters); setPage(1); }
  const allOption = (label: MessageKey) => ({ value: "all", label: t(label), ...(compactLayout && { shortLabel: t("usage.all") }) });
  const rows = useMemo(() => {
    return records.filter(row => inUsagePeriod(row.startedAt, asOf, filters.range)
      && (errorsOnly ? row.execution === "failed" : filters.status === "all" || row.execution === filters.status)
      && (filters.model === "all" || row.model.id === filters.model) && (filters.key === "all" || row.key.id === filters.key)
      && (filters.protocol === "all" || row.protocol === filters.protocol) && (filters.transport === "all" || row.transport === filters.transport)
      && (filters.accounting === "all" || row.accounting === filters.accounting)
      && `${row.id} ${row.client.label} ${row.client.userAgent}`.toLowerCase().includes(filters.query.trim().toLowerCase()))
      .sort((a, b) => Date.parse(b.startedAt) - Date.parse(a.startedAt));
  }, [records, asOf, filters, errorsOnly]);
  const summary = useMemo(() => usageTotals(rows), [rows]);
  const grouped = view === "models" || view === "keys";
  const groups = useMemo(() => {
    if (!grouped) return [];
    const buckets = new Map<string, { id: string; name: string; rows: RequestRecord[] }>();
    for (const row of rows) {
      const item = view === "models" ? row.model : row.key;
      let group = buckets.get(item.id);
      if (!group) { group = { id: item.id, name: view === "models" ? item.id : item.name, rows: [] }; buckets.set(item.id, group); }
      group.rows.push(row);
    }
    return [...buckets.values()].map(item => ({ id: item.id, name: item.name,
      keyMask: view === "keys" ? item.rows[0]?.key.mask : undefined, totals: usageTotals(item.rows) }));
  }, [grouped, rows, view]);
  const maxPage = Math.max(1, Math.ceil((grouped ? groups.length : rows.length) / size));
  const currentPage = Math.min(page, maxPage);
  const displayed = rows.slice((currentPage - 1) * size, currentPage * size);

  const primaryFilters = <>
    <FilterField caption={compactLayout} label={t("usage.execution")} disabled={errorsOnly} value={errorsOnly ? "failed" : filters.status}
      onChange={value => change("status", value)} options={[allOption("billing.allStatuses"), ...Object.entries(executionLabels).map(([value, label]) => ({ value, label: t(label) }))]} />
    <FilterField caption={compactLayout} label={t("common.model")} value={filters.model}
      onChange={value => change("model", value)} options={[allOption("usage.allModels"), ...modelIds.map(id => ({ value: id, label: id }))]} />
    <FilterField caption={compactLayout} label={t("common.apiKey")} value={filters.key} {...(selectedKey && { tooltip: selectedKey.mask })}
      onChange={value => change("key", value)} options={[allOption("usage.allKeys"), ...keys.map(key => ({ value: key.id, label: key.name }))]} />
  </>;

  return <section className="usage-page">
    <header className="relay-page-header relay-workspace-header"><h1>{t("nav.usage")}</h1><div className="relay-page-navigation"><div className="relay-tabs" role="group" aria-label={t("usage.usageView")}>{(Object.keys(viewNames) as View[]).map(id => <button type="button" key={id} className={view === id ? "active" : ""} aria-pressed={view === id} onClick={() => { setView(id); setPage(1); }}>{t(viewNames[id])}</button>)}</div></div>
    </header>
    <div className="usage-filters">
      <OptionMenu label={t("usage.periodUtc")} value={filters.range} onChange={value => change("range", value)} options={usagePeriods.map(item => ({ ...item, label: t(item.label), ...("shortLabel" in item ? { shortLabel: t(item.shortLabel) } : {}) }))} />
      {!compactLayout && primaryFilters}
      <input className="usage-filter-search" type="search" aria-label={t("usage.requestIdOrClient")} value={filters.query}
        onChange={event => change("query", event.target.value)} placeholder={t("common.search")} />
      <UsageFilterPopover count={extraFilterCount} onReset={changedFilters.length ? resetFilters : undefined}>
        {compactLayout && primaryFilters}
        <FilterField label={t("common.protocol")} value={filters.protocol} onChange={value => change("protocol", value)}
          options={[allOption("usage.allProtocols"), ...[...new Set(records.map(row => row.protocol))].map(value => ({ value, label: value }))]} />
        <FilterField label={t("usage.transport")} value={filters.transport} onChange={value => change("transport", value)}
          options={[allOption("usage.any"), ...["HTTP", "WebSocket"].map(value => ({ value, label: value }))]} />
        <FilterField label={t("usage.accounting")} value={filters.accounting} onChange={value => change("accounting", value)}
          options={[allOption("connections.allStates"), ...Object.entries(accountingLabels).map(([value, label]) => ({ value, label: t(label) }))]} />
      </UsageFilterPopover>
    </div>
    <section className="usage-overview" aria-label={t("usage.usageSummary")}><div className="usage-metrics">
      <Metric label="common.requests" value={formatInteger(summary.count)} note={t("usage.logicalRequests")} />
      <Metric label="usage.successful" value={summary.finished ? formatPercent(summary.success / summary.finished) : "—"} note={t("usage.successCount", { success: formatInteger(summary.success), finished: formatInteger(summary.finished) })} />
      <Metric label="usage.totalTokens" value={summary.known ? compact(summary.tokens) : "—"} note={t("usage.tokenCoverage", { known: formatInteger(summary.known), total: formatInteger(summary.count) })} />
      <Metric label="common.charged" value={formatUsd(summary.charge)} note={summary.charge === null ? t("usage.someFinalChargesAreUnavailable") : summary.pending ? t("usage.awaitingFinalAccountingCount", { count: formatInteger(summary.pending) }) : t("usage.postedChargesOnly")} />
    </div><div className="usage-overview-details"><dl className="usage-token-totals">{([["input", "usage.inputTokens"], ["output", "usage.outputTokens"], ["cacheRead", "usage.cacheRead"], ["cacheWrite", "usage.cacheWrite"]] as const).map(([field, label]) => {
      const count = summary.tokenCounts[field];
      return <div key={field}><dt>{t(label)}</dt><dd>{count === null ? "—" : compact(count)}</dd></div>;
    })}</dl><div className="usage-secondary-metrics"><Metric label="usage.generationSpeed" value={formatSpeed(summary.generation)} note={t("usage.measuredResponses")} /><Metric label="usage.includingWaitTime" value={formatSpeed(summary.e2e)} note={t("usage.includesTimeBeforeTheResponse")} /></div></div></section>
    <div className="table-heading sr-only"><h2>{t(grouped ? view === "models" ? "usage.usageByModel" : "usage.usageByApiKey" : viewNames[view])}</h2><small>{filters.key === "all" ? t("usage.allKeys") : selectedKey?.name}</small></div>
    <div className="table-shell"><div className="table-scroll" role="region" aria-label={t("usage.usageTable")}>
      {rows.length === 0 ? <div className="empty-state"><strong>{t("usage.noRequestsFound")}</strong><p>{t("usage.changeTheCriteriaOrResetFilters")}</p></div> : grouped ? <table className="aggregate-table"><thead><tr><th>{t(view === "models" ? "common.model" : "common.apiKey")}</th><th>{t("common.requests")}</th><th>{t("common.tokens")}</th><th>{t("common.charged")}</th></tr></thead><tbody>{groups.slice((currentPage - 1) * size, currentPage * size).map(group => <tr key={group.id}>
        <td><button type="button" className="text-button" data-relay-tooltip={group.keyMask} onClick={() => { change(view === "models" ? "model" : "key", group.id); setView("requests"); }}>{group.name}</button></td>
        <td data-label={t("common.requests")}>{formatInteger(group.totals.count)}</td><td data-label={t("common.tokens")}>{group.totals.known ? formatInteger(group.totals.tokens) : "—"}</td>
        <td><span className="group-charge">{formatUsd(group.totals.charge)}</span>{group.totals.pending > 0 && <small>{t("usage.unsettledCount", { count: formatInteger(group.totals.pending) })}</small>}</td>
      </tr>)}</tbody></table>
        : <RequestTable extended rows={displayed.map(record => ({
          id: record.id, startedAt: record.startedAt, model: record.model.id, tone: record.execution,
          status: executionLabels[record.execution], reasoning: record.reasoning,
          protocol: record.protocol, tier: localize(record.tier), speed: generationSpeed(record),
          keyName: record.key.name, keyHint: record.key.mask, firstTokenMs: record.timing.firstTokenMs,
          elapsedMs: record.timing.totalMs, tokens: tokenTotal(record.tokens),
          charge: record.billing.postedMicroUsd, accounting: accountingLabels[record.accounting],
          action: <button type="button" className="icon-button request-details-trigger" aria-haspopup="dialog"
            aria-label={`${t("usage.moreDetails")}: ${record.id}`}
            onClick={() => onSelectRequest(record)}><ChevronRight aria-hidden="true" /></button>,
        }))} />}
    </div></div>
    <Pagination label={t("usage.usagePages")} count={grouped ? groups.length : rows.length} page={currentPage} size={size} suffix={grouped ? t("usage.requestCountSuffix", { count: formatInteger(rows.length) }) : ""} onPage={setPage} sizePicker={{ sizes: [8, 16, 32], onChange: value => { setSize(value); setPage(1); } }} />
  </section>;
}
