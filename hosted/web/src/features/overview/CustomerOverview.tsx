import { useCallback, useEffect, useState } from "react";
import { readUsageOverview, usageLink } from "../../api/usageReport";
import { useLocale } from "../../i18n/LocaleProvider";
import { localInterval, reportView, useReportRead, useReportSource } from "../usage/ReportTools";
import { OverviewScreen } from "./OverviewScreen";

export function CustomerOverview({ csrf }: { csrf: string }) {
  const { locale } = useLocale();
  const [view] = useState(() => reportView(true));
  const [model, setModel] = useState(view?.model ?? "");
  const source = useReportSource(view, csrf);
  const report = source.report;
  const load = useCallback((signal: AbortSignal) => readUsageOverview({ report: report!, model: model || undefined }, signal), [report, model]);
  const { data, lastData, error } = useReportRead(report ? load : null);
  const models = (data ?? lastData)?.models ?? [];
  const loadedHours = data?.hours;
  useEffect(() => {
    if (!report || !loadedHours) return;
    const q = new URLSearchParams({ report, hours: String(loadedHours), ...(model ? { model } : {}) });
    history.replaceState(null, "", location.pathname + "?" + q);
  }, [report, loadedHours, model]);
  const interval = data && localInterval(data.from, data.to, locale, true);
  const problem = view ? source.error ?? error : "invalid_filter";
  const loading = !data && !problem;
  const hours = loadedHours ?? (source.pinned ? lastData?.hours : undefined) ?? source.hours;
  function refresh(nextHours = hours) {
    const q = new URLSearchParams({ hours: String(nextHours), ...(model ? { model } : {}) });
    history.replaceState(null, "", location.pathname + "?" + q);
    source.refresh(nextHours);
  }
  const retry = view ? () => refresh() : () => location.assign("/app/overview");
  return <OverviewScreen id="customer-overview-title" interval={interval} model={model} models={models} onModelChange={setModel}
    periods={{ hours, disabled: !view || (!report && !problem), onChange: refresh }}
    refresh={{ blocked: loading, run: retry }} data={data} error={problem}
    intervalLink={data && report ? bucket => usageLink({ report, model: model || undefined, bucket }, data.hours) : undefined} />;
}
