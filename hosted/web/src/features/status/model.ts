import { groupModels } from "../../../../../shared/frontend/modelCatalog";
import type { ModelStatusSnapshot, StatusInterval, StatusMetrics } from "../../api/modelStatus";

export interface StatusModel {
  id: string;
  name: string;
  catalogProvider?: string | null | undefined;
  publisher?: string | null | undefined;
}

export interface StatusRow extends StatusModel {
  metrics: StatusMetrics | undefined;
  intervals: StatusInterval[];
}

export function statusRows(items: ModelStatusSnapshot["items"]): StatusRow[] {
  return items.map(({ model, publisher, metrics, intervals }) => ({ id: model, name: model, publisher, metrics, intervals }));
}

export const statusGroups = (rows: readonly StatusRow[]) =>
  groupModels(rows, { metadata: model => ({ catalogProvider: model.catalogProvider ?? model.publisher ?? null }) });

export function groupSummary(rows: readonly StatusRow[]): StatusMetrics | undefined {
  if (rows.length === 1) return rows[0]?.metrics;
  const available = rows.flatMap(row => row.metrics ? [row.metrics] : []);
  if (!available.length) return undefined;
  const sum = (key: keyof Omit<StatusMetrics, "state">) =>
    available.reduce((total, value) => total + (value[key] ?? 0), 0);
  const spanMs = sum("spanMs"), monitoredMs = sum("monitoredMs"), operationalMs = sum("operationalMs");
  const requestMs = sum("requestMs"), latencySamples = sum("latencySamples");
  return {
    state: !monitoredMs || monitoredMs < spanMs ? "unknown" : operationalMs === spanMs ? "operational"
      : available.every(row => row.state === "unavailable") ? "unavailable" : "degraded",
    spanMs, monitoredMs, operationalMs, requestMs, requests: requestMs ? sum("requests") : null,
    completed: requestMs ? sum("completed") : null,
    latencyMs: latencySamples ? Math.round(available.reduce((total, value) =>
      total + (value.latencyMs ?? 0) * value.latencySamples, 0) / latencySamples) : null,
    latencySamples,
    // Cache hits require token totals, not a mean of the ratios per model.
    cacheBps: null, cacheSamples: 0,
  };
}
