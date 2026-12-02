import { useMemo, useState } from "react";
import type { Hours } from "../../api/usageReport";
import { useLocale } from "../../i18n/LocaleProvider";
import { previewUsageMetrics } from "../../preview/overviewMetrics";
import type { RequestRecord } from "../usage/model";
import { OverviewScreen } from "./OverviewScreen";
import { formatOverviewInterval, overviewTimeline } from "./timeline";

const ranges = { 24: "24h", 168: "week", 720: "month" } as const;

export function OverviewPage({ records, asOf }: { records: readonly RequestRecord[]; asOf: string }) {
  const { locale } = useLocale();
  const [hours, setHours] = useState<Hours>(24);
  const [model, setModel] = useState("");
  const { data, startMs, endMs } = useMemo(() => {
    const timeline = overviewTimeline(records, ranges[hours], asOf, model || "all", locale);
    return {
      data: {
        totals: previewUsageMetrics(timeline.rows),
        buckets: timeline.buckets.map(({ rows, startMs, endMs, interval }) =>
          ({ ...previewUsageMetrics(rows), from: startMs, to: endMs, interval })),
      },
      startMs: timeline.startMs, endMs: timeline.endMs,
    };
  }, [records, hours, asOf, model, locale]);
  const models = [...new Map(records.map(row => [row.model.id, row.model])).values()];
  return <OverviewScreen id="overview-statistics" interval={formatOverviewInterval(startMs, endMs, locale)}
    model={model} models={models} onModelChange={setModel} periods={{ hours, onChange: setHours }} data={data} />;
}
