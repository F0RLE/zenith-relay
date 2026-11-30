import type { MouseEvent, ReactNode } from "react";
import { readOwnerUsageOverview } from "../../api/ownerOverview";
import { readOwnerRequest, readOwnerUsagePage } from "../../api/ownerUsage";
import { ownerReportPageAt, type OwnerReportPage } from "../app/routes";
import { OwnerUsage } from "./OwnerUsage";
import { OwnerUsageOverview } from "./OwnerUsageOverview";
import "./owner-usage.css";

export const ownerReportTitles = { overview: "nav.overview", usage: "nav.usage", request: "request.requestDetails" } as const;

const serverReads = { overview: readOwnerUsageOverview, usage: readOwnerUsagePage, request: readOwnerRequest };
export type OwnerReportReads = typeof serverReads;

export function OwnerReports({ page, serviceNotice, serviceLinks, reads = serverReads, navigate, customerCases = true }: {
  page: OwnerReportPage;
  serviceNotice?: string | undefined;
  serviceLinks?: ReactNode;
  reads?: OwnerReportReads;
  navigate?: (url: URL) => void;
  customerCases?: boolean;
}) {
  const url = new URL(location.href);
  const go = (href: string) => navigate ? navigate(new URL(href, url)) : location.assign(href);
  function followReport(event: MouseEvent<HTMLDivElement>) {
    if (!navigate || event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    const link = event.target instanceof Element ? event.target.closest("a[href]") : null;
    if (!(link instanceof HTMLAnchorElement) || link.target || link.hasAttribute("download")) return;
    const target = new URL(link.href);
    if (target.origin !== url.origin || !ownerReportPageAt(target.pathname)) return;
    event.preventDefault();
    navigate(target);
  }
  // Reset URL-scoped filters and cursor state when revisiting a report in the preview.
  return <div className="owner-report-page" onClick={navigate ? followReport : undefined}>
    {page === "overview" && <OwnerUsageOverview serviceNotice={serviceNotice} serviceLinks={serviceLinks} load={reads.overview} />}
    {page !== "overview" && <OwnerUsage key={url.pathname + url.search} search={url.search} direct={page === "request" ? url : undefined}
      load={reads.usage} loadRequest={reads.request} go={go} customerCases={customerCases} />}
  </div>;
}
