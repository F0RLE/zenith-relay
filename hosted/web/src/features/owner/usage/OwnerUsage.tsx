import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { customerCasePath } from "@/api/customer/customerAccess";
import { ownerLoginHref } from "@/api/owner/ownerNavigation";
import { defaultOwnerUsage, ownerUsageBatchSize, ownerUsageHref, parseOwnerUsageView, type OwnerUsageView } from "@/api/owner/ownerUsage";
import { isUsagePageSize, reportKeyPrefix, usagePageSizes, type UsagePageSize } from "@/api/usage/usageReport";
import { CircleCheck } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceTitle } from "@/features/app/WorkspaceTitle";
import { ReportExportButton, useReportExport } from "@/features/usage/ReportExport";
import { ReportStatus, retryableReport, useReportRead } from "@/features/usage/ReportTools";
import { UsageResults } from "@/features/usage/UsageResults";
import { UsagePending, UsageSummary } from "@/features/usage/UsageSummary";
import { useUsageUpdates } from "@/features/usage/useUsageUpdates";
import { OwnerRequest } from "./OwnerRequest";
import { OwnerUsageControls, OwnerUsageHeader } from "./OwnerUsageControls";
import { requestOutcome } from "./ownerUsageDisplay";
import type { OwnerReportReads } from "./OwnerReports";

type UsageProps = { load: OwnerReportReads["usage"]; download: OwnerReportReads["download"];
  go: (href: string) => void; live: boolean };
type UsagePage = Awaited<ReturnType<UsageProps["load"]>>;

export function OwnerUsage({ url, direct, loadRequest, ...props }: UsageProps & {
  url: URL; direct: boolean; loadRequest: OwnerReportReads["request"];
}) {
  const { t } = useLocale();
  const { search } = url;
  const view = useMemo(() => parseOwnerUsageView(search), [search]);
  const [selected, setSelected] = useState<URL>();
  const target = direct ? url : selected;
  return <>
    {view || direct ? <UsageFeed view={view ?? defaultOwnerUsage} login={ownerLoginHref(url)} {...props}
      showingRequest={!!target} openRequest={href => setSelected(new URL(href, url))} />
      : <><header className="relay-page-header relay-workspace-header"><WorkspaceTitle>{t("nav.usage")}</WorkspaceTitle></header>
        <UsageProblem message={t("ownerUsage.invalid")} action={<a className="button" href="/admin/usage">{t("usage.resetFilters")}</a>} /></>}
    {target && <OwnerRequest key={target.href} url={target} load={loadRequest}
      onClose={() => direct ? props.go(ownerUsageHref(view ?? defaultOwnerUsage)) : setSelected(undefined)} />}
  </>;
}

function UsageFeed({ view, load, download, go, openRequest, login, live, showingRequest }: UsageProps & {
  view: OwnerUsageView; openRequest: (href: string) => void; login: string; showingRequest: boolean;
}) {
  const { t } = useLocale();
  const [size, setSize] = useState<UsagePageSize>(usagePageSizes[0]);
  const [retry, setRetry] = useState(0);
  const [resetPage, setResetPage] = useState(0);
  const [pagingView, setPagingView] = useState<string>();
  const href = ownerUsageHref(view);
  const read = useCallback((signal: AbortSignal) => load(view, view.window, undefined, signal), [load, view, retry]);
  const { data, error, cause, lastData, revalidating } = useReportRead(read, login, `owner-usage:${href}`, true);
  const loading = !!revalidating || (!data && !error);
  const refresh = () => {
    // Discard older cursors, but don't remount the first page on a re-read.
    if (pagingView === href) setResetPage(n => n + 1);
    setPagingView(undefined);
    setRetry(n => n + 1);
  };
  const resetView = { ...defaultOwnerUsage, window: view.window };
  const filtered = href !== ownerUsageHref(resetView);
  const choose = (next: OwnerUsageView) => {
    const url = ownerUsageHref(next);
    if (url !== href) go(url);
  };
  const reset = filtered ? () => choose(resetView) : undefined;
  const requestHref = (id: string) => ownerUsageHref(data ? { ...view, window: { from: data.from, to: data.to } } : view, id);
  const totals = data?.totals;
  const exportAction = useReportExport(data && !loading && !error ?
    (_format, signal) => download(view, { from: data.from, to: data.to }, signal) : undefined, login, href);
  useUsageUpdates("owner", live && "hours" in view.window && !showingRequest && pagingView !== href,
    loading || !!exportAction.busy, "rows", () => setRetry(n => n + 1), retryableReport(error));
  useEffect(() => setPagingView(undefined), [href]);

  return <section className="owner-usage usage-page" aria-label={t("nav.usage")}>
    <OwnerUsageHeader view={view} choose={choose} loading={loading} refresh={refresh} exportButton={<ReportExportButton action={exportAction} />} />
    <OwnerUsageControls view={view} choices={(data ?? lastData)?.choices ?? null} choose={choose} reset={reset}
      openRequest={id => openRequest(requestHref(id))} />
    {error && data && <ReportStatus retained error={error} cause={cause} retry={refresh} />}
    {view.workspace && <a className="entry-account-link owner-customer-case-link" href={customerCasePath(view.workspace)}
      aria-label={t("access.openCase", { id: view.workspace })}>{t("access.case")}</a>}
    {totals && <UsageSummary totals={totals} charge={totals.requests && totals.unsettled === totals.requests ? null : totals.spend} />}
    {data ? <UsagePages key={`${href}:${resetPage}`} first={data} href={href} view={view} load={load} login={login} refreshing={!!revalidating}
      onPaging={older => setPagingView(older ? href : undefined)}
      filtered={filtered} size={size} resize={setSize} refresh={refresh} openRequest={openRequest} requestHref={requestHref} />
      : error === "invalid_filter" ? <UsageProblem message={t("ownerUsage.invalid")}
        action={<a className="button" href="/admin/usage">{t("usage.resetFilters")}</a>} />
      : error ? <ReportStatus error={error} retry={refresh} /> : <UsagePending />}
  </section>;
}

function UsagePages({ first, href, view, load, login, filtered, size, resize, refresh, refreshing, openRequest, requestHref, onPaging }: {
  first: UsagePage; href: string; view: OwnerUsageView; load: UsageProps["load"]; login: string;
  filtered: boolean; size: UsagePageSize; resize: (size: UsagePageSize) => void; refresh: () => void; refreshing: boolean;
  requestHref: (id: string) => string; openRequest: (href: string) => void;
  onPaging: (older: boolean) => void;
}) {
  const { t } = useLocale();
  const [stack, setStack] = useState<string[]>([]);
  const [offset, setOffset] = useState(0);
  const [retry, setRetry] = useState(0);
  const before = stack.at(-1);
  const depth = stack.length;
  const bounds = useMemo(() => ({ from: first.from, to: first.to }), [first.from, first.to]);
  const read = useCallback(async (signal: AbortSignal) => ({ ...await load(view, bounds, before, signal), depth }),
    [load, view, bounds, before, depth, retry]);
  const { data: cursor, lastData, error, revalidating } = useReportRead(before ? read : null, login,
    before ? `owner-usage:${href}:${bounds.from}:${bounds.to}:${before}` : undefined);
  const previous = lastData?.from === bounds.from && lastData.to === bounds.to ? lastData : undefined;
  const data = (before ? cursor ?? previous : undefined) ?? { ...first, depth: 0 };
  const busy = refreshing || (!!before && (!cursor || !!revalidating));
  const visibleOffset = data.depth === depth ? offset : data.depth < depth ? ownerUsageBatchSize - size : 0;
  const page = (data.depth * ownerUsageBatchSize + visibleOffset) / size + 1;
  function changePage(next: number) {
    onPaging(next !== 1);
    const index = (next - 1) * size - depth * ownerUsageBatchSize;
    if (index < 0) { setStack(stack.slice(0, -1)); setOffset(ownerUsageBatchSize - size); }
    else if (index < ownerUsageBatchSize) setOffset(index);
    else if (data.next) { setStack([...stack, data.next]); setOffset(0); }
  }
  if (before && error) return error === "cursor_unavailable" ? <UsageProblem message={t("ownerUsage.cursorUnavailable")}
    action={<button type="button" className="button" onClick={refresh}>{t("usage.refreshUsage")}</button>} />
    : <ReportStatus error={error} retry={() => setRetry(n => n + 1)} />;

  return <UsageResults layout="owner" filtered={filtered}
    empty={view.errors ? { icon: CircleCheck, title: t("ownerUsage.noErrors") } : undefined}
    requestHref={requestHref} onOpen={id => openRequest(requestHref(id))}
    rows={data.items.slice(visibleOffset, visibleOffset + size).map(row => {
      const prefix = reportKeyPrefix(row.key);
      return { id: row.id, startedAt: new Date(row.at).toISOString(), model: row.model, ...requestOutcome(row.execution),
        sourceName: row.sourceName ?? row.source, keyName: row.keyName ?? prefix, keyHint: prefix,
        firstTokenMs: row.firstToken, elapsedMs: row.elapsed, speed: row.generation, tokens: row.tokens,
        charge: row.posted, accounting: row.accounting, hold: row.hold };
    })}
    pager={before || data.items.length ? { page, size, busy, onPage: changePage,
      count: data.depth * ownerUsageBatchSize + data.items.length, cursor: { more: !!data.next, blocked: false },
      sizePicker: { sizes: usagePageSizes, onChange: next => {
        if (!isUsagePageSize(next)) return;
        resize(next);
        setOffset(Math.floor(offset / next) * next);
        onPaging(depth !== 0 || offset >= next);
      } },
    } : undefined} />;
}

function UsageProblem({ message, action }: { message: string; action: ReactNode }) {
  return <FailureNotice className="report-state" message={message}>{action}</FailureNotice>;
}
