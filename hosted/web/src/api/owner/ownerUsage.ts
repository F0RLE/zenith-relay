import { isHostedModelId, isSortedHostedModelIds } from "@shared/hosted/hostedModels";
import { control, isUnixMillis as validTimestamp, isUuid as hexId, record } from "../control";
import { isTextProtocol } from "../models/catalog";
import { ownerRequestPrefix, ownerUsagePath } from "@/features/app/routes";
import { downloadReport, isExecution, isHours, readUsageReceipt, type Execution, type Hours } from "../usage/usageReport";
import { diagnosticChoices, diagnosticCode, readOwnerDiagnostic } from "../usage/requestDiagnostics";
import { parseRequestTokenTotal, readGenerationSpeed, readUsageMetrics } from "../usage/usageMetrics";
import { parseNonnegativeI64, parseUnsignedDecimal } from "../wireDecimal";

export const accountings = ["held", "pending", "settled", "released"] as const;
const issueCodes = ["execution", "settlement", "usage_evidence", "credit_pending"] as const;
const eventKinds = ["reserved", "dispatch_permitted", "terminal_observed", "terminal_applied",
  "hold_closed", "late_usage", "credit_posted"] as const;
type Accounting = typeof accountings[number];
type Issue = typeof issueCodes[number];
type Bounds = { from: number; to: number };
type Selection = { model?: string | undefined; workspace?: string | undefined; key?: string | undefined;
  source?: string | undefined; execution?: Execution | undefined; accounting?: Accounting | undefined;
  stage?: string | undefined; origin?: string | undefined; category?: string | undefined; severity?: string | undefined; code?: string | undefined };
export type OwnerUsageView = Selection & { errors: boolean; window: { hours: Hours | 0 } | Bounds };
export const defaultOwnerUsage: OwnerUsageView = { errors: false, window: { hours: 168 } };
export const ownerUsageBatchSize = 32;

const fail = (): never => { throw new Error("Invalid owner usage response"); };
const timestamp = (v: unknown) => validTimestamp(v) ? v : fail();
const id = (v: unknown) => hexId(v) ? v : fail();
const optionalId = (v: unknown) => v === null ? null : id(v);
const amount = (v: unknown) => parseNonnegativeI64(v) ?? fail();
const keyName = (v: unknown) => v == null ? null
  : typeof v === "string" && v.length > 0 && v.length <= 160 && !/[\x00-\x1f\x7f]/.test(v) ? v : fail();
const sourceName = (v: unknown) => typeof v === "string" && v.length > 0 && v.length <= 240 && !/[\x00-\x1f\x7f]/.test(v) ? v : fail();
const duration = (v: unknown, max: number | null) => v == null ? null
  : typeof v === "number" && Number.isInteger(v) && v >= 0 && max !== null && v <= max ? v : fail();
const member = <T extends string>(v: unknown, values: readonly T[]): T => values.includes(v as T) ? v as T : fail();
export const isAccounting = (v: unknown): v is Accounting => accountings.includes(v as Accounting);

const diagnosticFields = ["stage", "origin", "category", "severity", "code"] as const;
const fields = ["model", "workspace_id", "key_id", "source_id", "execution", "accounting", ...diagnosticFields] as const;
function decimalMs(v: string | null) {
  return v !== null && /^[1-9]\d{0,14}$/.test(v) && validTimestamp(Number(v)) ? Number(v) : null;
}

export function parseOwnerUsageView(query: string): OwnerUsageView | null {
  const q = new URLSearchParams(query);
  const allow = new Set<string>([...fields, "tab", "hours", "from_ms", "to_ms"]);
  if (query.length > 1024 || [...q].some(([k]) => !allow.has(k) || q.getAll(k).length !== 1)) return null;
  const tab = q.get("tab"), hours = q.get("hours");
  if (tab !== null && tab !== "errors" && tab !== "requests") return null;
  const [model, workspace, key, source, execution, accounting, stage, origin, category, severity, code] = fields.map(k => q.get(k) ?? undefined);
  if ((model !== undefined && !isHostedModelId(model)) || [workspace, key, source].some(v => v !== undefined && !hexId(v))
    || (execution !== undefined && !isExecution(execution)) || (accounting !== undefined && !isAccounting(accounting))
    || (code !== undefined && !diagnosticCode.test(code))
    || (Object.keys(diagnosticChoices) as (keyof typeof diagnosticChoices)[]).some(field => {
      const value = q.get(field);
      return value !== null && !Object.hasOwn(diagnosticChoices[field], value);
    })) return null;
  let window: OwnerUsageView["window"];
  if (q.has("from_ms") || q.has("to_ms")) {
    const from = decimalMs(q.get("from_ms")), to = decimalMs(q.get("to_ms"));
    if (hours !== null || from === null || to === null || from >= to) return null;
    window = { from, to };
  } else {
    const number = hours === null ? 168 : /^(0|[1-9]\d{1,2})$/.test(hours) ? Number(hours) : -1;
    if (number !== 0 && !isHours(number)) return null;
    window = { hours: number };
  }
  return { errors: tab === "errors", window, model, workspace, key, source, stage, origin, category, severity, code,
    execution: isExecution(execution) ? execution : undefined, accounting: isAccounting(accounting) ? accounting : undefined };
}

function params(view: OwnerUsageView, window = view.window) {
  const p = new URLSearchParams("hours" in window ? { hours: String(window.hours) }
    : { from_ms: String(window.from), to_ms: String(window.to) });
  const values = [view.model, view.workspace, view.key, view.source, view.execution, view.accounting,
    ...diagnosticFields.map(field => view[field])];
  fields.forEach((name, i) => { const value = values[i]; if (value !== undefined) p.set(name, value); });
  return p;
}

export function ownerUsageHref(view: OwnerUsageView, requestId?: string) {
  const p = params(view);
  // Preserve existing links to the issues filter, including sign-in returns.
  if (view.errors) p.set("tab", "errors");
  return (requestId ? ownerRequestPrefix + requestId : ownerUsagePath) + "?" + p;
}

export function ownerRequestPath(path: string) {
  const candidate = path.startsWith(ownerRequestPrefix) ? path.slice(ownerRequestPrefix.length) : null;
  return hexId(candidate) ? candidate : null;
}

function issues(v: unknown, execution: string, accounting: Accounting) {
  if (!Array.isArray(v) || v.length > issueCodes.length) return fail();
  const parsed = v.map(code => member(code, issueCodes));
  if (new Set(parsed).size !== parsed.length
    || parsed.includes("execution") !== ["failed", "incomplete", "uncertain"].includes(execution)
    || parsed.includes("settlement") !== (execution === "completed" && ["held", "pending"].includes(accounting))) return fail();
  return parsed;
}

function row(v: unknown) {
  if (!record(v) || !isExecution(v.execution) || !isAccounting(v.accounting) || !isHostedModelId(v.model)) return fail();
  const posted = v.posted_micro_usd === null ? null : amount(v.posted_micro_usd);
  const hold = v.hold_micro_usd == null ? null : amount(v.hold_micro_usd);
  if (hold !== null && posted !== null && posted > hold) return fail();
  if ((posted === null) !== ["held", "pending"].includes(v.accounting) || (v.accounting === "released" && posted !== 0n)) return fail();
  const request = id(v.request_id);
  const source = optionalId(v.source_id), sourceLabel = v.source_name == null ? null : sourceName(v.source_name);
  if (source === null && sourceLabel !== null) return fail();
  const elapsed = duration(v.elapsed_ms, v.execution === "completed" ? 90000 : null);
  return { id: request, at: timestamp(v.started_at_ms), model: v.model, execution: v.execution,
    accounting: v.accounting, issues: issues(v.issues, v.execution, v.accounting), posted, hold,
    diagnostic: v.diagnostic == null ? null : readOwnerDiagnostic(v.diagnostic, request),
    workspace: id(v.workspace_id), key: id(v.key_id), keyName: keyName(v.key_name), source, sourceName: sourceLabel,
    tokens: v.total_tokens == null ? null : parseRequestTokenTotal(v.total_tokens) ?? fail(),
    elapsed, firstToken: duration(v.first_token_ms, elapsed), generation: readGenerationSpeed(v.generation_tokens_per_second, elapsed, fail) };
}

function usageTotals(value: unknown) {
  if (value == null) return null;
  if (!record(value)) return fail();
  const count = (n: unknown) => parseUnsignedDecimal(n, 19) ?? fail();
  const totals = readUsageMetrics(value, count, n => parseUnsignedDecimal(n, 39) ?? fail(), fail);
  const completed = count(value.completed), finished = count(value.finished);
  if (completed > finished || finished > totals.requests) return fail();
  return { ...totals, outcome: { completed, finished } };
}

function usageChoices(value: unknown) {
  if (value == null) return null;
  if (!record(value) || !isSortedHostedModelIds(value.models, 256) || !Array.isArray(value.sources) || value.sources.length > 256) return fail();
  const sources = value.sources.map(source => record(source) ? { id: id(source.id), name: sourceName(source.name) } : fail());
  if (new Set(sources.map(source => source.id)).size !== sources.length) return fail();
  return { models: value.models, sources };
}

export function parseOwnerUsagePage(v: Record<string, unknown>, view: OwnerUsageView, window = view.window, before?: string) {
  const from = timestamp(v.from_ms), to = timestamp(v.to_ms), asOf = timestamp(v.as_of_ms);
  if (v.version !== 1 || v.errors !== view.errors || from >= to || to > asOf
    || ("hours" in window ? to !== asOf || (window.hours !== 0 && to - from !== window.hours * 3600000)
      : from !== window.from || to !== window.to)
    || !Array.isArray(v.items) || v.items.length > ownerUsageBatchSize) return fail();
  const items = v.items.map(row), next = optionalId(v.next_before);
  const totals = usageTotals(v.totals), choices = usageChoices(v.choices);
  if ((next !== null && (items.length !== ownerUsageBatchSize || next !== items.at(-1)?.id))
    || (before === undefined && totals && (next === null ? totals.requests !== BigInt(items.length) : totals.requests <= BigInt(items.length)))
    || new Set(items.map(i => i.id)).size !== items.length
    || items.some((i, n) => i.at < from || i.at >= to || i.id === before || (n > 0 && i.at > items[n - 1]!.at)
      || (view.model !== undefined && i.model !== view.model) || (view.workspace !== undefined && i.workspace !== view.workspace)
      || (view.key !== undefined && i.key !== view.key) || (view.source !== undefined && i.source !== view.source)
      || (view.execution !== undefined && i.execution !== view.execution)
      || (view.accounting !== undefined && i.accounting !== view.accounting) || (view.errors && !i.issues.length)
      || diagnosticFields.some(field => view[field] !== undefined && i.diagnostic?.[field] !== view[field]))) return fail();
  return { items, next, from, to, asOf, totals, choices };
}

function readAttempt(v: unknown) {
  if (v === null) return null;
  if (!record(v)) return fail();
  const source = optionalId(v.source_id);
  const revision = v.purchase_revision === null ? null : amount(v.purchase_revision);
  const value = v.valued_micro_usd === null ? null : parseUnsignedDecimal(v.valued_micro_usd, 40) ?? fail();
  const terminal = v.terminal === null ? null : member(v.terminal, ["completed", "incomplete", "failed"] as const);
  if ((revision === null) !== (source === null) || revision === 0n || (value !== null && source === null)) return fail();
  let backup: { revision: bigint; observations: string[] } | undefined;
  if (v.backup !== undefined) {
    if (!source || !record(v.backup) || !Array.isArray(v.backup.observations)
      || v.backup.observations.length < 1 || v.backup.observations.length > 128) return fail();
    const policyRevision = amount(v.backup.policy_revision), observations = v.backup.observations.map(id);
    if (policyRevision === 0n || new Set(observations).size !== observations.length) return fail();
    backup = { revision: policyRevision, observations };
  }
  return { id: id(v.id), source, revision, value, terminal, backup };
}

function readDetailDiagnostics(v: Record<string, unknown>, target: string, attempt: string | undefined) {
  try {
    const events = v.diagnostics === undefined ? [] : Array.isArray(v.diagnostics) && v.diagnostics.length <= 32
      ? v.diagnostics.map(e => readOwnerDiagnostic(e, target)) : fail();
    if ((v.diagnostic_coverage !== undefined && v.diagnostic_coverage !== (events.length ? "partial" : "unavailable"))
      || new Set(events.map(e => e.id)).size !== events.length
      || new Set(events.map(e => e.code)).size !== events.length
      || events.some((e, i) => (e.attempt !== null && e.attempt !== attempt)
        || (i > 0 && e.seq <= events[i - 1]!.seq))) return [];
    return events;
  } catch {
    return []; // An invalid observation must not hide the receipt or timeline.
  }
}

function readCacheWrite(v: unknown, input: bigint | null, cached: bigint | null) {
  if (!record(v) || !record(v.cache_write_usage)) return null;
  const usage = v.cache_write_usage;
  if (input === null || usage.input_tokens !== String(input)
    || usage.cached_tokens !== (cached === null ? null : String(cached))
    || typeof usage.write_tokens !== "string" || !/^[1-9][0-9]{0,18}$/.test(usage.write_tokens)) return null;
  const written = BigInt(usage.write_tokens);
  return written <= input - (cached ?? 0n) ? written : null;
}

export function parseOwnerRequest(v: Record<string, unknown>, target: string) {
  if (v.version !== 1 || !isTextProtocol(v.protocol) || typeof v.streaming !== "boolean" || !Array.isArray(v.timeline)
    || v.timeline.length > eventKinds.length) return fail();
  const receipt = readUsageReceipt(v.receipt), attempt = readAttempt(v.attempt);
  const attention: Issue[] = issues(v.issues, receipt.status, receipt.accounting);
  const timeline = v.timeline.map(e => {
    if (!record(e)) return fail();
    return { event: member(e.event, eventKinds), at: timestamp(e.at_ms) };
  });
  const events = new Map(timeline.map(e => [e.event, e.at]));
  if (receipt.id !== target || events.size !== timeline.length || events.get("reserved") !== receipt.atMs
    || events.has("dispatch_permitted") !== !!attempt || events.has("terminal_observed") !== !!attempt?.terminal
    || (events.has("terminal_applied") && !events.has("terminal_observed")) || events.has("hold_closed") !== (receipt.charge !== null)
    || events.has("credit_posted") !== !!receipt.credit
    || (attention.includes("credit_pending") && (receipt.basis !== "provider_partial" || !!receipt.credit || !events.has("late_usage")))
    || timeline.some((event, i) => i > 0 && event.at < timeline[i - 1]!.at)) return fail();
  const diagnostics = readDetailDiagnostics(v, target, attempt?.id);
  const coverage = diagnostics.length ? "partial" : "unavailable";
  return { receipt, attempt, attention, timeline, diagnostics, coverage, asOf: timestamp(v.as_of_ms),
    workspace: id(v.workspace_id), protocol: v.protocol, streaming: v.streaming, keyName: keyName(v.key_name),
    firstToken: duration(v.first_token_ms, receipt.elapsed), cacheWrite: readCacheWrite(v.receipt, receipt.input, receipt.cached) };
}

export async function readOwnerUsagePage(view: OwnerUsageView, window: OwnerUsageView["window"], before: string | undefined, signal: AbortSignal) {
  const q = params(view, window);
  if (before) q.set("before", before);
  const route = view.errors ? "errors" : "requests";
  return parseOwnerUsagePage(await control(`admin/usage/${route}?` + q, { signal }), view, window, before);
}

export async function readOwnerRequest(target: string, signal: AbortSignal) {
  return parseOwnerRequest(await control(`admin/usage/requests/${target}`, { signal }), target);
}

export function downloadOwnerUsage(view: OwnerUsageView, window: Bounds, signal: AbortSignal) {
  const q = params(view, window);
  if (view.errors) q.set("issues", "true");
  return downloadReport(`admin/usage/export?${q}`, "json", signal);
}
