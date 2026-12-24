import { isHostedModelId } from "@shared/hosted/hostedModels";
import { sourceWireApis } from "@shared/sources/sourceProtocolBindings";
import { control, controlResponse, isUnixMillis, isUuid, record } from "../control";
import { readReceipt } from "./history";
import { readCustomerDiagnostic, type CustomerDiagnostic } from "./requestDiagnostics";
import { readGenerationSpeed, readUsageMetrics, usageBucketsMatchTotals } from "./usageMetrics";
import { parseNonnegativeI64, parseUnsignedDecimal } from "../wireDecimal";

export type Hours = 24 | 168 | 720;
export const executions = ["reserved", "dispatched", "completed", "incomplete", "failed", "uncertain"] as const;
export type Execution = typeof executions[number];
export const isExecution = (v: unknown): v is Execution => executions.includes(v as Execution);
export const usageAccounting = ["held", "pending", "settled", "released"] as const;
export const usageProtocols = [...sourceWireApis, "images"] as const;
export const usageTransports = { http: "HTTP", websocket: "WebSocket" } as const;
type Accounting = typeof usageAccounting[number];
export type UsageProtocol = typeof usageProtocols[number];
type Transport = keyof typeof usageTransports;
export const isAccounting = (v: unknown): v is Accounting => usageAccounting.includes(v as Accounting);
export const isProtocol = (v: unknown): v is UsageProtocol => usageProtocols.includes(v as UsageProtocol);
export const isTransport = (v: unknown): v is Transport => typeof v === "string" && Object.hasOwn(usageTransports, v);
export const usageSearchMax = 64;
export const isUsageSearch = (v: string) => v.length > 0 && [...v].length <= usageSearchMax && !/[\x00-\x1f\x7f]/.test(v);
export const usagePageSizes = [8, 16, 32] as const;
export type UsagePageSize = typeof usagePageSizes[number];
export const isUsagePageSize = (v: number): v is UsagePageSize => usagePageSizes.includes(v as UsagePageSize);
export type UsageSelection = { model?: string | undefined; bucket?: number | undefined; keyId?: string | undefined;
  execution?: Execution | undefined; accounting?: Accounting | undefined; protocol?: UsageProtocol | undefined;
  transport?: Transport | undefined; search?: string | undefined; today?: true | undefined };
export type UsageFilter = UsageSelection & { report: string };
export const reportKeyPrefix = (id: string) => "rlk_" + id.replaceAll("-", "").slice(0, 12);
export const isHours = (n: unknown): n is Hours => n === 24 || n === 168 || n === 720;
const widths = { 24: 24, 168: 7, 720: 30 };
const maxFilterOptions = 8192;
const hourMs = 3600000;
const fail = (): never => { throw new Error("Invalid usage report"); };
const timestamp = (v: unknown) => isUnixMillis(v) ? v : fail();
const counter = (v: unknown, max = Number.MAX_SAFE_INTEGER) =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0 && v <= max ? v : fail();
const integer = (v: unknown) => parseUnsignedDecimal(v, 24) ?? fail();

function metrics(v: unknown) {
  if (!record(v)) return fail();
  const totals = readUsageMetrics(v, counter, integer, fail);
  const outcome = v.completed === undefined && v.finished === undefined ? null : {
    completed: counter(v.completed, totals.requests), finished: counter(v.finished, totals.requests),
  };
  if (outcome && outcome.completed > outcome.finished) return fail();
  return { ...totals, outcome };
}

function bounds(v: Record<string, unknown>, filter: UsageFilter) {
  if (v.report_id !== filter.report || v.model !== (filter.model ?? null) || v.bucket !== (filter.bucket ?? null)
    || v.key_id !== (filter.keyId ?? null) || v.execution !== (filter.execution ?? null)
    || (v.accounting ?? null) !== (filter.accounting ?? null) || (v.protocol ?? null) !== (filter.protocol ?? null)
    || (v.transport ?? null) !== (filter.transport ?? null) || (v.search ?? null) !== (filter.search ?? null)
    || (v.today ?? null) !== (filter.today ?? null)
    || v.coverage !== "complete" || v.currency !== "USD" || v.precision !== 6 || !isHours(v.hours)) return fail();
  const asOf = timestamp(v.as_of_ms), from = timestamp(v.from_ms), to = timestamp(v.to_ms);
  const hours = v.hours, count = widths[hours], step = hours * hourMs / count;
  if (filter.bucket !== undefined && (counter(filter.bucket, count - 1) !== filter.bucket)) return fail();
  if (filter.today && (hours !== 24 || filter.bucket !== undefined)) return fail();
  const start = filter.today ? asOf - asOf % (24 * hourMs) : asOf - hours * hourMs;
  if (from !== (filter.bucket === undefined ? start : start + filter.bucket * step)
    || to !== (filter.bucket === undefined ? asOf : from + step)) return fail();
  return { asOf, from, to, hours, step, count, totals: metrics(v.totals) };
}

export function parseOverview(v: Record<string, unknown>, filter: UsageFilter) {
  const window = bounds(v, filter);
  if (filter.bucket !== undefined || !Array.isArray(v.buckets) || v.buckets.length !== window.count
    || !Array.isArray(v.models) || v.models.length > maxFilterOptions
    || !Array.isArray(v.keys) || v.keys.length > maxFilterOptions) return fail();
  const models = v.models.map(m => isHostedModelId(m) ? m : fail());
  const protocols = v.protocols === undefined ? [] : Array.isArray(v.protocols) && v.protocols.length <= usageProtocols.length
    ? v.protocols.map(p => isProtocol(p) ? p : fail()) : fail();
  const keys = v.keys.map(k => {
    if (!record(k) || !isUuid(k.id) || k.prefix !== reportKeyPrefix(k.id)
      || typeof k.name !== "string" || !k.name || k.name.length > 160 || /[\x00-\x1f\x7f]/.test(k.name)) return fail();
    return { id: k.id, name: k.name, prefix: k.prefix };
  });
  if (new Set(models).size !== models.length || new Set(keys.map(k => k.id)).size !== keys.length
    || new Set(protocols).size !== protocols.length) return fail();
  const buckets = v.buckets.map((b, i) => ({ ...metrics(b), from: window.from + window.step * i, to: window.from + window.step * (i + 1) }));
  if (!usageBucketsMatchTotals(buckets, window.totals)) return fail();
  const outcome = window.totals.outcome;
  if (outcome && (buckets.some(b => !b.outcome && b.requests > 0)
    || buckets.reduce((sum, b) => sum + (b.outcome?.completed ?? 0), 0) !== outcome.completed
    || buckets.reduce((sum, b) => sum + (b.outcome?.finished ?? 0), 0) !== outcome.finished)) return fail();
  return { ...window, report: filter.report, selection: filter.model ?? "", buckets, models, keys, protocols };
}

export function readUsageReceipt(v: unknown) {
  if (!record(v)) return fail();
  const base = readReceipt(v);
  const atMs = timestamp(v.started_at_ms);
  const quality = v.usage_quality;
  if ((quality !== "final" && quality !== "partial" && quality !== "unknown") || Math.floor(atMs / 1000) !== base.at
    || (quality === "final" && base.total === null)
    || (quality === "unknown") !== (base.input === null && base.output === null)) return fail();
  // Reports saved before the timing projection have neither field.
  const elapsed = v.elapsed_ms == null ? null : counter(v.elapsed_ms, 90000);
  const firstToken = v.first_token_ms == null ? null : counter(v.first_token_ms, elapsed ?? 0);
  const generation = readGenerationSpeed(v.generation_tokens_per_second, elapsed, fail);
  const protocol = v.protocol == null ? null : isProtocol(v.protocol) ? v.protocol : fail();
  const transport = v.transport == null ? null : isTransport(v.transport) ? v.transport : fail();
  const cacheWrite = record(v.cache_write_usage) ? parseNonnegativeI64(v.cache_write_usage.write_tokens) : null;
  if ((elapsed !== null && base.status !== "completed")
    || (firstToken !== null && (elapsed === null || firstToken >= elapsed))) return fail();
  return { ...base, atMs, quality, elapsed, firstToken, generation, protocol, transport, cacheWrite };
}

export const usageFilterParams = ["model", "bucket", "key_id", "execution", "accounting", "protocol", "transport", "search", "today"] as const;

export const usageQuery = (filter: UsageSelection & { report?: string | undefined }) => new URLSearchParams({
  ...(filter.report !== undefined ? { report: filter.report } : {}),
  ...(filter.model !== undefined ? { model: filter.model } : {}),
  ...(filter.bucket !== undefined ? { bucket: String(filter.bucket) } : {}),
  ...(filter.keyId !== undefined ? { key_id: filter.keyId } : {}),
  ...(filter.execution !== undefined ? { execution: filter.execution } : {}),
  ...(filter.accounting !== undefined ? { accounting: filter.accounting } : {}),
  ...(filter.protocol !== undefined ? { protocol: filter.protocol } : {}),
  ...(filter.transport !== undefined ? { transport: filter.transport } : {}),
  ...(filter.search !== undefined ? { search: filter.search } : {}),
  ...(filter.today ? { today: "true" } : {}),
});

export async function startUsageReport(hours: Hours, csrf: string, signal: AbortSignal, refresh: boolean) {
  const started = performance.now();
  const v = await control("usage/reports", { method: "POST", headers: {
    "Content-Type": "application/json", "X-Relay-CSRF": csrf,
  }, body: JSON.stringify({ hours, live: true, ...(refresh && { refresh }) }), signal });
  const reuse = v.reuse_for_ms === undefined ? 0 : v.reuse_for_ms;
  if (!isUuid(v.report_id)
    || typeof reuse !== "number" || !Number.isInteger(reuse) || reuse < 0 || reuse > 120_000) return fail();
  return { id: v.report_id, reuseUntil: started + reuse };
}

export async function pinUsageReport(report: string, csrf: string) {
  const v = await control(`usage/reports/${report}/pin`, {
    method: "POST", headers: { "X-Relay-CSRF": csrf }, signal: AbortSignal.timeout(12000),
  });
  if (v.report_id !== report) return fail();
}

export async function readUsageOverview(filter: UsageFilter, signal: AbortSignal) {
  const q = filter.model === undefined ? "" : "?" + new URLSearchParams({ model: filter.model });
  return parseOverview(await control("usage/reports/" + filter.report + q, { signal }), filter);
}

function receiptDiagnostic(value: unknown, { charge, status, basis }: ReturnType<typeof readUsageReceipt>): CustomerDiagnostic | null {
  try {
    const diagnostic = readCustomerDiagnostic(value);
    if (!diagnostic || (diagnostic.action === "check_status") !== (charge === null)) return null;
    // Never let an optional explanation contradict the execution or settlement record.
    if (basis === "not_sent") return diagnostic.code === "relay_not_dispatched" ? diagnostic : null;
    if (status === "completed") return charge === null && diagnostic.code === "relay_settlement_pending" ? diagnostic : null;
    if (status === "reserved" || status === "dispatched") return null;
    if (diagnostic.code === "relay_upstream_failed") return status === "failed" ? diagnostic : null;
    const expected = charge === null ? "relay_outcome_pending" : status === "incomplete" ? "relay_request_incomplete"
      : status === "failed" ? "relay_request_failed" : "relay_outcome_unknown";
    return diagnostic.code === expected ? diagnostic : null;
  } catch {
    // An optional observation must not hide the validated receipt.
    return null;
  }
}

export async function readUsagePage(filter: UsageFilter | undefined, before: string | undefined, id: string | undefined,
  signal: AbortSignal, limit?: UsagePageSize) {
  const q = filter ? usageQuery(filter) : new URLSearchParams();
  if (before) q.set("before", before);
  if (id) q.set("id", id);
  if (limit !== undefined) q.set("limit", String(limit));
  const v = await control("usage/requests?" + q, { signal });
  const window = filter ? bounds(v, filter) : null;
  const size = limit ?? 32;
  if (!Array.isArray(v.items) || v.items.length > (id ? 1 : size)) return fail();
  const items = v.items.map(readUsageReceipt);
  const next = v.next_before;
  if ((next !== null && (!filter || typeof next !== "string" || next.length !== 101
      || id || !/^[0-9a-f]{64}$/.test(next.slice(37)) || next.slice(0, 37) !== items.at(-1)?.id + "." || items.length !== size))
    || new Set(items.map(i => i.id)).size !== items.length
    || (id && items.some(i => i.id !== id))
    || (window && filter && (items.length > window.totals.requests || items.some(i =>
      i.atMs < window.from || i.atMs >= window.to || (filter.model !== undefined && i.model !== filter.model)
      || (filter.keyId !== undefined && i.keyId !== filter.keyId)
      || (filter.execution !== undefined && i.status !== filter.execution)
      || (filter.accounting !== undefined && i.accounting !== filter.accounting)
      || (filter.protocol !== undefined && i.protocol !== filter.protocol)
      || (filter.transport !== undefined && i.transport !== filter.transport)
      || (filter.search !== undefined && !i.id.toLowerCase().includes(filter.search.toLowerCase())))))) return fail();
  const detail = id && !filter && items.length === 1 ? items[0] : undefined;
  if (!detail && v.diagnostic != null) return fail();
  const diagnostic = detail ? receiptDiagnostic(v.diagnostic, detail) : null;
  return { items, next, window, diagnostic };
}

export function usageLink(filter: UsageSelection & { report?: string | undefined }, hours: Hours) {
  const q = usageQuery(filter);
  q.set("hours", String(hours));
  return "/app/usage?" + q;
}

export type UsageExportFormat = "json" | "csv";

export async function downloadUsageReport({ report, ...selection }: UsageFilter, format: UsageExportFormat, signal: AbortSignal) {
  if (!isUuid(report)) return fail();
  return downloadReport(`usage/reports/${report}/${format}?` + usageQuery(selection), format, signal);
}

export async function downloadReport(path: string, format: UsageExportFormat, signal: AbortSignal) {
  const r = await controlResponse(path, { signal });
  if (r.headers.get("content-type")?.split(";")[0] !== (format === "csv" ? "text/csv" : "application/json")) return fail();
  const data = await r.blob();
  if (!data.size || data.size > 8 * 1024 * 1024) return fail();
  return data;
}
