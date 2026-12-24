import { readOwnerUsageOverview } from "@/api/owner/ownerOverview";
import { downloadOwnerUsage, readOwnerRequest, readOwnerUsagePage } from "@/api/owner/ownerUsage";
import { lazy, Suspense } from "react";
import { Tabs } from "@shared/ui/Tabs";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { isWorkersView, ownerOverviewPath, ownerWorkersPath, type OwnerReportPage } from "@/features/app/routes";
import { OwnerUsage } from "./OwnerUsage";
import { OwnerUsageOverview } from "./OwnerUsageOverview";
import "./owner-usage.css";

export const ownerReportTitles = { overview: "nav.overview", usage: "nav.usage", request: "request.requestDetails" } as const;

const serverReads = { overview: readOwnerUsageOverview, usage: readOwnerUsagePage, request: readOwnerRequest, download: downloadOwnerUsage };
const WorkerServers = lazy(() => import("../workers/WorkerServers"));
export type OwnerReportReads = typeof serverReads;

export function OwnerReports({ page, url, serviceNotice, navigate, active, csrf }: {
  page: OwnerReportPage;
  url: URL;
  serviceNotice?: string | undefined;
  navigate: (url: URL) => void;
  active: boolean;
  csrf: string;
}) {
  const { t } = useLocale();
  const go = (href: string) => navigate(new URL(href, url));
  const workers = isWorkersView(url);
  const tabs = page === "overview" && <Tabs className="relay-tabs owner-overview-tabs" label={t("nav.overview")}
    value={workers ? ownerWorkersPath : ownerOverviewPath} onChange={go} buttonGroup={() => ({})}
    items={[{ id: ownerOverviewPath, label: t("workers.statistics") }, { id: ownerWorkersPath, label: t("workers.title") }]} />;
  return <div className="owner-report-page">
    {page === "overview" && (workers ? <Suspense fallback={<WorkspacePending />}>
      <WorkerServers csrf={csrf} navigation={tabs} />
    </Suspense> : <OwnerUsageOverview serviceNotice={serviceNotice} load={serverReads.overview} openInterval={go}
      live={active} csrf={csrf} navigation={tabs} />)}
    {(page === "usage" || page === "request") && <OwnerUsage url={url} direct={page === "request"}
      load={serverReads.usage} loadRequest={serverReads.request} download={serverReads.download} go={go}
      live={active} />}
  </div>;
}
