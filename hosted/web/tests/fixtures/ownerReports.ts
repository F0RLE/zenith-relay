import { ControlError } from "@/api/control";
import type { OwnerOverviewFilter } from "@/api/owner/ownerOverview";
import { ownerUsageBatchSize, type OwnerUsageView } from "@/api/owner/ownerUsage";
import { activityFields } from "@/api/usage/usageMetrics";
import { knownTokenTotal, tokensPerSecond } from "@shared/usage/usageMath";
import { requestFixtures } from "./requests";
import { usageMetricsFixture } from "./overviewMetrics";

const hour = 3_600_000, asOf = Date.parse("2026-10-20T14:32:00Z");
const uuid = (n: number) => `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
const decimal = (n: number | bigint | null) => n === null ? null : String(n);
const workspace = uuid(500);
const diagnosticFields = ["stage", "origin", "category", "severity", "code"] as const;
// Past requests keep their source after it leaves the pool.
const sources = [
  { name: "Code account", models: ["demo-gpt"] },
  { name: "Text account", models: ["demo-gpt"] },
  { name: "Primary API", models: ["demo-gpt", "demo-claude", "demo-gemini"] },
  { name: "Backup API", models: ["demo-gemini"] },
].map((source, i) => ({ ...source, id: uuid(520 + i) }));

const samples = requestFixtures.map((record, i) => {
  const n = i + 1, requestId = uuid(n), at = Date.parse(record.startedAt), attemptId = uuid(100 + n);
  const { family } = record;
  const key = uuid(510 + family);
  const eligible = sources.filter(source => source.models.includes(record.model));
  const source = eligible[i % eligible.length]!;
  const execution = record.execution === "running" ? "dispatched" : record.execution;
  const accounting = record.accounting === "posted" ? "settled" : record.accounting;
  const charge = record.billing.postedMicroUsd, hold = record.billing.reservedMicroUsd || (charge ?? 0n);
  const { input, output, cacheRead, cacheWrite } = record.tokens;
  const tokens = knownTokenTotal(input, output);
  const elapsed = execution === "completed" ? record.timing.totalMs : null;
  const firstToken = elapsed === null ? null : record.timing.firstTokenMs;
  const generation = elapsed === null ? null : tokensPerSecond(output, record.timing.generationMs);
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
  const row = { request_id: requestId, started_at_ms: at, model: record.model, execution, accounting, issues,
    hold_micro_usd: decimal(hold), posted_micro_usd: decimal(charge), workspace_id: workspace, key_id: key, key_name: record.keyName,
    source_id: source.id, source_name: source.name, diagnostic, total_tokens: decimal(tokens),
    elapsed_ms: elapsed, first_token_ms: firstToken, generation_tokens_per_second: generation };
  const detail = {
    version: 1, as_of_ms: asOf, workspace_id: workspace, protocol: ["responses", "messages", "gemini"][family],
    streaming: true, issues, key_name: row.key_name, first_token_ms: firstToken,
    receipt: {
      ...row, currency: "USD", precision: 6, started_at_s: Math.floor(at / 1000), tariff_revision: "1",
      basis: charge === null ? null : failed ? "provider_partial" : "provider_final", credit: null,
      charge_micro_usd: decimal(charge), hold_micro_usd: decimal(hold), wallet_receipt_id: charge === null ? null : uuid(300 + n),
      input_tokens: decimal(input), output_tokens: decimal(output), cached_tokens: decimal(cacheRead),
      total_tokens: decimal(tokens), usage_quality: quality,
      ...(cacheWrite && { cache_write_usage: { input_tokens: decimal(input), cached_tokens: decimal(cacheRead), write_tokens: decimal(cacheWrite) } }),
    },
    attempt: { id: attemptId, source_id: source.id, purchase_revision: "1",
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
  const m = usageMetricsFixture(rows.map(({ record }) => record));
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
  const buckets = Array.from({ length: Math.ceil(span / step) }, (_, i) => metrics(rows.filter(({ row }) =>
    row.started_at_ms >= from + i * step && row.started_at_ms < from + (i + 1) * step)));
  const finance: ({ revenue: string; expense: string | null } | null)[] = buckets.map(b => b.requests === "0" ? null : ({
    revenue: b.spend_micro_usd, expense: String(BigInt(b.spend_micro_usd) / 2n),
  }));
  return {
    hours, model: model ?? null, currency: "USD", precision: 6,
    as_of_ms: asOf, from_ms: from, step_ms: step, models, more_models: false, totals: metrics(rows),
    buckets, finance,
  };
}

function matching(view: OwnerUsageView, window: OwnerUsageView["window"]) {
  const { from, to } = "hours" in window
    ? { from: window.hours ? asOf - window.hours * hour : samples.at(-1)!.row.started_at_ms, to: asOf } : window;
  if (to > asOf) throw new ControlError(400, "invalid_filter");
  const rows = samples.filter(({ row }) =>
    row.started_at_ms >= from && row.started_at_ms < to && (!view.errors || row.issues.length > 0)
    && (!view.model || view.model === row.model) && (!view.workspace || view.workspace === row.workspace_id)
    && (!view.key || view.key === row.key_id) && (!view.source || view.source === row.source_id)
    && (!view.execution || view.execution === row.execution) && (!view.accounting || view.accounting === row.accounting)
    && diagnosticFields.every(field => !view[field] || view[field] === row.diagnostic?.[field]));
  return { from, to, rows };
}

export function ownerUsageFixture(view: OwnerUsageView, window: OwnerUsageView["window"], before?: string) {
  const { from, to, rows } = matching(view, window);
  const cursor = before === undefined ? -1 : rows.findIndex(({ row }) => row.request_id === before);
  if (before && cursor === -1) throw new ControlError(400, "cursor_unavailable");
  const items = rows.slice(cursor + 1, cursor + 1 + ownerUsageBatchSize).map(({ row }) => row);
  const totals = before ? null : { ...metrics(rows),
    completed: String(rows.filter(({ row }) => row.execution === "completed").length),
    finished: String(rows.filter(({ row }) => row.execution !== "dispatched" && row.execution !== "reserved").length) };
  return { version: 1, from_ms: from, to_ms: to, as_of_ms: asOf, errors: view.errors, items,
    next_before: cursor + 1 + items.length < rows.length ? items.at(-1)!.request_id : null,
    totals, choices: before ? null : { models, sources: sources.map(({ id, name }) => ({ id, name })) } };
}

export function ownerRequestFixture(target: string) {
  const detail = samples.find(sample => sample.row.request_id === target)?.detail;
  if (!detail) throw new ControlError(404, "not_found");
  return detail;
}

export function ownerEconomicsFixture(month: string) {
    const current = new Date().toISOString();
    const count = month === current.slice(0, 7) ? Number(current.slice(8, 10)) : 28;
    const days = Array.from({ length: count }, (_, index) => 18 + (index * 23 + 7) % 37);
    const total = days.reduce((sum, n) => sum + n, 0);
    const row = (kind: string, key: string, n: number, label: string | null = null) => ({
      kind, key, label, revenue: String(n * 1_000_000), purchase: String(n * 600_000),
      probes: String(n * 200), failed: String(n * 500), missing: "0",
    });
    const part = Math.floor(total * 0.65);
    return { month, currency: "USD", precision: 6, unpriced: false, outstanding: "0",
      debits: String(total * 1_000_000), credits: "0", purchase: String(total * 600_000),
      subscriptions: "20000000", subscription_entries: "1", accounted_margin: String(total * 400_000 - 20_000_000),
      accounts: [{ id: uuid(3), label: sources[0]!.name, cost: 20_000_000 }],
      expenses: [{ account_id: uuid(3), amount: "20000000", entries: "1" }],
      breakdown: [...days.map((n, i) => row("day", `${month}-${String(i + 1).padStart(2, "0")}`, n)),
        row("source", "a1be251f-10f3-4903-b4de-048a19abf92e", part, "API · East"),
        row("source", "b3bc6f88-3053-456f-80cb-c44f633b240d", total - part, "API · West"),
        row("model", "text-large", part), row("model", "text-small", total - part)] };
}
