import { useCallback, useId, useState, type FormEvent } from "react";
import { uuidText } from "../../api/control";
import { customerCasePath } from "../../api/customerAccess";
import { accountings, defaultOwnerUsage, hasDiagnosticSelection, ownerLoginHref, ownerUsageBatchSize, ownerUsageHref, parseOwnerUsageView, type OwnerUsageView } from "../../api/ownerUsage";
import { diagnosticChoices } from "../../api/requestDiagnostics";
import { executions, reportKeyPrefix } from "../../api/usageReport";
import { ChevronRight, Search, SlidersHorizontal } from "../../components/Icons";
import { Pagination } from "../../components/Pagination";
import { useLocale } from "../../i18n/LocaleProvider";
import { ReportPeriods, ReportRefreshButton, ReportStatus, useReportRead } from "../usage/ReportTools";
import { RequestTable } from "../usage/RequestTable";
import { OwnerRequest } from "./OwnerRequest";
import { accountingLabel, executionLabel, requestOutcome } from "./ownerUsageDisplay";
import type { OwnerReportReads } from "./OwnerReports";

type UsageProps = { load: OwnerReportReads["usage"]; go: (href: string) => void; customerCases: boolean };
const pageSizes = [8, 16, ownerUsageBatchSize] as const;

export function OwnerUsage({ search, direct, loadRequest, ...props }: UsageProps & {
  search: string; direct: URL | undefined; loadRequest: OwnerReportReads["request"];
}) {
  const { t } = useLocale();
  const [view] = useState(() => parseOwnerUsageView(search));
  const [selected, setSelected] = useState<URL>();
  const target = direct ?? selected;
  return <>
    {view || direct ? <UsageFeed view={view ?? defaultOwnerUsage} {...props} openRequest={href => setSelected(new URL(href, location.href))} />
      : <><header className="page-heading"><h1>{t("nav.usage")}</h1></header>
        <div className="owner-usage-empty" role="alert">
          <p>{t("ownerUsage.invalid")}</p><a className="button" href="/admin/usage">{t("usage.resetFilters")}</a>
        </div></>}
    {target && <OwnerRequest key={target.href} url={target} load={loadRequest} customerCases={props.customerCases}
      onClose={() => direct ? props.go(ownerUsageHref(view ?? defaultOwnerUsage)) : setSelected(undefined)} />}
  </>;
}

function UsageFeed({ view, load, go, customerCases, openRequest }: UsageProps & { view: OwnerUsageView; openRequest: (href: string) => void }) {
  const { t, locale } = useLocale();
  const filterId = useId();
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [pages, setPages] = useState<{ stack: string[]; window: OwnerUsageView["window"]; offset: number }>({
    stack: [], window: view.window, offset: 0,
  });
  const [size, setSize] = useState<number>(pageSizes[0]);
  const [retry, setRetry] = useState(0);
  const before = pages.stack.at(-1);
  const read = useCallback((signal: AbortSignal) => load(view, pages.window, before, signal), [load, view, pages.window, before, retry]);
  const { data, error, lastData } = useReportRead(read, ownerLoginHref(location));
  const loading = !data && !error;
  const scope = data ? { ...view, window: { from: data.from, to: data.to } } : view;
  const choose = (v: OwnerUsageView) => go(ownerUsageHref(v));
  const refresh = () => { setPages({ stack: [], window: view.window, offset: 0 }); setRetry(n => n + 1); };
  const page = (pages.stack.length * ownerUsageBatchSize + pages.offset) / size + 1;
  function changePage(next: number) {
    const index = (next - 1) * size - pages.stack.length * ownerUsageBatchSize;
    if (index < 0) setPages(p => ({ ...p, stack: p.stack.slice(0, -1), offset: ownerUsageBatchSize - size }));
    else if (index < ownerUsageBatchSize) setPages(p => ({ ...p, offset: index }));
    else if (data?.next) setPages({
      stack: [...pages.stack, data.next], window: { from: data.from, to: data.to }, offset: 0,
    });
  }
  const filterCount = [view.model, view.workspace, view.key, view.source, view.execution, view.accounting,
    view.stage, view.origin, view.category, view.severity, view.code].filter(Boolean).length;
  return <section className="owner-usage usage-page" aria-label={t("nav.usage")}>
    <header className="relay-page-header relay-workspace-header">
      <h1>{t("nav.usage")}</h1>
      <nav className="relay-page-navigation" aria-label={t("usage.usageView")}><div className="relay-tabs owner-usage-tabs">
        {[false, true].map(errors => <a key={String(errors)} href={ownerUsageHref({ ...view, errors })}
          aria-current={view.errors === errors ? "page" : undefined}>{t(errors ? "common.errors" : "common.requests")}</a>)}
      </div></nav>
    </header>
    <div className="owner-usage-controls">
        <ReportPeriods hours={"hours" in view.window ? view.window.hours : undefined} compact onChange={hours => choose({ ...view, window: { hours } })} />
        <RequestLookup view={scope} go={openRequest} />
        <button className="button quiet-button owner-usage-filter-trigger" type="button"
          aria-label={t("usage.additionalFilters")} aria-expanded={filtersOpen} aria-controls={filterId}
          aria-description={filterCount ? t("usage.activeExtraFilters", { count: filterCount.toLocaleString(locale) }) : undefined}
          data-active={filtersOpen || filterCount > 0 || undefined} onClick={() => setFiltersOpen(open => !open)}>
          <SlidersHorizontal aria-hidden="true" /><span>{t("usage.filters")}</span>
          {filterCount > 0 && <small aria-hidden="true">({filterCount.toLocaleString(locale)})</small>}
        </button>
        <ReportRefreshButton label={t("usage.refreshUsage")} blocked={loading} onRefresh={refresh} />
    </div>
    <div id={filterId} hidden={!filtersOpen}>
      {filtersOpen && <UsageFilters view={view} count={filterCount} choose={next => { setFiltersOpen(false); choose(next); }} />}
    </div>
    {view.workspace && customerCases && <a className="entry-account-link owner-customer-case-link" href={customerCasePath(view.workspace)}
      aria-label={t("access.openCase", { id: view.workspace })}>{t("access.case")}</a>}
    {data ? data.items.length ?
      <div className="table-shell"><div className="table-scroll" role="region" aria-label={t("usage.usageTable")}>
        <RequestTable rows={data.items.slice(pages.offset, pages.offset + size).map(r => {
          const href = ownerUsageHref(scope, r.id);
          const prefix = reportKeyPrefix(r.key);
          return {
            id: r.id, startedAt: new Date(r.at).toISOString(), model: r.model, ...requestOutcome(r.execution),
            keyName: r.keyName ?? prefix, keyHint: prefix, firstTokenMs: r.firstToken, elapsedMs: r.elapsed, tokens: r.tokens,
            charge: r.posted, accounting: r.accounting === "pending" ? "status.pending" : accountingLabel[r.accounting],
            action: <a className="icon-button request-details-trigger" href={href} aria-haspopup="dialog"
              aria-label={t("usage.requestDetailsId", { id: r.id })} onClick={event => {
                if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
                event.preventDefault();
                openRequest(href);
              }}><ChevronRight aria-hidden="true" /></a>,
          };
        })} />
      </div></div>
      : <div className="owner-usage-empty"><p>{t(view.errors ? "ownerUsage.noErrors" : "usage.noRequestsFound")}</p></div>
      : error === "invalid_filter" ? <div className="owner-usage-empty" role="alert"><p>{t("ownerUsage.invalid")}</p>
        <a className="button" href="/admin/usage">{t("usage.resetFilters")}</a></div>
      : error === "cursor_unavailable" ? <div className="owner-usage-empty" role="alert"><p>{t("ownerUsage.cursorUnavailable")}</p>
        <button className="button" onClick={refresh}>{t("usage.refreshUsage")}</button></div>
      : <div className="owner-usage-empty"><ReportStatus error={error} retry={() => setRetry(n => n + 1)} /></div>}
    {(lastData?.items.length || before) ? <Pagination label={t("usage.usagePages")} page={page} size={size}
      count={pages.stack.length * ownerUsageBatchSize + (data?.items.length ?? 0)}
      cursor={{ more: !!data?.next, blocked: !data && loading }} onPage={changePage}
      sizePicker={{ sizes: pageSizes, onChange: next => {
        setSize(next);
        setPages(p => ({ ...p, offset: Math.floor(p.offset / next) * next }));
      } }} /> : null}
  </section>;
}

function RequestLookup({ view, go }: Pick<UsageProps, "go"> & { view: OwnerUsageView }) {
  const { t } = useLocale();
  const [invalid, setInvalid] = useState(false);
  function lookup(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const field = e.currentTarget.elements.namedItem("request") as HTMLInputElement;
    const id = field.value.trim().toLowerCase();
    if (!uuidText.test(id)) { setInvalid(true); field.focus(); }
    else go(ownerUsageHref(view, id));
  }
  return <form className="owner-request-lookup" onSubmit={lookup}>
    <label><span className="sr-only">{t("ownerUsage.requestId")}</span>
      <input name="request" type="search" placeholder={t("ownerUsage.requestId")} maxLength={48} autoComplete="off"
        spellCheck={false} aria-invalid={invalid || undefined} aria-describedby={invalid ? "owner-lookup-error" : undefined}
        onChange={() => setInvalid(false)} /></label>
    <button className="icon-button" type="submit" aria-label={t("ownerUsage.findRequest")} data-relay-tooltip={t("ownerUsage.findRequest")}><Search aria-hidden="true" /></button>
    {invalid && <small id="owner-lookup-error" role="alert">{t("ownerUsage.invalidId")}</small>}
  </form>;
}

function UsageFilters({ view, count, choose }: { view: OwnerUsageView; count: number; choose: (v: OwnerUsageView) => void }) {
  const { t } = useLocale();
  const [invalid, setInvalid] = useState(false);
  const inputs = [["model", "common.model", view.model, 128], ["workspace_id", "ownerUsage.workspaceId", view.workspace, 48],
    ["key_id", "ownerUsage.keyId", view.key, 48], ["source_id", "ownerUsage.sourceId", view.source, 48]] as const;
  function apply(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const params = new URL(ownerUsageHref({ ...defaultOwnerUsage, window: view.window, errors: view.errors }), location.origin).searchParams;
    for (const [field, entry] of new FormData(e.currentTarget)) {
      const value = String(entry).trim();
      if (value) params.set(field, field.endsWith("_id") ? value.toLowerCase() : value);
    }
    const next = parseOwnerUsageView(params.toString());
    if (next) choose(next); else setInvalid(true);
  }
  return <form className="owner-usage-filters" onSubmit={apply} onChange={() => setInvalid(false)}>
      <div className="owner-filter-grid">
        {inputs.map(([name, label, value, max]) => <label key={name}>{t(label)}
          <input name={name} defaultValue={value} maxLength={max} autoComplete="off" spellCheck={false} />
        </label>)}
        <label>{t("usage.execution")}<select name="execution" defaultValue={view.execution ?? ""}><option value="">{t("usage.any")}</option>
          {executions.map(v => <option value={v} key={v}>{t(executionLabel[v])}</option>)}</select></label>
        <label>{t("usage.accounting")}<select name="accounting" defaultValue={view.accounting ?? ""}><option value="">{t("usage.any")}</option>
          {accountings.map(v => <option value={v} key={v}>{t(accountingLabel[v])}</option>)}</select></label>
      </div>
      {(view.errors || hasDiagnosticSelection(view)) && <fieldset className="owner-diagnostic-filters">
        <legend>{t("diagnostics.title")}</legend>
        <div className="owner-filter-grid">
          {Object.entries(diagnosticChoices).map(([field, options]) => {
            const name = field as keyof typeof diagnosticChoices;
            return <label key={field}>{t(diagnosticFilterLabels[name])}
              <select name={field} defaultValue={view[name] ?? ""}>
                <option value="">{t("usage.any")}</option>
                {Object.entries(options).map(([value, message]) => <option value={value} key={value}>{t(message)}</option>)}
              </select>
            </label>;
          })}
          <label>{t("common.errorCode")}<input name="code" defaultValue={view.code} maxLength={64} autoComplete="off" spellCheck={false} /></label>
        </div>
      </fieldset>}
      {invalid && <small role="alert">{t("ownerUsage.invalid")}</small>}
      <div className="owner-filter-actions"><button type="submit" className="key-button key-secondary">{t("ownerUsage.applyFilters")}</button>
        {count > 0 && <a className="button" href={ownerUsageHref({ ...defaultOwnerUsage, window: view.window, errors: view.errors })}>{t("usage.resetFilters")}</a>}</div>
    </form>;
}

const diagnosticFilterLabels = {
  stage: "diagnostics.stage", origin: "diagnostics.origin", category: "diagnostics.category", severity: "diagnostics.severity",
} as const;
