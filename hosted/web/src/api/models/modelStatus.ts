import { parseCatalogIdentity } from "./catalog";
import { control, isUnixMillis, record } from "../control";

export const statusStates = {
  operational: "modelStatus.operational", degraded: "modelStatus.degraded",
  unavailable: "modelStatus.unavailable", unknown: "modelStatus.noData",
} as const;
export const currentStates = { ...statusStates, paused: "modelStatus.paused" } as const;
export type StatusState = keyof typeof statusStates;
export type StatusHours = 24 | 168;
export interface StatusAvailability {
  state: StatusState;
  spanMs: number;
  monitoredMs: number;
  operationalMs: number;
}
export interface StatusMetrics extends StatusAvailability {
  requestMs: number;
  requests: number | null;
  completed: number | null;
  latencyMs: number | null;
  latencySamples: number;
  cacheBps: number | null;
  cacheSamples: number;
}
export type StatusValues = StatusAvailability | StatusMetrics;
export interface StatusInterval { startMs: number; endMs: number; metrics?: StatusValues }
export interface CurrentStatus { state: keyof typeof currentStates; observedUntilMs: number | null }

export function parseCurrentStatus(row: unknown, asOf: number): CurrentStatus {
  if (!record(row) || typeof row.state !== "string" || !Object.hasOwn(currentStates, row.state))
    throw new Error("Invalid current model status");
  const observedUntilMs = row.observed_until_ms;
  if (observedUntilMs === null) {
    if (row.state === "operational" || row.state === "degraded") throw new Error("Missing status observation");
  } else if (!isUnixMillis(observedUntilMs) || row.state === "unknown" || row.state === "paused"
    || observedUntilMs !== Math.floor(asOf / 1_800_000) * 1_800_000) throw new Error("Invalid status observation");
  return { state: row.state as CurrentStatus["state"], observedUntilMs };
}

function integer(v: unknown): number {
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) throw new Error("Invalid model status");
  return v;
}
const nullable = (v: unknown) => v === null ? null : integer(v);
export function parseAvailability(v: unknown, expectedSpan: number): StatusAvailability {
  if (!record(v) || typeof v.state !== "string" || !Object.hasOwn(statusStates, v.state))
    throw new Error("Invalid model status");
  const spanMs = integer(v.span_ms), monitoredMs = integer(v.monitored_ms), operationalMs = integer(v.operational_ms);
  const state = v.state as StatusState;
  if (spanMs !== expectedSpan || monitoredMs > spanMs || operationalMs > monitoredMs
    || (state === "unknown") !== (monitoredMs === 0 || monitoredMs < spanMs)
    || (state === "operational") !== (spanMs > 0 && operationalMs === spanMs)
    || (state === "unavailable" && operationalMs !== 0)) throw new Error("Invalid monitoring coverage");
  return { state, spanMs, monitoredMs, operationalMs };
}

function metrics(v: unknown, expectedSpan: number): StatusMetrics {
  if (!record(v)) throw new Error("Invalid model status");
  const availability = parseAvailability(v, expectedSpan);
  const requestMs = integer(v.request_ms), requests = nullable(v.requests), completed = nullable(v.completed);
  const latencyMs = nullable(v.latency_ms), latencySamples = integer(v.latency_samples);
  const cacheBps = nullable(v.cache_bps), cacheSamples = integer(v.cache_samples);
  if (requestMs > expectedSpan || (requests === null) !== (requestMs === 0) || (requests ?? 0) > 8192
    || (completed === null) !== (requests === null) || (completed ?? 0) > (requests ?? 0)
    || cacheSamples > (requests ?? 0) || (cacheBps === null) !== (cacheSamples === 0) || (cacheBps ?? 0) > 10000
    || latencySamples > (completed ?? 0) || (latencyMs === null) !== (latencySamples === 0) || (latencyMs ?? 0) > 90_000)
    throw new Error("Invalid model status coverage");
  return { ...availability, requestMs, requests, completed, latencyMs, latencySamples, cacheBps, cacheSamples };
}

export function parseStatusWindow(data: Record<string, unknown>, hours: StatusHours) {
  if (data.hours !== hours || !Array.isArray(data.intervals) || data.intervals.length !== (hours === 24 ? 48 : 28))
    throw new Error("Invalid model status window");
  const span = hours * 3_600_000, step = span / data.intervals.length, asOf = integer(data.as_of_ms);
  if (asOf < span || asOf > 8.64e15) throw new Error("Invalid model status anchor");
  const windows = data.intervals.map((row: unknown, i): StatusInterval => {
    const startMs = asOf - span + step * i, endMs = startMs + step;
    if (!record(row) || Object.keys(row).length !== 2 || row.from_ms !== startMs || row.to_ms !== endMs)
      throw new Error("Invalid model status interval");
    return { startMs, endMs };
  });
  return { windows, asOf, step, span };
}

export function parseModelStatus(data: unknown, hours: StatusHours) {
  if (!record(data) || !Array.isArray(data.items) || data.items.length > 64) throw new Error("Invalid model status window");
  const { windows, asOf, step, span } = parseStatusWindow(data, hours);
  const seen = new Set<string>();
  const items = data.items.map((row: unknown) => {
    if (!record(row) || !Array.isArray(row.history) || row.history.length !== windows.length)
      throw new Error("Invalid model status row");
    const identity = parseCatalogIdentity(row);
    if (seen.has(identity.model)) throw new Error("Invalid model status row");
    seen.add(identity.model);
    const history = row.history;
    return { ...identity, metrics: metrics(row.metrics, span),
      ...(row.current !== undefined && { current: parseCurrentStatus(row.current, asOf) }),
      intervals: windows.map((w, i) => ({ ...w, metrics: metrics(history[i], step) })) };
  });
  return { items, summary: metrics(data.summary, span * items.length) };
}

export const readModelStatus = async (hours: StatusHours, signal: AbortSignal) =>
  parseModelStatus(await control(`models/status?hours=${hours}`, { signal }), hours);
