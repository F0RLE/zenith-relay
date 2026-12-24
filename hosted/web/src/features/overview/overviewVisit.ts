import type { ChartLayout } from "@shared/usage/OverviewChart";
import type { OwnerOverviewFilter } from "@/api/owner/ownerOverview";
import { rememberRead } from "../app/WorkspaceReads";

type Visit = { filter: OwnerOverviewFilter; layout: ChartLayout; top: number };

// History only gets an opaque handle. Filter and chart preferences die with this workspace.
export function overviewVisit(reads: Map<string, unknown> | null) {
  if (!reads) return;
  const id = globalThis.history?.state?.overviewVisit;
  return typeof id === "string" ? reads.get(`overview-visit:${id}`) as Visit | undefined : undefined;
}

export function rememberOverview(reads: Map<string, unknown> | null, visit: Visit) {
  if (!reads) return;
  const id = history.state?.overviewVisit ?? crypto.randomUUID();
  history.replaceState({ ...history.state, overviewVisit: id }, "");
  rememberRead(reads, `overview-visit:${id}`, visit);
}
