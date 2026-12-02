import { readOwnerUsageOverview } from "../../api/ownerOverview";
import { readOwnerRequest, readOwnerUsagePage } from "../../api/ownerUsage";
import type { OwnerReportPage } from "../app/routes";
import { OwnerUsage } from "./OwnerUsage";
import { OwnerUsageOverview } from "./OwnerUsageOverview";
import "./owner-usage.css";

export const ownerReportTitles = { overview: "nav.overview", usage: "nav.usage", request: "request.requestDetails" } as const;

const serverReads = { overview: readOwnerUsageOverview, usage: readOwnerUsagePage, request: readOwnerRequest };
export type OwnerReportReads = typeof serverReads;

export function OwnerReports({ page, serviceNotice, reads = serverReads, navigate, customerCases = true }: {
  page: OwnerReportPage;
  serviceNotice?: string | undefined;
  reads?: OwnerReportReads;
  navigate: (url: URL) => void;
  customerCases?: boolean;
}) {
  const url = new URL(location.href);
  const go = (href: string) => navigate(new URL(href, url));
  return <div className="owner-report-page">
    {page === "overview" && <OwnerUsageOverview serviceNotice={serviceNotice} load={reads.overview} />}
    {page !== "overview" && <OwnerUsage key={url.pathname + url.search} search={url.search} direct={page === "request" ? url : undefined}
      load={reads.usage} loadRequest={reads.request} go={go} customerCases={customerCases} />}
  </div>;
}
