import { ControlError } from "../api/control";
import { parseOwnerUsageOverview, type OwnerOverviewFilter } from "../api/ownerOverview";
import { ownerUsageBatchSize, parseOwnerRequest, parseOwnerUsagePage, type OwnerUsageView } from "../api/ownerUsage";
import { activityFields } from "../api/usageMetrics";
import type { OwnerReportReads } from "../features/owner/OwnerReports";
import { generationSpeed, tokenTotal } from "../features/usage/model";
import { previewKeys } from "./fixtures";
import { previewUsageMetrics } from "./overviewMetrics";
import { previewSnapshot } from "./snapshot";

const hour = 3_600_000, asOf = Date.parse(previewSnapshot.asOf);
const uuid = (n: number) => `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
const decimal = (n: number | bigint | null) => n === null ? null : String(n);
const workspace = uuid(500);
const diagnosticFields = ["stage", "origin", "category", "severity", "code"] as const;

const samples = previewSnapshot.requests.map((record, i) => {
  const n = i + 1, requestId = uuid(n), at = Date.parse(record.startedAt), attemptId = uuid(100 + n);
  const family = previewKeys.findIndex(key => key.identity.id === record.key.id);
  const key = uuid(510 + family), source = uuid(520 + family);
  const execution = record.execution === "running" ? "dispatched" : record.execution;
  const accounting = record.accounting === "posted" ? "settled" : record.accounting;
  const charge = record.billing.postedMicroUsd, hold = record.billing.reservedMicroUsd || (charge ?? 0n);
  const { input, output, cacheRead, cacheWrite } = record.tokens;
  const tokens = tokenTotal(record.tokens);
  const elapsed = execution === "completed" ? record.timing.totalMs : null;
  const firstToken = elapsed === null ? null : record.timing.firstTokenMs;
  const failed = execution === "failed";
  const quality = tokens === null ? "unknown" : failed ? "partial" : "final";
  const issues = failed ? ["execution", "usage_evidence"] : accounting === "pending" ? ["settlement"] : [];
  const diagnostic = failed ? {
    diagnostic_version: 1, event_id: uuid(200 + n), request_id: requestId, correlation_id: requestId,
    attempt_id: attemptId, component: "hosted_executor", stage: "upstream_read", category: "transport",
    origin: null, severity: "error", code: "upstream_transport_body", summary_key: "diagnostics.readInterrupted",
    cause_status: "unknown", sequence: "1", evidence: { http_status: null }, occurred_at_ms: at + 20,
    observed_at_ms: at + 20, expires_at_ms: asOf + hour,
  } : null;
  const row = { request_id: requestId, started_at_ms: at, model: record.model.id, execution, accounting, issues,
    posted_micro_usd: decimal(charge), workspace_id: workspace, key_id: key, key_name: record.key.name, source_id: source, diagnostic,
    total_tokens: decimal(tokens), elapsed_ms: elapsed, first_token_ms: firstToken };
  const detail = {
    version: 1, as_of_ms: asOf, workspace_id: workspace, protocol: ["responses", "messages", "gemini"][family],
    streaming: true, issues, key_name: row.key_name, first_token_ms: firstToken,
    receipt: {
      ...row, currency: "USD", precision: 6, started_at_s: Math.floor(at / 1000), tariff_revision: "1",
      basis: charge === null ? null : failed ? "provider_partial" : "provider_final", credit: null,
      charge_micro_usd: decimal(charge), hold_micro_usd: decimal(hold), wallet_receipt_id: charge === null ? null : uuid(300 + n),
      input_tokens: decimal(input), output_tokens: decimal(output), cached_tokens: decimal(cacheRead),
      total_tokens: decimal(tokens), usage_quality: quality,
      generation_tokens_per_second: elapsed === null ? null : generationSpeed(record),
      ...(cacheWrite && { cache_write_usage: { input_tokens: decimal(input), cached_tokens: decimal(cacheRead), write_tokens: decimal(cacheWrite) } }),
    },
    attempt: { id: attemptId, source_id: source, purchase_revision: "1",
      valued_micro_usd: decimal(charge === null ? null : charge / 2n),
      terminal: execution === "dispatched" ? null : execution },
    timeline: [
      { event: "reserved", at_ms: at }, { event: "dispatch_permitted", at_ms: at + 10 },
      ...(execution === "dispatched" ? [] : [{ event: "terminal_observed", at_ms: at + 20 }]),
      ...(charge === null ? [] : [{ event: "hold_closed", at_ms: at + 30 }]),
    ],
    diagnostics: diagnostic ? [diagnostic] : [], diagnostic_coverage: diagnostic ? "partial" : "unavailable",
  };
  return { row, detail, record };
});

const models = [...new Set(samples.map(({ row }) => row.model))].sort();

function metrics(rows: typeof samples) {
  const m = previewUsageMetrics(rows.map(({ record }) => record));
  return {
    requests: String(m.requests), token_samples: String(m.samples), partial_tokens: String(m.partial),
    unsettled: String(m.unsettled), total_tokens: decimal(m.tokens), spend_micro_usd: String(m.spend),
    activity: Object.fromEntries(activityFields.map(field => [field, decimal(m.activity[field])])),
  };
}

export function ownerOverviewFixture({ hours, model }: OwnerOverviewFilter) {
  const from = hours ? asOf - hours * hour : samples.at(-1)!.row.started_at_ms;
  const span = asOf - from, step = hours === 24 ? hour : hours ? 24 * hour : Math.ceil(span / 30);
  const rows = samples.filter(({ row }) => row.started_at_ms >= from && (!model || row.model === model));
  return {
    hours, model: model ?? null, currency: "USD", precision: 6,
    as_of_ms: asOf, from_ms: from, step_ms: step, models, more_models: false, totals: metrics(rows),
    buckets: Array.from({ length: Math.ceil(span / step) }, (_, i) => metrics(rows.filter(({ row }) =>
      row.started_at_ms >= from + i * step && row.started_at_ms < from + (i + 1) * step))),
  };
}

export function ownerUsageFixture(view: OwnerUsageView, window: OwnerUsageView["window"], before?: string) {
  const { from, to } = "hours" in window ? { from: asOf - window.hours * hour, to: asOf } : window;
  if (to > asOf) throw new ControlError(400, "invalid_filter");
  const rows = samples.map(({ row }) => row).filter(row =>
    row.started_at_ms >= from && row.started_at_ms < to && (!view.errors || row.issues.length > 0)
    && (!view.model || view.model === row.model) && (!view.workspace || view.workspace === row.workspace_id)
    && (!view.key || view.key === row.key_id) && (!view.source || view.source === row.source_id)
    && (!view.execution || view.execution === row.execution) && (!view.accounting || view.accounting === row.accounting)
    && diagnosticFields.every(field => !view[field] || view[field] === row.diagnostic?.[field]));
  const cursor = before === undefined ? -1 : rows.findIndex(row => row.request_id === before);
  if (before && cursor === -1) throw new ControlError(400, "cursor_unavailable");
  const items = rows.slice(cursor + 1, cursor + 1 + ownerUsageBatchSize);
  return { version: 1, from_ms: from, to_ms: to, as_of_ms: asOf, errors: view.errors, items,
    next_before: cursor + 1 + items.length < rows.length ? items.at(-1)!.request_id : null };
}

export function ownerRequestFixture(target: string) {
  const detail = samples.find(sample => sample.row.request_id === target)?.detail;
  if (!detail) throw new ControlError(404, "not_found");
  return detail;
}

export const previewOwnerReports: OwnerReportReads = {
  async overview(filter, signal) {
    signal.throwIfAborted();
    return parseOwnerUsageOverview(ownerOverviewFixture(filter), filter);
  },
  async usage(view, window, before, signal) {
    signal.throwIfAborted();
    return parseOwnerUsagePage(ownerUsageFixture(view, window, before), view, window, before);
  },
  async request(target, signal) {
    signal.throwIfAborted();
    return parseOwnerRequest(ownerRequestFixture(target), target);
  },
};
