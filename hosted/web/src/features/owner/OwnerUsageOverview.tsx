import { useCallback, useState, type ReactNode } from "react";
import type { OwnerOverviewFilter } from "../../api/ownerOverview";
import { ownerUsageHref } from "../../api/ownerUsage";
import { useLocale } from "../../i18n/LocaleProvider";
import { OverviewScreen } from "../overview/OverviewScreen";
import { localInterval, useReportRead } from "../usage/ReportTools";
import type { OwnerReportReads } from "./OwnerReports";

export function OwnerUsageOverview({ serviceNotice, serviceLinks, load }: {
  serviceNotice?: string | undefined; serviceLinks?: ReactNode; load: OwnerReportReads["overview"];
}) {
  const { t, locale } = useLocale();
  const [filter, setFilter] = useState<OwnerOverviewFilter>({ hours: 24 });
  const read = useCallback((signal: AbortSignal) => load(filter, signal), [load, filter]);
  const { data, error, lastData } = useReportRead(read, "/admin/login");
  const models = lastData?.models ?? [];
  const loading = !error && !data;
  const refresh = () => setFilter(previous => ({ ...previous }));
  const chooseModel = (model: string) => setFilter({ hours: filter.hours, ...(model ? { model } : {}) });
  const interval = data && localInterval(data.from, data.to, locale, true);
  return <OverviewScreen id="owner-overview-title" owner interval={interval}
    model={filter.model ?? ""} models={models} onModelChange={chooseModel}
    periods={{ hours: filter.hours, allTime: true, onChange: hours => setFilter(previous => ({ ...previous, hours })) }}
    refresh={{ blocked: loading, run: refresh }} data={data} error={error} retry={refresh}
    intervalLink={data ? index => ownerUsageHref({ errors: false, window: data.buckets[index]!, model: filter.model }) : undefined}
    beforeCharts={<>
      {serviceNotice && <p className="owner-overview-notice">{serviceNotice}</p>}
      {data?.moreModels && <p className="owner-model-limit">{t("report.modelListLimited", { count: data.models.length })}</p>}
    </>}>
    {serviceLinks && <section className="owner-service-links" aria-labelledby="owner-service-links-title">
      <h2 id="owner-service-links-title">{t("ownerUsage.serviceSettings")}</h2>
      <div>{serviceLinks}</div>
    </section>}
  </OverviewScreen>;
}
