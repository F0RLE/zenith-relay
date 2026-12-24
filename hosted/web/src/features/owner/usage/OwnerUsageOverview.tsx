import { useCallback, useState, type ReactNode } from "react";
import type { OwnerOverviewFilter } from "@/api/owner/ownerOverview";
import { ownerUsageHref } from "@/api/owner/ownerUsage";
import { useLocale } from "@/i18n/LocaleProvider";
import { OverviewScreen } from "@/features/overview/OverviewScreen";
import { overviewVisit } from "@/features/overview/overviewVisit";
import { useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { localInterval, retryableReport, useReportRead } from "@/features/usage/ReportTools";
import { useUsageUpdates } from "@/features/usage/useUsageUpdates";
import { pendingExpense } from "@/api/owner/ownerEconomics";
import { Calculator, Plus } from "@/components/Icons";
import { SubscriptionExpenses } from "../economics/SubscriptionExpenses";
import { TariffImpact } from "../economics/TariffImpact";
import type { OwnerReportReads } from "./OwnerReports";

export function OwnerUsageOverview({ serviceNotice, load, openInterval, live, csrf, navigation }: {
  csrf: string; navigation: ReactNode;
  serviceNotice?: string | undefined; load: OwnerReportReads["overview"]; openInterval: (href: string) => void; live: boolean;
}) {
  const { t, locale } = useLocale();
  const reads = useWorkspaceReads();
  const [filter, setFilter] = useState<OwnerOverviewFilter>(() => overviewVisit(reads)?.filter ?? { hours: 24 });
  const [dialog, setDialog] = useState<"expense" | "impact" | null>(() => pendingExpense() ? "expense" : null);
  const read = useCallback((signal: AbortSignal) => load(filter, signal), [load, filter]);
  const { data, error, cause, lastData, revalidating } = useReportRead(read, "/admin/login", `owner-overview:${JSON.stringify(filter)}`, true);
  const models = lastData?.models ?? [];
  const loading = !!revalidating || (!error && !data);
  const refresh = () => setFilter(previous => ({ ...previous }));
  useUsageUpdates("owner", live, loading || !!dialog, data?.totals.requests, refresh, retryableReport(error));
  const chooseModel = (model: string) => setFilter({ hours: filter.hours, ...(model ? { model } : {}) });
  const interval = data && localInterval(data.from, data.to, locale, true);
  return <><OverviewScreen id="owner-overview-title" owner navigation={navigation} interval={interval}
    profit={data && { finance: data.finance, action: <span className="profit-actions">
      <button type="button" className="icon-button" aria-haspopup="dialog" aria-label={t("accountPricing.impact")}
        data-relay-tooltip={t("accountPricing.impact")} onClick={() => setDialog("impact")}><Calculator aria-hidden /></button>
      {!data.finance.filtered && <button type="button" className="icon-button" aria-haspopup="dialog" aria-label={t("economics.addExpense")}
        data-relay-tooltip={t("economics.addExpense")} onClick={() => setDialog("expense")}><Plus aria-hidden /></button>}
    </span> }}
    model={filter.model ?? ""} models={models} onModelChange={chooseModel}
    periods={{ hours: filter.hours, allTime: true, onChange: hours => setFilter(previous => ({ ...previous, hours })) }}
    refresh={{ blocked: loading, run: refresh }} data={data} error={error} cause={cause} retry={refresh}
    intervalNavigation={data ? { href: index => ownerUsageHref({ errors: false, window: data.buckets[index]!, model: filter.model }),
      open: openInterval } : undefined}
    beforeCharts={<>
      {serviceNotice && <p className="owner-overview-notice">{serviceNotice}</p>}
      {data?.moreModels && <p className="owner-model-limit">{t("report.modelListLimited", { count: data.models.length })}</p>}
    </>} />
    {dialog === "expense" && live && <SubscriptionExpenses csrf={csrf} onClose={() => setDialog(null)} onSaved={refresh} />}
    {dialog === "impact" && live && <TariffImpact model={filter.model ?? ""} onClose={() => setDialog(null)} />}
  </>;
}
