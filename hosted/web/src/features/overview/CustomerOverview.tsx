import { useCallback, useEffect, useState } from "react";
import { pinUsageReport, readUsageOverview, usageLink } from "@/api/usage/usageReport";
import { useLocale } from "@/i18n/LocaleProvider";
import { localInterval, overviewReadKey, reportReadError, reportView, retainReceipt,
  retryableReport, useReportRead, useReportSource } from "../usage/ReportTools";
import { useUsageUpdates } from "../usage/useUsageUpdates";
import { OverviewScreen } from "./OverviewScreen";

export function CustomerOverview({ csrf, url, active, navigate }: {
  csrf: string; url: URL; active: boolean; navigate: (url: URL) => boolean;
}) {
  const { locale } = useLocale();
  const [view] = useState(() => reportView(true, url.search));
  const [model, setModel] = useState(view?.model ?? "");
  const [pinning, setPinning] = useState(false);
  const [pinError, setPinError] = useState<string>();
  const source = useReportSource(view, csrf);
  const report = source.report;
  const load = useCallback((signal: AbortSignal) => readUsageOverview({ report: report!, model: model || undefined }, signal), [report, model]);
  const { data, lastData, error, cause, revalidating } = useReportRead(report ? load : null, "/login",
    report ? overviewReadKey(report, model) : undefined, true);
  const problem = view ? source.error ?? error ?? pinError : "invalid_filter";
  const available = retainReceipt(problem) || problem === "report_busy" ||
    (problem === "report_not_found" && problem === pinError);
  const displayed = available ? data ?? (source.background &&
    lastData?.selection === model && lastData.hours === source.hours ? lastData : undefined) : undefined;
  const models = available ? (displayed ?? lastData)?.models ?? [] : [];
  const loadedHours = displayed?.hours;
  const loading = source.loading || !!revalidating || (!data && !problem);
  useUsageUpdates("customer", active && !!view && !source.pinned, loading || pinning, displayed?.totals.requests, () => {
    setPinError(undefined);
    source.update();
  }, retryableReport(problem));
  useEffect(() => {
    if (!active || location.pathname !== url.pathname || !report || !loadedHours) return;
    const q = new URLSearchParams({ hours: String(loadedHours), ...(source.pinned && { report: source.pinned }), ...(model ? { model } : {}) });
    history.replaceState(history.state, "", url.pathname + "?" + q);
  }, [active, url, report, source.pinned, loadedHours, model]);
  const interval = displayed && localInterval(displayed.from, displayed.to, locale, true);
  const hours = loadedHours ?? (source.pinned ? lastData?.hours : undefined) ?? source.hours;
  function refresh(nextHours = hours, force = false) {
    setPinError(undefined);
    const q = new URLSearchParams({ hours: String(nextHours), ...(model ? { model } : {}) });
    if (active && location.pathname === url.pathname) history.replaceState(null, "", url.pathname + "?" + q);
    source.refresh(nextHours, force);
  }
  async function openInterval(href: string) {
    if (pinning) return;
    const target = new URL(href, location.href);
    const id = target.searchParams.get("report");
    if (source.rolling && id) {
      setPinning(true);
      setPinError(undefined);
      try { await pinUsageReport(id, csrf); }
      catch (error) { setPinError(reportReadError(error)); return; }
      finally { setPinning(false); }
    }
    if (location.pathname === url.pathname) navigate(target);
  }
  const retry = view ? () => refresh() : () => location.assign("/app/overview");
  return <OverviewScreen id="customer-overview-title" interval={interval} model={model} models={models} onModelChange={setModel}
    periods={{ hours, disabled: !view || (!report && !problem), onChange: refresh }}
    refresh={{ blocked: !view || loading, run: () => refresh(hours, true) }} data={displayed} error={problem} cause={source.cause ?? cause} retry={retry}
    intervalNavigation={displayed ? { href: bucket => usageLink({ report: displayed.report, model: model || undefined, bucket }, displayed.hours),
      open: href => { void openInterval(href); } } : undefined} />;
}
