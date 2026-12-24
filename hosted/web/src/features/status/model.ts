import type { CurrentStatus, StatusAvailability, StatusInterval, StatusMetrics, StatusValues } from "@/api/models/modelStatus";
import type { CatalogIdentity } from "@/api/models/catalog";
import type { CatalogCompany } from "../models/catalogOrder";

export type StatusPeriod = "day" | "week";

export interface StatusModel extends CatalogCompany {
  id: string;
  name: string;
}

interface StatusData {
  current?: CurrentStatus;
  metrics: StatusValues;
  intervals: StatusInterval[];
}

export type StatusRow = StatusModel & StatusData;
export interface StatusSnapshot {
  items: (CatalogIdentity & StatusData)[];
  summary?: StatusMetrics;
}

export function statusRows(items: StatusSnapshot["items"]): StatusRow[] {
  return items.map(({ model, ...row }) => ({ id: model, name: model, ...row }));
}

export function groupSummary(rows: readonly StatusRow[]): StatusValues | undefined {
  if (rows.length === 1) return rows[0]?.metrics;
  const available = rows.map(row => row.metrics);
  if (!available.length) return undefined;
  const duration = (key: "spanMs" | "monitoredMs" | "operationalMs") =>
    available.reduce((total, value) => total + value[key], 0);
  const spanMs = duration("spanMs"), monitoredMs = duration("monitoredMs"), operationalMs = duration("operationalMs");
  const summary: StatusAvailability = {
    state: !monitoredMs || monitoredMs < spanMs ? "unknown" : operationalMs === spanMs ? "operational"
      : available.every(row => row.state === "unavailable") ? "unavailable" : "degraded",
    spanMs, monitoredMs, operationalMs,
  };
  if (!available.every(value => "requests" in value)) return summary;
  const sum = (key: "requests" | "completed" | "requestMs" | "latencySamples") =>
    available.reduce((total, value) => total + (value[key] ?? 0), 0);
  const requestMs = sum("requestMs"), latencySamples = sum("latencySamples");
  return {
    ...summary, requestMs, requests: requestMs ? sum("requests") : null,
    completed: requestMs ? sum("completed") : null,
    latencyMs: latencySamples ? Math.round(available.reduce((total, value) =>
      total + (value.latencyMs ?? 0) * value.latencySamples, 0) / latencySamples) : null,
    latencySamples,
    // Cache hits require token totals, not a mean of the ratios per model.
    cacheBps: null, cacheSamples: 0,
  };
}
