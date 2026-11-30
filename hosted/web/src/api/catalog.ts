import { isHostedModelId } from "../../../../shared/frontend/hostedModels";
import { control, isUnixSeconds, record, uuidText } from "./control";
import { parseServing, type Serving } from "./connections";
import { postOwnerOperation } from "./ownerSession";
import { isNonnegativeI64 } from "./wireDecimal";
import { canonicalRetailRate } from "../features/models/retailRate";

export const components = ["input", "cached", "output"] as const;
export const textProtocolLabels = { responses: "Responses", messages: "Anthropic Messages", gemini: "Gemini" } as const;
type TextProtocol = keyof typeof textProtocolLabels;
export const isTextProtocol = (v: unknown): v is TextProtocol =>
  typeof v === "string" && Object.hasOwn(textProtocolLabels, v);
export type Prices = Record<typeof components[number], string>;
export type MarkupRule = { mode: "api_default" } | { mode: "model_markup"; percent: string };
export type SaleMode = "fixed" | MarkupRule["mode"];
export type SuspensionReason = "security" | "capacity" | "authorization";
interface SourceMarkup { revision: string; percent: string | null }
interface ReviewedRule extends SourceMarkup { mode: SaleMode; stale: boolean; below_cost: boolean }
export interface RuleFields {
  rates?: Prices;
  purchase_rates?: Prices;
  source_markup?: { expected_revision: string; percent: string | null };
  sale_rule?: MarkupRule;
  suspension_reason?: SuspensionReason;
}
export type RuleAction = "admit" | "save" | "review" | "publish" | "suspend";
export interface Rule {
  id: string; model: string; source_id: string; source: string; proxy: boolean; revision: string;
  admitted: boolean; enabled: boolean; ready: boolean; supply_ready: boolean;
  purchase: Prices | null; draft: Prices | null; effective: Prices | null;
  source_markup: SourceMarkup; sale_rule: ReviewedRule;
  serving: Serving | null;
}
interface CatalogIdentity { model: string; publisher: string | null }
export type ScheduledChange = { effective_at_s: number } & (
  { action: "price"; rates: Prices } | { action: "withdraw"; rates: null });
export interface Listing extends CatalogIdentity {
  rates: Prices; revision: string; protocol: TextProtocol;
  scheduled_change?: ScheduledChange;
  price_publication?: { revision: string; effective_at_s: number };
}
export interface ModelDisplayOrder { revision: string; has_custom_order: boolean; items: CatalogIdentity[] }
const invalid = (): never => { throw new Error("Invalid catalog response"); };
const revision = (v: unknown): v is string => typeof v === "string" && /^(?:0|[1-9]\d{0,18})$/.test(v) && v.trim() === v;
export const publicationRevision = (v: unknown): v is string => v !== "0" && isNonnegativeI64(v);
export const publicationTime = isUnixSeconds;
const orderRevision = (v: unknown): v is string => typeof v === "string" && v.length === 64 && /^[0-9a-f]+$/.test(v);
export function parseCatalogIdentity(v: Record<string, unknown>): CatalogIdentity {
  const { model, publisher } = v;
  if (!isHostedModelId(model) || !(publisher === null || typeof publisher === "string" && publisher !== "other"
    && publisher.trim() === publisher && /^[a-z0-9][a-z0-9_-]{0,63}$/.test(publisher))) return invalid();
  return { model, publisher };
}
export function textRate(v: unknown) {
  const s = canonicalRetailRate(v);
  return s && s.indexOf(".") <= 12 ? s : null;
}
function prices(v: unknown): Prices {
  if (!record(v)) return invalid();
  return { input: textRate(v.input) ?? invalid(), cached: textRate(v.cached) ?? invalid(), output: textRate(v.output) ?? invalid() };
}
export function exactPrices(v: unknown) {
  if (!record(v) || Object.keys(v).length !== components.length) return invalid();
  const parsed = prices(v);
  return components.every(k => v[k] === parsed[k]) ? parsed : invalid();
}
export function parseScheduledChange(v: unknown): ScheduledChange {
  if (!record(v) || !publicationTime(v.effective_at_s)) return invalid();
  const { action, effective_at_s } = v;
  if (action === "price") return { action, effective_at_s, rates: exactPrices(v.rates) };
  if (action === "withdraw" && v.rates === null) return { action, effective_at_s, rates: null };
  return invalid();
}
const validMarkup = (v: Record<string, unknown>): v is Record<string, unknown> & SourceMarkup =>
  revision(v.revision) && (v.percent === null || (typeof v.percent === "string" && textRate(v.percent) === v.percent));
function items<T>(raw: unknown, parse: (v: Record<string, unknown>) => T, key: (t: T) => string) {
  if (!Array.isArray(raw) || raw.length > 128) return invalid();
  const rows = raw.map(v => record(v) ? parse(v) : invalid());
  if (new Set(rows.map(key)).size !== rows.length) return invalid();
  return rows;
}
export function parseListings(raw: unknown): Listing[] {
  return items<Listing>(raw, v => {
    if (!isTextProtocol(v.protocol) || !publicationRevision(v.revision)) return invalid();
    const p = v.price_publication;
    if (p !== undefined && (!record(p) || !publicationRevision(p.revision) || !publicationTime(p.effective_at_s))) return invalid();
    return { ...parseCatalogIdentity(v), protocol: v.protocol, revision: v.revision, rates: prices(v.rates),
      ...(v.scheduled_change !== undefined && { scheduled_change: parseScheduledChange(v.scheduled_change) }),
      ...(p && record(p) && { price_publication: { revision: p.revision as string, effective_at_s: p.effective_at_s as number } }) };
  }, row => row.model);
}

export function parseModelDisplayOrder(raw: Record<string, unknown>): ModelDisplayOrder {
  if (!orderRevision(raw.revision) || typeof raw.has_custom_order !== "boolean") return invalid();
  const rows = items(raw.items, parseCatalogIdentity, row => row.model);
  const groups = new Set<string | null>();
  let previous: string | null | undefined;
  for (const row of rows) {
    if (row.publisher === previous) continue;
    if (groups.has(row.publisher)) return invalid();
    groups.add(row.publisher);
    previous = row.publisher;
  }
  return { revision: raw.revision, has_custom_order: raw.has_custom_order, items: rows };
}
export function parseRules(raw: unknown): Rule[] {
  return items<Rule>(raw, v => {
    const markup = v.source_markup, sale = v.sale_rule;
    if (typeof v.id !== "string" || !uuidText.test(v.id) || !isHostedModelId(v.model) || !revision(v.revision)
      || typeof v.source_id !== "string" || v.source_id.length !== 36 || !uuidText.test(v.source_id)
      || typeof v.source !== "string" || !v.source.trim() || v.source.length > 96 || /\p{Cc}/u.test(v.source)
      || typeof v.proxy !== "boolean" || typeof v.admitted !== "boolean" || typeof v.ready !== "boolean"
      || typeof v.enabled !== "boolean" || typeof v.supply_ready !== "boolean"
      || (v.enabled && !v.admitted && (v.ready || v.purchase !== null))
      || (v.effective !== null && (!v.supply_ready || !v.enabled))
      || !record(markup) || !validMarkup(markup) || (markup.revision === "0" && markup.percent !== null)
      || !record(sale) || !validMarkup(sale) || (sale.mode !== "fixed" && sale.mode !== "api_default" && sale.mode !== "model_markup")
      || typeof sale.stale !== "boolean" || typeof sale.below_cost !== "boolean"
      || (sale.mode === "model_markup") !== (sale.percent !== null)
      || (sale.mode === "fixed" && sale.stale)
      || (sale.mode !== "fixed" && (v.draft === null || sale.revision === "0"))) return invalid();
    const serving = parseServing(v.serving);
    if (v.admitted && serving && !serving.in_pool) return invalid();
    return { id: v.id, model: v.model, revision: v.revision, source_id: v.source_id, source: v.source, proxy: v.proxy, admitted: v.admitted, serving,
      ready: v.ready, supply_ready: v.supply_ready, enabled: v.enabled, purchase: v.purchase === null ? null : exactPrices(v.purchase),
      source_markup: { revision: markup.revision, percent: markup.percent },
      sale_rule: { revision: sale.revision, percent: sale.percent, mode: sale.mode, stale: sale.stale, below_cost: sale.below_cost },
      draft: v.draft === null ? null : prices(v.draft), effective: v.effective === null ? null : prices(v.effective) };
  }, row => row.id);
}

export function rulesByModel(rows: Rule[]): Map<string, Rule[]> {
  const models = new Map<string, Rule[]>();
  for (const row of rows) {
    const group = models.get(row.model);
    if (group) group.push(row);
    else models.set(row.model, [row]);
  }
  return models;
}

const rulesPath = "admin/pools/model-rules";
const orderPath = "admin/pools/model-display-order";
export const readRules = async () => parseRules((await control(rulesPath)).items);
export const readListings = async (signal?: AbortSignal) => parseListings((await control("models", signal ? { signal } : undefined)).items);
export const readModelDisplayOrder = async (signal?: AbortSignal) =>
  parseModelDisplayOrder(await control(orderPath, signal ? { signal } : undefined));
export async function saveModelDisplayOrder(csrf: string, expected_revision: string, model_display_order: string[]) {
  return parseModelDisplayOrder(await control(orderPath, {
    method: "PUT", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ expected_revision, model_display_order }),
  }));
}

export async function changeRule(csrf: string, item: Rule, action: RuleAction, op: string, fields?: RuleFields) {
  const path = `${rulesPath}/${item.id}`;
  const command = { operation_id: op, expected_revision: item.revision, action, ...fields };
  await postOwnerOperation(path, csrf, command);
}
