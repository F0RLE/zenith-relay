import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { executions, isExecution, readUsageOverview, readUsagePage, reportKeyPrefix, usageLink,
  type Hours, type UsageSelection } from "../../api/usageReport";
import type { CustomerDiagnostic } from "../../api/requestDiagnostics";
import { CopyButton } from "../../components/CopyButton";
import { Activity, ChevronDown, RefreshCw, Search } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import type { MessageKey } from "../../i18n/types";
import { customerWalletEntryPath } from "../app/routes";
import { localInterval, reportView, ReportPeriods, ReportStatus, retainReceipt, useReportRead, useReportSource } from "./ReportTools";
import { ReportExport } from "./ReportExport";
import { RequestStatusIcon } from "./RequestIndicators";
import "./usage-lists.css";

const outcomes = { reserved: "status.held", dispatched: "status.running", completed: "status.completed",
  incomplete: "receipt.incomplete", failed: "status.error", uncertain: "receipt.uncertain" } as const;
const outcomeIcons = { reserved: "running", dispatched: "running", completed: "completed",
  incomplete: "warning", failed: "failed", uncertain: "warning" } as const;
const accounting = { held: "status.held", pending: "report.awaitingAccounting", settled: "report.settled", released: "report.released" } as const;
const basis = { provider_final: "receipt.final", provider_partial: "receipt.partial", not_sent: "receipt.notSent", policy_waiver: "receipt.waived" } as const;
type Receipt = Awaited<ReturnType<typeof readUsagePage>>["items"][number];
type Options = Pick<Awaited<ReturnType<typeof readUsageOverview>>, "models" | "keys">;
type ReportKey = Options["keys"][number];

export function OwnUsage({ csrf, support, onOverview }: { csrf: string; support: string | undefined; onOverview: (href: string) => void }) {
  const { t } = useLocale();
  const [view] = useState(() => reportView(false));
  const [selection, select] = useState<UsageSelection>(() => ({
    model: view?.model, bucket: view?.bucket, keyId: view?.keyId, execution: view?.execution,
  }));
  const [retryOptions, setRetryOptions] = useState(0);
  const source = useReportSource(view, csrf);
  const report = source.report;
  const id = view?.id;
  const optionsRead = useCallback((signal: AbortSignal) => readUsageOverview({ report: report! }, signal), [report, retryOptions]);
  const { data: options, error: optionsError } = useReportRead(report && !id ? optionsRead : null);
  const hours = options?.hours ?? source.hours;
  const selectionUrl = usageLink({ report, ...selection }, hours);
  useEffect(() => {
    if (!report || !options || id) return;
    history.replaceState(null, "", selectionUrl);
    onOverview(usageLink({ report, model: selection.model }, options.hours).replace("/app/usage", "/app/overview"));
  }, [report, options, id, selectionUrl, selection.model, onOverview]);

  function refresh(width: Hours = hours) {
    const next = { ...selection, bucket: undefined };
    select(next);
    history.replaceState(null, "", usageLink(next, width));
    onOverview(usageLink({ model: next.model }, width).replace("/app/usage", "/app/overview"));
    source.refresh(width);
  }
  if (!view) return <ReportStatus error="invalid_filter" retry={() => location.assign("/app/usage")} />;
  const problem = source.error ?? optionsError;
  const retry = () => {
    if (report && optionsError !== "report_not_found") setRetryOptions(n => n + 1);
    else refresh();
  };
  return <section className="own-history" aria-label={t("nav.usage")}>
    {!id && <div className="report-usage-controls">
      <ReportPeriods hours={hours} onChange={refresh} disabled={!report && !problem} />
      <button type="button" className="icon-button report-refresh" aria-label={t("usage.refreshUsage")} data-relay-tooltip={t("usage.refreshUsage")}
        disabled={!report && !problem} onClick={() => refresh()}><RefreshCw aria-hidden="true" /></button>
    </div>}
    {options && (options.keys.length > 0 || Object.values(selection).some(v => v !== undefined)) &&
      <UsageSelectors value={selection} options={options} onChange={select} />}
    {report && options || id ? <ReceiptPages key={id ?? selectionUrl} report={report} selection={selection} keys={options?.keys}
      id={id} hours={hours} support={support} refresh={() => refresh()} /> : <ReportStatus error={problem} retry={retry} />}
  </section>;
}

function UsageSelectors({ value, options, onChange }: { value: UsageSelection; options: Options; onChange: (v: UsageSelection) => void }) {
  const { t } = useLocale();
  const fields = useRef<HTMLDivElement>(null);
  const chosen = Object.values(value).some(v => v !== undefined);
  const selectedKey = options.keys.find(k => k.id === value.keyId);
  return <div className="report-filter-set">
    <div className="report-usage-filters" ref={fields}>
      <UsageSelect label="common.model" value={value.model ?? ""} onChange={model => onChange({ ...value, model: model || undefined })}>
        <option value="">{t("usage.allModels")}</option>
        {value.model && !options.models.includes(value.model) && <option value={value.model}>{value.model}</option>}
        {options.models.map(m => <option key={m} value={m}>{m}</option>)}
      </UsageSelect>
      <UsageSelect label="common.apiKey" value={value.keyId ?? ""} hint={selectedKey?.prefix ?? (value.keyId ? reportKeyPrefix(value.keyId) : undefined)}
        onChange={keyId => onChange({ ...value, keyId: keyId || undefined })}>
        <option value="">{t("usage.allKeys")}</option>
        {value.keyId && !selectedKey && <option value={value.keyId}>—</option>}
        {options.keys.map(k => <option key={k.id} value={k.id}>{k.name}</option>)}
      </UsageSelect>
      <UsageSelect label="report.outcome" value={value.execution ?? ""} onChange={v => onChange({ ...value, execution: isExecution(v) ? v : undefined })}>
        <option value="">{t("report.allOutcomes")}</option>
        {executions.map(v => <option key={v} value={v}>{t(outcomes[v])}</option>)}
      </UsageSelect>
    </div>
    {chosen && <button type="button" className="button report-reset" onClick={() => {
      fields.current?.querySelector("select")?.focus();
      onChange({});
    }}>{t("usage.resetFilters")}</button>}
  </div>;
}

function UsageSelect({ label, value, hint, onChange, children }: { label: MessageKey; value: string;
  hint?: string | undefined; onChange: (v: string) => void; children: ReactNode }) {
  const { t } = useLocale();
  return <label className="catalog-select"><span className="sr-only">{t(label)}</span>
    <select value={value} data-relay-tooltip={hint} onChange={e => onChange(e.currentTarget.value)}>{children}</select><ChevronDown aria-hidden="true" />
  </label>;
}

function ReceiptPages({ report, selection, keys, id, hours, support, refresh }: { report: string | undefined; selection: UsageSelection;
  keys: ReportKey[] | undefined; id: string | undefined; hours: Hours; support: string | undefined; refresh: () => void }) {
  const { t, locale } = useLocale();
  const { formatUsd } = useFormatters();
  const [cursors, setCursors] = useState<string[]>([]);
  const [retry, setRetry] = useState(0);
  const before = cursors.at(-1);
  const filter = report ? { report, ...selection } : undefined;
  const load = useCallback((signal: AbortSignal) => readUsagePage(report ? { report, ...selection } : undefined, before, id, signal),
    [report, selection, before, id, retry]);
  const { data: current, error, lastData } = useReportRead(load);
  const direct = !!id && !report;
  const data = current ?? (direct && retainReceipt(error) && lastData?.items.length ? lastData : undefined);
  const refreshing = !!data && !current && !error;
  const refreshReceipt = () => { if (!refreshing) setRetry(s => s + 1); };
  const fresh = usageLink(id ? {} : selection, hours);
  if (!data) return <ReportStatus error={error} retry={() => {
    if (error === "report_not_found" || error === "invalid_filter") {
      if (id) location.assign(fresh);
      else refresh();
    }
    else refreshReceipt();
  }} />;
  const window = data.window;
  const keysById = new Map(keys?.map(key => [key.id, key]));
  return <>
    {error && <p className="receipt-refresh-error" role="alert">{t("report.refreshFailed")}</p>}
    {window && <div className="report-window">
      <div className="report-window-heading">
        <div>
          <span data-relay-tooltip={localInterval(window.from, window.to, locale, true)}>{localInterval(window.from, window.to, locale)}</span>
          {window.to !== window.asOf && <small>{t("report.asOf", { time: new Intl.DateTimeFormat(locale, {
            timeZone: "UTC", dateStyle: "short", timeStyle: "medium",
          }).format(window.asOf) + " UTC" })}</small>}
        </div>
        {filter && !id && window.totals.requests > 0 && <ReportExport filter={filter} />}
      </div>
      <div className="report-totals">
        <dl><dt>{t("common.requests")}</dt><dd>{window.totals.requests.toLocaleString(locale)}</dd></dl>
        <dl><dt>{t("report.recordedTokens")}</dt><dd>{window.totals.tokens?.toLocaleString(locale) ?? "—"}</dd></dl>
        <dl><dt>{t("report.postedCharges")}</dt><dd>{formatUsd(window.totals.spend)}</dd></dl>
      </div>
      {(window.totals.samples < window.totals.requests || window.totals.partial > 0) &&
        <small>{t("report.tokenCoverage", { known: window.totals.samples.toLocaleString(locale),
          count: window.totals.requests.toLocaleString(locale), partial: window.totals.partial.toLocaleString(locale) })}</small>}
      {window.totals.unsettled > 0 && <small>{t("usage.unsettledCount", { count: window.totals.unsettled.toLocaleString(locale) })}</small>}
    </div>}
    {!data.items.length ? <WorkspaceEmpty icon={id ? Search : Activity}
      title={t(id ? "diagnostics.receiptNotFound" : "usage.noRequestsFound")} />
      : <div className="report-requests">
        {!id && <div className="report-request-head" aria-hidden="true">
          <span>{t("common.time")}</span><span>{t("common.status")}</span><span>{t("common.model")}</span>
          <span>{t("common.tokens")}</span><span>{t("common.charged")}</span>
        </div>}
        <ul className="own-key-list history-requests">{data.items.map(v => <li key={v.id}><RequestReceipt v={v} apiKey={keysById.get(v.keyId)}
          open={!!id} diagnostic={data.diagnostic} support={support}
          refresh={direct ? refreshReceipt : undefined} refreshing={refreshing}
          liveLink={!id || report ? usageLink({}, hours) + "&id=" + v.id : undefined} /></li>)}</ul>
      </div>}
    {(before || data.next) && <nav className="report-pager" aria-label={t("usage.usagePages")}>
      <button type="button" className="button" disabled={!before} onClick={() => setCursors(p => p.slice(0, -1))}>{t("pagination.previousPage")}</button>
      <button type="button" className="button" disabled={!data.next} onClick={() => { const next = data.next; if (next) setCursors(p => [...p, next]); }}>{t("pagination.nextPage")}</button>
    </nav>}
    {id && <a className="entry-account-link" href={window && filter ? usageLink(filter, window.hours) : fresh}>{t("nav.usage")}</a>}
  </>;
}

function RequestReceipt({ v, apiKey, open, diagnostic, support, refresh, refreshing, liveLink }: { v: Receipt; apiKey: ReportKey | undefined;
  open: boolean; diagnostic: CustomerDiagnostic | null; support: string | undefined; refresh: (() => void) | undefined;
  refreshing: boolean; liveLink: string | undefined }) {
  const { t, locale } = useLocale();
  const { formatDuration, formatSpeed, formatUsd: money } = useFormatters();
  const count = (n: bigint | null) => n?.toLocaleString(locale) ?? "—";
  const time = new Date(v.atMs);
  const date = new Intl.DateTimeFormat(locale, { timeZone: "UTC", dateStyle: "medium", timeStyle: "medium" }).format(time) + " UTC";
  const shortDate = new Intl.DateTimeFormat(locale, { timeZone: "UTC", dateStyle: "short", timeStyle: "short" }).format(time) + " UTC";
  return <details className="own-receipt" open={open || undefined}>
    <summary>
      <time className="receipt-time" dateTime={time.toISOString()} data-relay-tooltip={date}>
        {shortDate}
      </time>
      <span className="receipt-status"><RequestStatusIcon status={outcomeIcons[v.status]} label={t(outcomes[v.status])} /></span>
      <span className="receipt-identity"><strong>{v.model}</strong><small>{t(accounting[v.accounting])}</small></span>
      <span className="receipt-count">
        <span className="sr-only">{t("common.tokens")}: </span>
        <span className="receipt-count-label" aria-hidden="true">{t("common.tokens")}: </span>{count(v.total)}
      </span>
      <span className="receipt-amount"><span className="sr-only">{t("common.charged")}: </span>
        <span>{v.charge === null ? "—" : money(v.charge - (v.credit?.amount ?? 0n))}</span></span>
    </summary>
    {refresh && (diagnostic || v.charge === null || v.basis === "not_sent" || v.status !== "completed") &&
      <ReceiptDiagnostic event={diagnostic} receipt={v} support={support} refresh={refresh} refreshing={refreshing} />}
    <dl>
      <dt className="receipt-reference">{t("usage.requestIdentifier")}</dt>
      <dd className="receipt-reference"><code>{v.id}</code></dd>
      <dt>{t("receipt.started")}</dt><dd>{date}</dd>
      {v.elapsed !== null && <><dt>{t("request.responseTime")}</dt><dd>{formatDuration(v.elapsed)}</dd></>}
      {v.generation !== null && <><dt>{t("usage.generationSpeed")}</dt><dd>{formatSpeed(v.generation)}</dd></>}
      <dt>{t("common.apiKey")}</dt><dd><span data-relay-tooltip={apiKey?.prefix ?? reportKeyPrefix(v.keyId)} tabIndex={0}>{apiKey?.name ?? "—"}</span></dd>
      {v.image ? <><dt>{t("receipt.generatedImages")}</dt><dd>{v.image.count?.toLocaleString(locale) ?? "—"}</dd></> : <>
        <dt>{t("usage.totalTokens")}</dt><dd>{count(v.total)}{v.quality === "partial" && <> · {t("receipt.partial")}</>}</dd>
        <dt>{t("usage.inputTokens")}</dt><dd>{count(v.input)}</dd>
        <dt>{t("usage.cacheRead")}</dt><dd>{count(v.cached)}</dd>
        <dt>{t("usage.outputTokens")}</dt><dd>{count(v.output)}</dd>
      </>}
      <dt>{t("receipt.tariffRevision")}</dt><dd>{v.tariff.toLocaleString(locale)}</dd>
      <dt>{t("receipt.hold")}</dt><dd>{money(v.hold)}</dd>
      <dt>{t("common.charged")}</dt><dd>{v.charge === null ? t(accounting[v.accounting]) : money(v.charge)}{v.basis && <> · {t(basis[v.basis])}</>}</dd>
      {v.credit && <><dt>{t("receipt.credit")}</dt><dd><a className="entry-account-link"
        href={customerWalletEntryPath(v.credit.id)}>+{money(v.credit.amount)}</a></dd></>}
    </dl>
    <div className="receipt-actions">
      {v.receipt && <a className="entry-account-link" href={customerWalletEntryPath(v.receipt)}>{t("receipt.walletEntry")}</a>}
      {liveLink && <a className="entry-account-link" href={liveLink}>{t("request.requestDetails")}</a>}
    </div>
  </details>;
}

function ReceiptDiagnostic({ event, receipt, support, refresh, refreshing }: { event: CustomerDiagnostic | null; receipt: Receipt;
  support: string | undefined; refresh: () => void; refreshing: boolean }) {
  const { t } = useLocale();
  const open = receipt.charge === null;
  const notSent = receipt.basis === "not_sent";
  const inProgress = receipt.status === "reserved" || receipt.status === "dispatched";
  const description = event?.summary ?? (notSent ? "diagnostics.publicNotDispatched"
    : inProgress ? outcomes[receipt.status] : receipt.status === "completed" ? "diagnostics.publicSettling" : "diagnostics.publicUnavailable");
  const guidance = notSent ? "diagnostics.publicRetryNew"
    : open && !inProgress && receipt.status !== "completed" ? "diagnostics.publicCheckFirst"
    : !open && receipt.status === "uncertain" ? "diagnostics.publicStillUnknown" : undefined;
  const summary = JSON.stringify({
    api_version: 1, started_at: new Date(receipt.atMs).toISOString(), request_id: receipt.id,
    ...(event ? { diagnostic_version: event.version, code: event.code } : {}),
    coverage: event?.coverage ?? "unavailable", execution: receipt.status, accounting: receipt.accounting,
  }, null, 2);
  return <div className="receipt-diagnostic">
    <strong aria-live="polite">{t(description)}</strong>
    {guidance && <small>{t(guidance)}</small>}
    <div className="receipt-actions">
      <button type="button" className="button" aria-disabled={refreshing} onClick={refresh}>
        {t(refreshing ? "diagnostics.checkingStatus" : "diagnostics.checkStatus")}
      </button>
      {!open && !notSent && support && <a className="entry-account-link" href={support} rel="noreferrer">{t("public.policy.support")}</a>}
      <CopyButton label={t("diagnostics.copySupport")} text={summary} />
    </div>
  </div>;
}
