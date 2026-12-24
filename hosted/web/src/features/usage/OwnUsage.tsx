import { useCallback, useEffect, useState } from "react";
import { downloadUsageReport, executions, isAccounting, isExecution, isProtocol, isTransport, isUsagePageSize, pinUsageReport, readUsageOverview,
  readUsagePage, reportKeyPrefix, usageAccounting, usageLink, usagePageSizes, usageQuery, usageSearchMax, usageTransports,
  type Hours, type UsagePageSize, type UsageSelection } from "@/api/usage/usageReport";
import { useLocale } from "@/i18n/LocaleProvider";
import { CustomerRequestReceipt, CustomerRequestRoute, outcomeIcons, outcomes } from "./CustomerRequest";
import { accountingLabel as accounting, netCharge, type UsageReceipt } from "./receipt";
import { usageProtocolKey } from "./model";
import { usagePeriodOptions, type UsagePeriod } from "./period";
import { ReportExportButton, useReportExport } from "./ReportExport";
import { overviewReadKey, reportReadError, reportView, ReportRefreshButton, ReportStatus, retainReceipt,
  retryableReport, useReportRead, useReportSource } from "./ReportTools";
import { RequestDetailsDialog } from "./RequestDetails";
import { UsageResults } from "./UsageResults";
import { UsagePending, UsageSummary } from "./UsageSummary";
import { UsageToolbar, type UsageControls } from "./UsageToolbar";
import { useUsageUpdates } from "./useUsageUpdates";

type Options = Awaited<ReturnType<typeof readUsageOverview>>;
type PageRead = { key: string; pending: boolean; error: string | undefined };
const periodHours = { today: 24, "24h": 24, week: 168, month: 720 } as const;
const availablePeriods: readonly UsagePeriod[] = ["today", "24h", "week", "month"];

export function OwnUsage({ csrf, url, active, support, onOverview, navigate }: {
  csrf: string; url: URL; active: boolean; support: string | undefined; onOverview: (href: string) => void; navigate: (href: string) => void;
}) {
  const { t } = useLocale();
  const [view] = useState(() => reportView(false, url.search));
  const [selection, select] = useState<UsageSelection>(() => {
    if (!view) return {};
    const { hours: _hours, pinned: _pinned, id: _id, ...initial } = view;
    return initial;
  });
  const [query, setQuery] = useState(view?.search ?? "");
  const [size, setSize] = useState<UsagePageSize>(8);
  const [retryOptions, setRetryOptions] = useState(0);
  const [pageRead, setPageRead] = useState<PageRead>();
  const [held, setHeld] = useState<string>();
  const source = useReportSource(view, csrf);
  const report = source.report;
  const id = view?.id;
  const optionsRead = useCallback((signal: AbortSignal) => readUsageOverview({ report: report! }, signal), [report, retryOptions]);
  const { data: options, lastData: lastOptions, error: optionsError, cause: optionsCause, revalidating: optionsPending } =
    useReportRead(report && !id ? optionsRead : null, "/login", report && !id ? overviewReadKey(report) : undefined, true);
  const sourceProblem = source.error ?? optionsError;
  const showPrevious = source.background && (retainReceipt(sourceProblem) || sourceProblem === "report_busy");
  const displayedOptions = options ?? (showPrevious && lastOptions?.hours === source.hours ? lastOptions : undefined);
  const hours = displayedOptions?.hours ?? source.hours;
  const selectionUrl = usageLink({ report: source.pinned, ...selection }, hours);
  const selectionKey = usageQuery({ report, ...selection }).toString();
  const filterKey = `${hours}:${usageQuery(selection)}`;
  const searchPending = (query.trim() || undefined) !== selection.search;
  const pageState = pageRead?.key === selectionKey ? pageRead : undefined;
  const waitingForReport = source.loading || !!optionsPending || (!!report && !options && !sourceProblem);
  const exportAction = useReportExport(report && options && pageState?.pending === false && !pageState.error &&
    !sourceProblem && !waitingForReport && !searchPending
    ? (format, signal) => downloadUsageReport({ report, ...selection }, format, signal) : undefined, "/login", selectionKey);
  useUsageUpdates("customer", active && !!view && !id && !source.pinned && selection.bucket === undefined && held !== filterKey,
    waitingForReport || (!sourceProblem && pageState?.pending !== false) || !!exportAction.busy || searchPending,
    "rows", source.update, retryableReport(sourceProblem ?? pageState?.error));
  useEffect(() => setHeld(undefined), [filterKey]);
  useEffect(() => {
    if (!active || location.pathname !== url.pathname || !report || !options || id) return;
    history.replaceState(null, "", selectionUrl);
    onOverview(usageLink({ report: source.pinned, model: selection.model }, options.hours).replace("/app/usage", "/app/overview"));
  }, [active, url, report, options, id, source.pinned, selectionUrl, selection.model, onOverview]);
  useEffect(() => {
    const search = query.trim() || undefined;
    if (search === selection.search) return;
    const timer = setTimeout(() => select(current => ({ ...current, search })), 250);
    return () => clearTimeout(timer);
  }, [query, selection.search]);

  function refresh(width: Hours = hours, today = width === 24 && selection.today === true, force = false) {
    setHeld(undefined);
    const next = { ...selection, bucket: undefined, today: today ? true as const : undefined };
    select(next);
    if (active && location.pathname === url.pathname) history.replaceState(null, "", usageLink(next, width));
    onOverview(usageLink({ model: next.model }, width).replace("/app/usage", "/app/overview"));
    source.refresh(width, force);
  }
  function change(field: keyof UsageControls, value: string) {
    switch (field) {
      case "query": setQuery(value.replace(/[\x00-\x1f\x7f]/g, "")); break;
      case "status": select(current => ({ ...current, execution: isExecution(value) ? value : undefined })); break;
      case "model": select(current => ({ ...current, model: value || undefined })); break;
      case "key": select(current => ({ ...current, keyId: value || undefined })); break;
      case "protocol": select(current => ({ ...current, protocol: isProtocol(value) ? value : undefined })); break;
      case "transport": select(current => ({ ...current, transport: isTransport(value) ? value : undefined })); break;
      case "accounting": select(current => ({ ...current, accounting: isAccounting(value) ? value : undefined })); break;
    }
  }
  if (!view) return <ReportStatus error="invalid_filter" retry={() => location.assign("/app/usage")} />;
  if (id) return <CustomerRequestRoute id={id} report={report} selection={selection} hours={hours} support={support} navigate={navigate} />;

  const problem = sourceProblem;
  const retry = () => {
    if (report && optionsError && optionsError !== "report_not_found" && !source.error) setRetryOptions(n => n + 1);
    else if (!source.pinned && retryableReport(problem)) source.update();
    else refresh();
  };
  const blocked = !report && !problem;
  const { today, ...filters } = selection;
  const selectedKey = displayedOptions?.keys.find(key => key.id === selection.keyId);
  const models = displayedOptions?.models ?? [];
  const protocols = displayedOptions?.protocols ?? [];
  return <section className="usage-page" aria-label={t("nav.usage")}>
    <UsageToolbar value={{ status: selection.execution ?? "", model: selection.model ?? "", key: selection.keyId ?? "",
      protocol: selection.protocol ?? "", transport: selection.transport ?? "", accounting: selection.accounting ?? "", query }}
      onChange={change} searchLabel="request.requestId" searchMax={usageSearchMax}
      keyHint={selectedKey?.prefix ?? (selection.keyId ? reportKeyPrefix(selection.keyId) : undefined)}
      reset={query || Object.values(filters).some(v => v !== undefined) ? () => { setQuery(""); select({ today }); } : undefined}
      period={{ label: t("usage.periodUtc"), value: today ? "today" : hours === 24 ? "24h" : hours === 168 ? "week" : "month",
        disabled: blocked, options: usagePeriodOptions(t, availablePeriods), onChange: value => {
          if (!Object.hasOwn(periodHours, value)) return;
          const width = periodHours[value as keyof typeof periodHours];
          if (options && width === hours) select(current => ({ ...current, bucket: undefined, today: value === "today" ? true : undefined }));
          else refresh(width, value === "today");
        } }}
      options={{
        status: executions.map(value => ({ value, label: t(outcomes[value]) })),
        model: [...new Set([...models, ...(selection.model ? [selection.model] : [])])].map(value => ({ value, label: value })),
        key: [...(displayedOptions?.keys ?? []).map(key => ({ value: key.id, label: key.name })),
          ...(selection.keyId && !selectedKey ? [{ value: selection.keyId, label: reportKeyPrefix(selection.keyId) }] : [])],
        protocol: [...new Set([...protocols, ...(selection.protocol ? [selection.protocol] : [])])]
          .map(value => ({ value, label: t(usageProtocolKey(value)) })),
        transport: Object.entries(usageTransports).map(([value, label]) => ({ value, label })),
        accounting: usageAccounting.map(value => ({ value, label: t(accounting[value]) })),
      }}
      actions={<>
        <ReportRefreshButton label={t("usage.refreshUsage")} blocked={waitingForReport}
          onRefresh={() => refresh(hours, selection.today === true, true)} />
        <ReportExportButton action={exportAction} csv />
      </>} />
    {problem && <ReportStatus retained={!!report && showPrevious && !!displayedOptions} error={problem}
      cause={source.cause ?? optionsCause} retry={retry} />}
    {report && (!problem || showPrevious) ?
      <ReceiptPages key={filterKey} cacheKey={selectionKey} report={report} selection={selection} options={displayedOptions}
        size={size} resize={setSize} refresh={source.pinned ? () => refresh() : source.update}
        rolling={source.rolling} csrf={csrf} updating={waitingForReport} onRead={setPageRead}
        onHold={value => setHeld(value ? filterKey : undefined)} />
      : !problem && <UsagePending />}
  </section>;
}

function ReceiptPages({ cacheKey, report, selection, options, size, resize, refresh, rolling, csrf, updating, onRead, onHold }: {
  cacheKey: string; report: string; selection: UsageSelection; options: Options | undefined;
  size: UsagePageSize; resize: (size: UsagePageSize) => void; refresh: () => void;
  rolling: boolean; csrf: string; updating: boolean; onRead: (read: PageRead) => void; onHold: (hold: boolean) => void;
}) {
  const { t } = useLocale();
  const [cursors, setCursors] = useState<string[]>([]);
  const [retry, setRetry] = useState(0);
  const [detail, setDetail] = useState<{ receipt: UsageReceipt; key: Options["keys"][number] | undefined }>();
  const [pinning, setPinning] = useState(false);
  const [pinError, setPinError] = useState<string>();
  const [savedReport, setSavedReport] = useState<string>();
  const before = cursors.at(-1);
  const page = cursors.length + 1;
  const load = useCallback(async (signal: AbortSignal) => ({
    ...await readUsagePage({ report, ...selection }, before, undefined, signal, size), page, size,
  }), [report, selection, before, page, size, retry]);
  const { data, lastData, error, cause, revalidating } = useReportRead(load, "/login",
    `usage:${cacheKey}:${size}:${before ?? ""}`, true);
  const loaded = data ?? lastData;
  useEffect(() => {
    onRead({ key: cacheKey, pending: !error && (!data || !!revalidating), error });
  }, [data, revalidating, error, cacheKey, onRead]);
  const failure = error ?? pinError;
  const status = failure && <ReportStatus retained={!!loaded?.window && !!options} error={failure} cause={cause} retry={() => {
    setPinError(undefined);
    if (failure === "report_not_found" || failure === "invalid_filter") {
      setCursors([]);
      onHold(false);
      refresh();
    } else setRetry(n => n + 1);
  }} />;
  if (!loaded?.window || !options) return status || <UsagePending />;
  const busy = updating || !data || revalidating === true || pinning;
  const { window, items } = loaded;
  const { totals } = window;
  const keys = new Map(options.keys.map(key => [key.id, key]));
  function showDetail(id: string) {
    const receipt = items.find(v => v.id === id);
    if (!receipt) return;
    onHold(true);
    setDetail({ receipt, key: keys.get(receipt.keyId) });
  }
  async function changePage(nextPage: number) {
    if (busy) return;
    if (nextPage < page) {
      setCursors(current => current.slice(0, -1));
      onHold(nextPage > 1);
    } else if (data?.next) {
      onHold(true);
      if (rolling && savedReport !== report) {
        setPinning(true);
        setPinError(undefined);
        try {
          await pinUsageReport(report, csrf);
          setSavedReport(report);
        } catch (error) {
          setPinError(reportReadError(error));
          onHold(false);
          return;
        } finally {
          setPinning(false);
        }
      }
      setCursors(current => [...current, data.next!]);
    }
  }
  return <>
    {status}
    <UsageSummary totals={totals} charge={totals.requests && totals.unsettled === totals.requests ? null : totals.spend} />
    <UsageResults rows={items.map(receipt => {
      const key = keys.get(receipt.keyId);
      const keyHint = key?.prefix ?? reportKeyPrefix(receipt.keyId);
      return { id: receipt.id, startedAt: new Date(receipt.atMs).toISOString(), model: receipt.model,
        tone: outcomeIcons[receipt.status], status: outcomes[receipt.status],
        ...(receipt.protocol && { protocol: t(usageProtocolKey(receipt.protocol)) }),
        ...(receipt.transport && { transport: usageTransports[receipt.transport] }),
        keyName: key?.name ?? keyHint, keyHint, firstTokenMs: receipt.firstToken, elapsedMs: receipt.elapsed,
        speed: receipt.generation, tokens: receipt.total, charge: netCharge(receipt), accounting: receipt.accounting, hold: receipt.hold };
    })} filtered={options.totals.requests > 0} onOpen={showDetail} pager={{
      count: totals.requests, page: loaded.page, size: loaded.size, busy,
      onPage: nextPage => { void changePage(nextPage); },
      sizePicker: { sizes: usagePageSizes, onChange: value => {
        if (!busy && isUsagePageSize(value) && value !== size) { setCursors([]); onHold(false); resize(value); }
      } },
    }} />
    {detail && <RequestDetailsDialog onClose={() => { setDetail(undefined); onHold(page > 1); }}>
      <CustomerRequestReceipt receipt={detail.receipt} apiKey={detail.key} />
    </RequestDetailsDialog>}
  </>;
}
