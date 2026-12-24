import { parseSupplierTerms, sameSupplierTerms, type Rule } from "../models/catalog";
import { control, controlResponse, isNonNilUuid, record } from "../control";
import { parseUnsignedDecimal } from "../wireDecimal";

export const validMonth = (value: string) => /^(?:20\d{2}|2[1-9]\d{2}|[3-9]\d{3})-(?:0[1-9]|1[0-2])$/.test(value);
const invalid = (): never => { throw new Error("Invalid economics response"); };
const amount = (value: unknown) => parseUnsignedDecimal(value, 48) ?? invalid();
const signed = (value: unknown) => typeof value === "string" && value.startsWith("-")
  ? -amount(value.slice(1)) : amount(value);

function readRow(value: unknown, month: string) {
  if (!record(value)) return invalid();
  const { kind, key, label } = value;
  if (kind !== "source" && kind !== "model" && kind !== "day"
    || label !== null && typeof label !== "string"
    || kind === "source" && key !== null && !isNonNilUuid(key)
    || kind !== "source" && (typeof key !== "string" || !key)
    || kind === "day" && (typeof key !== "string" || key.length !== 10 || !key.startsWith(month + "-")
      || !/-(0[1-9]|[12]\d|3[01])$/.test(key) || new Date(key).toISOString().slice(0, 10) !== key))
    return invalid();
  const purchase = amount(value.purchase), probes = amount(value.probes), failed = amount(value.failed);
  if (probes + failed > purchase) return invalid();
  return { kind, key: typeof key === "string" ? key : "", label, revenue: signed(value.revenue), purchase, probes, failed,
    missing: amount(value.missing) };
}

export async function readOwnerEconomics(month: string, signal: AbortSignal) {
  if (!validMonth(month)) return invalid();
  return parseEconomics(await control(`admin/overview/economics?month=${month}`, { signal }), month);
}

export function parseEconomics(data: Record<string, unknown>, month: string) {
  if (!validMonth(month) || data.month !== month || data.currency !== "USD" || data.precision !== 6 || typeof data.unpriced !== "boolean"
    || !Array.isArray(data.accounts) || !Array.isArray(data.breakdown) || !Array.isArray(data.expenses))
    return invalid();
  const debits = amount(data.debits), credits = amount(data.credits), purchase = amount(data.purchase);
  const subscriptions = amount(data.subscriptions), outstanding = amount(data.outstanding), margin = debits - credits - purchase - subscriptions;
  const accounts = data.accounts.map((v: unknown) => {
    if (!record(v) || !isNonNilUuid(v.id) || typeof v.label !== "string"
      || v.cost !== null && (typeof v.cost !== "number" || !Number.isSafeInteger(v.cost) || v.cost < 0)) return invalid();
    return { id: v.id, label: v.label, cost: v.cost };
  });
  const expenses = data.expenses.map((v: unknown) => {
    if (!record(v) || v.account_id !== null && !isNonNilUuid(v.account_id)) return invalid();
    return { account: v.account_id, amount: amount(v.amount), entries: amount(v.entries) };
  });
  const rows = data.breakdown.map(row => readRow(row, month));
  if (new Set(accounts.map(a => a.id)).size !== accounts.length || new Set(expenses.map(e => e.account)).size !== expenses.length
    || new Set(rows.map(r => `${r.kind}:${r.key}`)).size !== rows.length
    || data.accounted_margin !== String(margin) || expenses.reduce((n, row) => n + row.amount, 0n) !== subscriptions
    || expenses.reduce((n, row) => n + row.entries, 0n) !== amount(data.subscription_entries)) return invalid();
  for (const kind of ["day", "source", "model"]) {
    const group = rows.filter(row => row.kind === kind);
    if (group.reduce((n, r) => n + r.revenue, 0n) !== debits - credits
      || group.reduce((n, r) => n + r.purchase, 0n) !== purchase) return invalid();
  }
  return { debits, credits, purchase, subscriptions, outstanding, margin, accounts, expenses, rows, unpriced: data.unpriced };
}

export type Economics = ReturnType<typeof parseEconomics>;

export type ExpenseOperation = { id: string; month: string; account: string | null; amount: number };
const pendingKey = "relay:owner:subscription-expense";

export function pendingExpense(): ExpenseOperation | undefined {
  try {
    const op: unknown = JSON.parse(sessionStorage.getItem(pendingKey) ?? "null");
    if (record(op) && isNonNilUuid(op.id) && typeof op.month === "string" && validMonth(op.month)
      && (op.account === null || isNonNilUuid(op.account)) && typeof op.amount === "number"
      && Number.isSafeInteger(op.amount) && op.amount > 0 && op.amount <= 1_000_000_000_000)
      return { id: op.id, month: op.month, account: op.account, amount: op.amount };
  } catch { /* In-memory retry is still available when tab storage is blocked. */ }
}

export function rememberExpense(op: ExpenseOperation, pending: boolean) {
  try {
    if (pending) sessionStorage.setItem(pendingKey, JSON.stringify(op));
    else if (pendingExpense()?.id === op.id) sessionStorage.removeItem(pendingKey);
  } catch { /* Keep the open form retryable. */ }
}

export async function recordSubscriptionExpense(csrf: string, operation_id: string, month: string, microUsd: number, account: string | null) {
  await controlResponse("admin/overview/economics", {
    method: "POST", headers: { "X-Relay-CSRF": csrf, "Content-Type": "application/json" },
    body: JSON.stringify({ operation_id, month, account_id: account, amount_micro_usd: String(microUsd) }),
  });
}

export async function readTariffImpact(rule: Rule, signal: AbortSignal) {
  const data = await control(`admin/overview/economics/impact/${rule.id}`, { signal });
  const terms = rule.supplier_price?.terms;
  if (data.item !== rule.id || data.revision !== rule.revision || !terms || !sameSupplierTerms(terms, parseSupplierTerms(data.terms))
    || [data.count, data.available, data.excluded].some(n => typeof n !== "number" || !Number.isSafeInteger(n) || n < 0))
    return invalid();
  return { count: Number(data.count), available: Number(data.available), excluded: Number(data.excluded),
    previous: amount(data.previous), proposed: amount(data.proposed), purchase: amount(data.purchase) };
}
