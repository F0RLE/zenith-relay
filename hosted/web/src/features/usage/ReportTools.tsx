import { useCallback, useEffect, useState, type Ref } from "react";
import { isHostedModelId } from "@shared/hosted/hostedModels";
import { ControlError, ControlTransportError, InvalidControlResponse, isUuid } from "@/api/control";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { isAccounting, isExecution, isHours, isProtocol, isTransport, isUsageSearch, startUsageReport,
  usageFilterParams, type Hours, type UsageSelection } from "@/api/usage/usageReport";
import { RefreshCw } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import type { Locale } from "@/i18n/catalog";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatUtc } from "@/i18n/values";
import { rememberRead, useWorkspaceReads } from "../app/WorkspaceReads";
import { WorkspaceReadFailure } from "../app/WorkspaceFeedback";

type View = UsageSelection & { hours: Hours; pinned: string | undefined; id: string | undefined };

export function reportView(overview: boolean, query = location.search): View | null {
  const q = new URLSearchParams(query);
  const hours = q.has("hours") ? Number(q.get("hours")) : 24;
  const pinned = q.get("report") ?? undefined, model = q.get("model") ?? undefined;
  const raw = q.get("bucket"), bucket = raw === null ? undefined : /^\d{1,2}$/.test(raw) ? Number(raw) : -1;
  const id = q.get("id") ?? undefined;
  const keyId = q.get("key_id") ?? undefined, execution = q.get("execution") ?? undefined;
  const accounting = q.get("accounting") ?? undefined, protocol = q.get("protocol") ?? undefined;
  const transport = q.get("transport") ?? undefined, search = q.get("search") ?? undefined, today = q.get("today");
  const filtered = usageFilterParams.filter(k => k !== "model").some(k => q.has(k));
  if (["hours", "report", "id", ...usageFilterParams].some(k => q.getAll(k).length > 1)
    || !isHours(hours) || (pinned !== undefined && !isUuid(pinned))
    || (overview && filtered)
    || (model !== undefined && !isHostedModelId(model))
    || (keyId !== undefined && !isUuid(keyId))
    || (execution !== undefined && !isExecution(execution))
    || (accounting !== undefined && !isAccounting(accounting))
    || (protocol !== undefined && !isProtocol(protocol))
    || (transport !== undefined && !isTransport(transport))
    || (search !== undefined && !isUsageSearch(search))
    || (today !== null && (today !== "true" || hours !== 24 || bucket !== undefined))
    || (bucket !== undefined && (!pinned || bucket < 0 || bucket >= 30))
    || (id !== undefined && (overview || !isUuid(id) || (!pinned && (model !== undefined || filtered))))) return null;
  const day = today === "true" || (!overview && !pinned && !id && !q.has("hours"));
  return { hours, pinned, model, bucket, keyId, execution, id,
    ...(accounting !== undefined && { accounting }), ...(protocol !== undefined && { protocol }),
    ...(transport !== undefined && { transport }), ...(search !== undefined && { search }), ...(day && { today: true }) };
}

type ReportRead<T> = { data?: T; error?: string; cause?: unknown; lastData?: T | undefined; revalidating?: true };
export function reportReadError(error: unknown) {
  if (error instanceof DOMException && error.name === "TimeoutError") return "report_timeout";
  if (error instanceof InvalidControlResponse || error instanceof SyntaxError) return "report_invalid_reply";
  if (error instanceof ControlTransportError) return "report_network";
  if (!(error instanceof ControlError)) return "unavailable";
  if (error.status === 401 || error.status === 403) return "report_forbidden";
  if (error.status === 404) return error.code === "report_not_found" ? error.code : "not_found";
  if (error.status === 429) return error.code === "report_busy" || error.code === "report_too_large" ||
    error.code === "export_busy" ? error.code : "report_read_busy";
  if (error.status >= 500) return "report_server";
  return error.code === "invalid_filter" || error.code === "cursor_unavailable" ? error.code : "report_request_failed";
}

export const retainReceipt = (error: string | undefined) => error === undefined ||
  ["unavailable", "report_server", "report_invalid_reply", "report_timeout", "report_network", "report_read_busy"].includes(error);

export const retryableReport = (error: string | undefined) => error !== undefined &&
  (error !== "report_invalid_reply" && retainReceipt(error) || error === "report_busy" || error === "report_not_found");

export function useReportRead<T>(load: ((signal: AbortSignal) => Promise<T>) | null, loginPath = "/login",
  snapshotKey?: string, keepSnapshot = false): ReportRead<T> {
  const reads = useWorkspaceReads();
  const [state, setState] = useState<ReportRead<T> & { load: typeof load; key: string | undefined }>();
  useEffect(() => {
    if (!load) return;
    const c = new AbortController();
    const timer = setTimeout(() => c.abort(new DOMException("Report request timed out", "TimeoutError")), 12000);
    let active = true;
    void load(c.signal).then(data => {
      if (!active) return;
      if (snapshotKey) rememberRead(reads, snapshotKey, data);
      setState({ load, key: snapshotKey, data, lastData: data });
    }).catch(e => {
      if (!active) return;
      if (e instanceof ControlError && e.status === 401) location.replace(loginPath);
      const error = reportReadError(c.signal.aborted ? c.signal.reason : e);
      const cached = keepSnapshot && snapshotKey && retainReceipt(error) ? reads?.get(snapshotKey) as T | undefined : undefined;
      if (snapshotKey && cached === undefined) reads?.delete(snapshotKey);
      setState(previous => {
        const data = keepSnapshot && retainReceipt(error) ?
          cached ?? (previous?.key === snapshotKey ? previous?.data : undefined) : undefined;
        return { load, key: snapshotKey, lastData: retainReceipt(error) ? data ?? previous?.lastData : undefined,
          ...(data !== undefined && { data }), error, cause: e };
      });
    }).finally(() => clearTimeout(timer));
    return () => { active = false; clearTimeout(timer); c.abort(); };
  }, [load, loginPath, reads, snapshotKey, keepSnapshot]);
  if (load && state?.load === load) return state;
  const previous = load && snapshotKey ? (reads?.get(snapshotKey) as T | undefined) ??
    (keepSnapshot && state?.key === snapshotKey ? state.data : undefined) : undefined;
  return previous === undefined ? { lastData: state?.lastData } : { data: previous, lastData: previous, revalidating: true };
}

export function useReportSource(view: View | null, csrf: string) {
  const reads = useWorkspaceReads();
  type Recent = Awaited<ReturnType<typeof startUsageReport>>;
  const [source, setSource] = useState<{ hours: Hours; pinned?: string | undefined; recent?: string | undefined;
    force?: boolean; previous?: string | undefined }>(() => {
    const hours = view?.hours ?? 24;
    const cached = reads?.get(`report-source:${hours}`) as Recent | undefined;
    return { hours, pinned: view?.pinned,
      recent: view && !view.id && !view.pinned && cached && cached.reuseUntil > performance.now() ? cached.id : undefined };
  });
  const { hours, pinned, recent } = source;
  const start = useCallback(async (signal: AbortSignal) => {
    const snapshot = await startUsageReport(source.hours, csrf, signal, source.force === true);
    signal.throwIfAborted();
    rememberRead(reads, `report-source:${source.hours}`, snapshot);
    return snapshot.id;
  }, [source, csrf, reads]);
  const load = view && !view.id && !pinned && !recent ? start : null;
  const created = useReportRead(load);
  const report = pinned ?? recent ?? created.data ?? source.previous;
  function refresh(hours = source.hours, force = false) {
    setSource({ hours, force, previous: force && hours === source.hours && !pinned ? report : undefined });
  }
  function update() {
    setSource({ hours, previous: report });
  }
  return { report, rolling: !pinned, pinned, hours, update, refresh,
    loading: !!load && !created.data && !created.error, error: created.error, cause: created.cause, background: !!source.previous };
}

export const overviewReadKey = (report: string, model = "") => `overview:${report}:${model}`;

export function ReportRefreshButton({ label, blocked, onRefresh, ref }: {
  label: string; blocked: boolean; onRefresh: () => void; ref?: Ref<HTMLButtonElement>;
}) {
  return <button ref={ref} type="button" className="icon-button report-refresh" aria-label={label}
    data-relay-tooltip={label} aria-disabled={blocked} onClick={() => { if (!blocked) onRefresh(); }}>
    <RefreshCw aria-hidden="true" />
  </button>;
}

export function reportErrorLabel(error: string, exporting: boolean | "json" | "csv" = false) {
  return error === "report_not_found" ? "report.expired" : error === "report_busy" ? "report.busy"
    : error === "not_found" ? "diagnostics.receiptNotFound"
    : error === "export_busy" ? "report.exportBusy"
    : error === "report_too_large" ? (exporting === "json" ? "report.diagnosticsTooLarge" : "report.tooLarge") : error === "invalid_filter" ? "report.invalid"
    : error === "report_timeout" ? "report.timeout" : error === "report_network" ? "report.network"
    : error === "report_server" ? "read.server" : error === "report_invalid_reply" ? "read.invalid"
    : error === "report_forbidden" ? "report.forbidden" : error === "report_read_busy" ? "report.readBusy"
    : exporting ? "report.downloadFailed" : "unavailable.server";
}

export function ReportStatus({ error, retry, retained, cause }: {
  error?: string | undefined; retry?: () => void; retained?: boolean; cause?: unknown;
}) {
  const { t } = useLocale();
  if (!error) return <WorkspacePending />;
  if (retained) return <WorkspaceReadFailure message={t(reportErrorLabel(error))} cause={cause}
    retry={error === "report_too_large" ? undefined : retry} />;
  return <FailureNotice className="report-state" message={t(reportErrorLabel(error))}>
    {retry && error !== "report_too_large" && <button className="button" type="button" onClick={retry}>{t("common.retry")}</button>}
  </FailureNotice>;
}

export function localInterval(from: number, to: number, locale: Locale, exact = false) {
  const format = new Intl.DateTimeFormat(locale, { timeZone: "UTC", year: "numeric", month: "short", day: "numeric",
    hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23", ...(exact ? { fractionalSecondDigits: 3 } as const : {}) });
  return formatUtc(format.formatRange(from, to), locale);
}
