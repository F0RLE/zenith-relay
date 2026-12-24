import { isHostedModelId, isSortedHostedModelIds } from "@shared/hosted/hostedModels";
import { control, isUnixMillis, record } from "../control";
import { readUsageMetrics, usageBucketsMatchTotals } from "../usage/usageMetrics";
import { isHours, type Hours } from "../usage/usageReport";
import { parseUnsignedDecimal } from "../wireDecimal";

export type OwnerHours = Hours | 0;
export type OwnerOverviewFilter = { hours: OwnerHours; model?: string };
const hourMs = 3600000;
const maxModels = 256;
const fail = (): never => { throw new Error("Invalid owner usage overview"); };
const timestamp = (v: unknown) => isUnixMillis(v) ? v : fail();
const integer = (v: unknown, digits = 19) => parseUnsignedDecimal(v, digits) ?? fail();

const metrics = (v: unknown) => readUsageMetrics(v, integer, value => integer(value, 39), fail);

function financialBucket(value: unknown) {
  if (value === null) return null;
  if (!record(value)) return fail();
  const amount = (v: unknown) => parseUnsignedDecimal(v, 48) ?? fail();
  const { revenue: raw, expense } = value;
  if (raw === "-0") return fail();
  const revenue = typeof raw === "string" && raw.startsWith("-") ? -amount(raw.slice(1)) : amount(raw);
  const cost = expense === null ? null : amount(expense);
  return { revenue, expense: cost, profit: cost === null ? null : revenue - cost };
}

function finances(values: unknown, count: number, filtered: boolean) {
  if (!Array.isArray(values) || values.length !== count) return fail();
  const rows = values.map(financialBucket);
  const pending = rows.some(row => row?.expense === null);
  const profit = pending || !rows.some(Boolean) ? null : rows.reduce((sum, row) => sum + (row?.profit ?? 0n), 0n);
  return { rows, profit, pending, filtered };
}

export type OverviewFinance = ReturnType<typeof finances>;

export function parseOwnerUsageOverview(v: Record<string, unknown>, { hours, model }: OwnerOverviewFilter) {
  if ((hours !== 0 && !isHours(hours)) || v.hours !== hours || v.model !== (model ?? null)
    || v.currency !== "USD" || v.precision !== 6 || typeof v.more_models !== "boolean") return fail();
  const from = timestamp(v.from_ms), to = timestamp(v.as_of_ms), span = to - from;
  const step = hours === 0 ? Math.ceil(span / 30) : hours === 24 ? hourMs : 24 * hourMs;
  if (span <= 0 || (hours !== 0 && span !== hours * hourMs) || v.step_ms !== step
    || !Array.isArray(v.buckets) || v.buckets.length !== Math.ceil(span / step)
    || !isSortedHostedModelIds(v.models, maxModels) || (v.more_models && v.models.length !== maxModels)) return fail();
  const totals = metrics(v.totals);
  const buckets = v.buckets.map((b, i) => ({
    ...metrics(b), from: from + i * step, to: Math.min(from + (i + 1) * step, to),
  }));
  if (!usageBucketsMatchTotals(buckets, totals)) return fail();
  return { from, to, totals, buckets, models: v.models, moreModels: v.more_models,
    finance: finances(v.finance, buckets.length, model !== undefined) };
}

export async function readOwnerUsageOverview(filter: OwnerOverviewFilter, signal: AbortSignal) {
  if (filter.model !== undefined && !isHostedModelId(filter.model)) return fail();
  const search = new URLSearchParams({ hours: String(filter.hours), ...(filter.model ? { model: filter.model } : {}) });
  return parseOwnerUsageOverview(await control("admin/overview/usage?" + search, { signal }), filter);
}
