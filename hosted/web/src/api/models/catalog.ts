import { isHostedModelId } from "@shared/hosted/hostedModels";
import { cacheWriteComponents } from "@shared/pricing/pricing";
import { control, isUnixSeconds, isUuid, record } from "../control";
import { parseServing, type Serving } from "../connections/connections";
import { isLocalModelId, maxImagePrice, maxLocalModels } from "../pool/localPoolCatalog";
import { postOwnerOperation } from "../owner/ownerSession";
import { isNonnegativeI64 } from "../wireDecimal";
import { canonicalRetailRate } from "@/pricing/retailRate";
import { parseComparison, parseComparisons, textRate, type Comparison, type PricePair, type PublishedComparisons } from "./priceComparison";
export { textRate };

export const components = ["input", "output", "cached"] as const;
export { cacheWriteComponents };
export const catalogRateComponents = [...components, ...cacheWriteComponents] as const;
export const textProtocolLabels = {
  responses: "Responses", chat_completions: "Chat Completions", messages: "Anthropic Messages",
  gemini: "Gemini", gemini_interactions: "Gemini Interactions",
} as const;
type TextProtocol = keyof typeof textProtocolLabels;
export const isTextProtocol = (v: unknown): v is TextProtocol =>
  typeof v === "string" && Object.hasOwn(textProtocolLabels, v);
export type Prices = Record<typeof components[number], string>;
export const supplierComponents = [...components, "short", "long"] as const;
export type SupplierComponent = typeof supplierComponents[number];
export type SupplierRates = Partial<Record<SupplierComponent, string>>;
export type SupplierTerms = SupplierRates & { bands?: { after: number; rates: SupplierRates }[] };
export function sameSupplierTerms(a: SupplierTerms, b: SupplierTerms): boolean {
  return supplierComponents.every(key => a[key] === b[key])
    && a.bands?.length === b.bands?.length && (a.bands ?? []).every(({ after, rates }, i) => {
      const band = b.bands?.[i];
      return band?.after === after && sameSupplierTerms(rates, band.rates);
    });
}
export type MarkupRule = { mode: "api_default" } | { mode: "model_markup"; percent: string };
export type SaleMode = "fixed" | MarkupRule["mode"];
export type SuspensionReason = "security" | "capacity" | "authorization";
interface SourceMarkup { revision: string; percent: string | null }
interface ReviewedRule extends SourceMarkup { mode: SaleMode; stale: boolean; below_cost: boolean }
type SupplierRule = { percent: string | null; overrides: SupplierTerms };
export type SupplierPrice = SupplierRule & {
  rates: Prices | null; terms: SupplierTerms | null; available: boolean; selected: boolean; blocked_by_cost?: boolean;
};
export type PriceTiming = { mode: "now"; notify: boolean }
  | { mode: "scheduled"; effective_at_s: number; notify: boolean };
export interface RuleFields {
  timing?: PriceTiming;
  rates?: Prices;
  purchase_rates?: Prices;
  source_markup?: { expected_revision: string; percent: string | null };
  supplier_rule?: SupplierRule;
  supplier_terms?: SupplierTerms;
  purchase_terms?: SupplierTerms;
  sale_rule?: MarkupRule;
  suspension_reason?: SuspensionReason;
}
export type RuleAction = "admit" | "save" | "review" | "publish" | "suspend" | "supplier_save" | "supplier_use" | "supplier_publish" | "purchase_save";
export type PoolModelAccess = { enabled: boolean; revision: string };
export interface Rule {
  account_supply?: boolean;
  id: string; model: string; source_id: string; source: string; proxy: boolean; revision: string;
  admitted: boolean; enabled: boolean; ready: boolean; supply_ready: boolean;
  purchase: Prices | null; draft: Prices | null; effective: Prices | null;
  purchase_terms?: SupplierTerms;
  effective_terms?: SupplierTerms;
  context_limit?: number;
  cache_evidence?: number;
  pool_access?: PoolModelAccess;
  official_reference?: Partial<Prices>;
  supplier_price?: SupplierPrice;
  wire?: TextProtocol;
  source_markup: SourceMarkup; sale_rule: ReviewedRule;
  serving: Serving | null;
}
export interface CatalogIdentity { model: string; publisher: string | null }
const knownModelFormats = ["text", "image", "audio", "video", "pdf"] as const;
const modelFeatures = ["function_tools", "tool_choice", "reasoning"] as const;
export type ModelFormats = Record<"input" | "output", readonly (typeof knownModelFormats[number])[]> & {
  features?: readonly (typeof modelFeatures[number])[];
};
export type ScheduledChange = { effective_at_s: number } & (
  { action: "price"; rates: Prices; terms?: SupplierTerms } | { action: "withdraw"; rates: null });
export interface Listing extends CatalogIdentity, PublishedComparisons {
  rates: Prices; revision: string; protocol: TextProtocol;
  formats?: ModelFormats;
  terms?: SupplierTerms;
  scheduled_change?: ScheduledChange;
  price_publication?: { revision: string; effective_at_s: number };
}
export type CatalogRateComponent = typeof catalogRateComponents[number];
export type CatalogRates = Partial<Record<CatalogRateComponent, string>>;
type ReferenceKind = "official" | "catalog" | "cached_catalog";
export type CatalogReference = { kind: ReferenceKind; rates: CatalogRates; cache_write_kind?: ReferenceKind };
export type OwnerCatalogModel = CatalogIdentity & {
  local?: { model: string; members: number; enabled: boolean; only: boolean; image_price_micro_usd?: number | null };
  reference?: CatalogReference;
};
const maxPaidModels = 128;
export const maxCatalogOrderModels = maxPaidModels + maxLocalModels;
export interface ModelDisplayOrder {
  revision: string; has_custom_order: boolean; items: OwnerCatalogModel[]; local_revision?: string;
}
const invalid = (): never => { throw new Error("Invalid catalog response"); };
const revision = (v: unknown): v is string => typeof v === "string" && /^(?:0|[1-9]\d{0,18})$/.test(v) && v.trim() === v;
export const publicationRevision = (v: unknown): v is string => v !== "0" && isNonnegativeI64(v);
export const publicationTime = isUnixSeconds;
const orderRevision = (v: unknown): v is string => typeof v === "string" && v.length === 64 && /^[0-9a-f]+$/.test(v);
export const isCatalogPublisher = (publisher: unknown): publisher is CatalogIdentity["publisher"] =>
  publisher === null || typeof publisher === "string" && publisher !== "other" && /^[a-z0-9][a-z0-9_-]{0,63}$/.test(publisher);
export function parseCatalogIdentity(v: Record<string, unknown>): CatalogIdentity {
  const { model, publisher } = v;
  if (!isHostedModelId(model) || !isCatalogPublisher(publisher)) return invalid();
  return { model, publisher };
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
export function parsePriceBands<T>(raw: unknown, parseRates: (rates: Record<string, unknown>) => T) {
  if (!Array.isArray(raw) || raw.length > 8) return invalid();
  let previous = 0;
  return raw.map(b => {
    if (!record(b) || typeof b.after !== "number" || !Number.isSafeInteger(b.after)
      || b.after <= previous || b.after > 4_259_840 || Object.keys(b).length !== 2
      || !record(b.rates) || !Object.keys(b.rates).length) return invalid();
    previous = b.after;
    return { after: b.after, rates: parseRates(b.rates) };
  });
}
export function parseSupplierTerms(raw: unknown, full = true): SupplierTerms {
  const rateMap = (raw: unknown, allowBands: boolean): SupplierRates => {
    if (!record(raw)) return invalid();
    const result: SupplierRates = {};
    for (const key of Object.keys(raw)) {
      if (key === "bands" && allowBands) continue;
      if (!(supplierComponents as readonly string[]).includes(key)) return invalid();
      result[key as SupplierComponent] = textRate(raw[key]) ?? invalid();
    }
    return result;
  };
  if (!record(raw)) return invalid();
  const rates: SupplierTerms = rateMap(raw, true);
  if (full && components.some(k => rates[k] === undefined)) return invalid();
  if (raw.bands !== undefined) rates.bands = parsePriceBands(raw.bands, value => rateMap(value, false));
  return rates;
}
export function parseScheduledChange(v: unknown): ScheduledChange {
  if (!record(v) || !publicationTime(v.effective_at_s)) return invalid();
  const { action, effective_at_s } = v;
  if (action === "price") {
    const rates = exactPrices(v.rates);
    return { action, effective_at_s, rates, ...(v.terms !== undefined && { terms: listingTerms(v.terms, rates) }) };
  }
  if (action === "withdraw" && v.rates === null) return { action, effective_at_s, rates: null };
  return invalid();
}
export function listingTerms(raw: unknown, base: Prices) {
  const terms = parseSupplierTerms(raw);
  return components.every(key => terms[key] === base[key]) ? terms : invalid();
}
const validMarkup = (v: Record<string, unknown>): v is Record<string, unknown> & SourceMarkup =>
  revision(v.revision) && (v.percent === null || (typeof v.percent === "string" && textRate(v.percent) === v.percent));
function parseSupplierPrice(value: unknown): SupplierPrice | undefined {
  if (value === undefined || value === null) return;
  if (!record(value) || !record(value.overrides) || typeof value.available !== "boolean"
    || value.blocked_by_cost !== undefined && typeof value.blocked_by_cost !== "boolean"
    || value.selected !== undefined && typeof value.selected !== "boolean"
    || !(value.percent === null || textRate(value.percent) === value.percent && typeof value.percent === "string"))
    return invalid();
  const overrides = parseSupplierTerms(value.overrides, false);
  const rates = value.rates == null ? null : exactPrices(value.rates);
  return { percent: value.percent, overrides, rates,
    terms: value.terms == null ? rates : parseSupplierTerms(value.terms),
    available: value.available, selected: value.selected === true,
    ...(value.blocked_by_cost !== undefined && { blocked_by_cost: value.blocked_by_cost }) };
}
export function parseCatalogItems<T>(raw: unknown, parse: (v: Record<string, unknown>) => T, key: (t: T) => string) {
  if (!Array.isArray(raw) || raw.length > maxPaidModels) return invalid();
  const rows = raw.map(v => record(v) ? parse(v) : invalid());
  if (new Set(rows.map(key)).size !== rows.length) return invalid();
  return rows;
}
function parseModelFormats(raw: unknown, httpFeatures: unknown): ModelFormats | undefined {
  if (!record(raw) || !Array.isArray(raw.input) || !Array.isArray(raw.output)) return;
  const { input, output } = raw;
  const known = (values: unknown[]) => knownModelFormats.filter(format => values.includes(format));
  const features = Array.isArray(httpFeatures) ? modelFeatures.filter(feature => httpFeatures.includes(feature)
    && (feature !== "tool_choice" || httpFeatures.includes("function_tools"))) : [];
  const formats = { input: known(input), output: known(output), ...(features.length && { features }) };
  if (formats.input.length || formats.output.length) return formats;
}
function parseBandReferences(raw: unknown, rates: PricePair<string>, terms?: SupplierTerms, base?: Comparison) {
  const bands = terms?.bands;
  if (!base || !bands || !Array.isArray(raw) || raw.length > bands.length) return invalid();
  let previous = 0;
  return raw.map(entry => {
    if (!record(entry)) return invalid();
    const band = bands.find(b => b.after === entry.after);
    if (!band || band.after <= previous) return invalid();
    previous = band.after;
    const reference = parseComparison(entry.reference, { ...rates, ...band.rates });
    if (reference.source !== base.source) return invalid();
    return { after: band.after, reference };
  });
}

export function parseTariffComparisons(row: Record<string, unknown>, rates: PricePair<string>, terms?: SupplierTerms, baseOnly = false): PublishedComparisons {
  const comparisons = parseComparisons(row, rates, baseOnly || Boolean(terms?.bands?.length));
  return {
    ...comparisons,
    ...(row.band_references !== undefined && {
      band_references: parseBandReferences(row.band_references, rates, terms, comparisons.base_reference),
    }),
  };
}

export function parseListings(raw: unknown): Listing[] {
  return parseCatalogItems<Listing>(raw, v => {
    if (!isTextProtocol(v.protocol) || !publicationRevision(v.revision)) return invalid();
    const p = v.price_publication;
    if (p !== undefined && (!record(p) || !publicationRevision(p.revision) || !publicationTime(p.effective_at_s))) return invalid();
    const formats = parseModelFormats(v.formats, v.relay_http_features);
    const rates = prices(v.rates);
    const terms = v.terms === undefined ? undefined : listingTerms(v.terms, rates);
    return { ...parseCatalogIdentity(v), protocol: v.protocol, revision: v.revision, rates,
      ...parseTariffComparisons(v, rates, terms),
      ...(formats && { formats }),
      ...(terms && { terms }),
      ...(v.scheduled_change !== undefined && { scheduled_change: parseScheduledChange(v.scheduled_change) }),
      ...(p && record(p) && { price_publication: { revision: p.revision as string, effective_at_s: p.effective_at_s as number } }) };
  }, row => row.model);
}

const isReferenceKind = (value: unknown): value is ReferenceKind =>
  value === "official" || value === "catalog" || value === "cached_catalog";

function parseCatalogReference(raw: unknown): CatalogReference | undefined {
  if (raw === undefined) return;
  if (!record(raw) || !record(raw.rates)) return invalid();
  const { kind, cache_write_kind } = raw;
  if (!isReferenceKind(kind)) return invalid();
  const rates: CatalogRates = {};
  for (const key of catalogRateComponents) {
    if (Object.hasOwn(raw.rates, key)) rates[key] = canonicalRetailRate(raw.rates[key]) ?? invalid();
  }
  if (Object.keys(rates).length === 0) return invalid();
  if (cache_write_kind === undefined) return { kind, rates };
  if (!isReferenceKind(cache_write_kind) || !cacheWriteComponents.some(key => rates[key] !== undefined)) return invalid();
  return { kind, rates, cache_write_kind };
}

export function parseModelDisplayOrder(raw: Record<string, unknown>): ModelDisplayOrder {
  const { revision, has_custom_order, local_revision } = raw;
  if (!orderRevision(revision) || typeof has_custom_order !== "boolean"
    || local_revision !== undefined && !isUuid(local_revision)
    || !Array.isArray(raw.items) || local_revision === undefined && raw.items.length > maxPaidModels) return invalid();
  const seen = new Set<string>();
  const localSeen = new Set<string>();
  const groups = new Set<string | null>();
  let previous: string | null | undefined;
  const asciiKey = (id: string) => id.replace(/[A-Z]/g, c => c.toLowerCase());
  const rows = raw.items.map((row: unknown): OwnerCatalogModel => {
    if (!record(row)) return invalid();
    const { model, publisher, local } = row;
    if (!(record(local) && local.only === true ? isLocalModelId(model) : isHostedModelId(model))
      || !isCatalogPublisher(publisher) || typeof model !== "string" || seen.has(model)) return invalid();
    seen.add(model);
    if (publisher !== previous) {
      if (groups.has(publisher)) return invalid();
      groups.add(publisher);
      previous = publisher;
    }
    const reference = parseCatalogReference(row.reference);
    const identity = { model, publisher, ...(reference && { reference }) };
    if (local === undefined) return identity;
    if (!isUuid(local_revision) || !record(local) || !isLocalModelId(local.model)
      || typeof local.members !== "number" || !Number.isSafeInteger(local.members) || local.members < 1 || local.members > 1024
      || typeof local.enabled !== "boolean" || typeof local.only !== "boolean"
      || (local.only ? local.model !== model : asciiKey(local.model) !== asciiKey(model))
      || localSeen.has(asciiKey(local.model))) return invalid();
    localSeen.add(asciiKey(local.model));
    const price = local.image_price_micro_usd;
    if (price === null && local.enabled || price != null && (typeof price !== "number"
      || !Number.isSafeInteger(price) || price < 1 || price > maxImagePrice)) return invalid();
    return { ...identity, local: { model: local.model, members: local.members, enabled: local.enabled, only: local.only,
      ...(price !== undefined && { image_price_micro_usd: price }) } };
  });
  return { revision, has_custom_order, items: rows, ...(local_revision !== undefined && { local_revision }) };
}
export function parseRules(raw: unknown): Rule[] {
  return parseCatalogItems<Rule>(raw, v => {
    const markup = v.source_markup, sale = v.sale_rule;
    if (!isUuid(v.id) || !isHostedModelId(v.model) || !revision(v.revision)
      || !isUuid(v.source_id)
      || v.account_supply !== undefined && typeof v.account_supply !== "boolean"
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
    const supplier = parseSupplierPrice(v.supplier_price);
    if (v.context_limit !== undefined && (typeof v.context_limit !== "number" || !Number.isSafeInteger(v.context_limit)
      || v.context_limit < 0 || v.context_limit > 4_259_840)) return invalid();
    if (v.cache_evidence !== undefined && v.cache_evidence !== 0 && v.cache_evidence !== 1
      && v.cache_evidence !== 2 && v.cache_evidence !== 3) return invalid();
    if (v.admitted && serving && !serving.in_pool) return invalid();
    const official_reference = v.official_reference === undefined ? undefined
      : record(v.official_reference) && v.official_reference.cached === undefined
        && Object.keys(v.official_reference).length === 2
        ? { input: textRate(v.official_reference.input) ?? invalid(), output: textRate(v.official_reference.output) ?? invalid() }
        : exactPrices(v.official_reference);
    return { id: v.id, model: v.model, revision: v.revision, source_id: v.source_id, source: v.source, proxy: v.proxy, admitted: v.admitted, serving,
      ...(v.account_supply === true && { account_supply: true }),
      ready: v.ready, supply_ready: v.supply_ready, enabled: v.enabled, purchase: v.purchase === null ? null : exactPrices(v.purchase),
      ...(v.pool_access !== undefined && { pool_access: poolModelAccess(v.pool_access) }),
      ...(supplier && { supplier_price: supplier }), ...(isTextProtocol(v.wire) && { wire: v.wire }),
      ...(v.purchase_terms != null && { purchase_terms: parseSupplierTerms(v.purchase_terms) }),
      ...(v.effective_terms != null && { effective_terms: parseSupplierTerms(v.effective_terms) }),
      ...(typeof v.context_limit === "number" && { context_limit: v.context_limit }),
      ...(typeof v.cache_evidence === "number" && { cache_evidence: v.cache_evidence }),
      source_markup: { revision: markup.revision, percent: markup.percent },
      sale_rule: { revision: sale.revision, percent: sale.percent, mode: sale.mode, stale: sale.stale, below_cost: sale.below_cost },
      ...(official_reference && { official_reference }),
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
export const readRules = async (signal?: AbortSignal) => parseRules((await control(rulesPath, signal ? { signal } : undefined)).items);
function poolModelAccess(raw: unknown): PoolModelAccess {
  if (!record(raw) || typeof raw.enabled !== "boolean" || !isNonnegativeI64(raw.revision)) return invalid();
  return { enabled: raw.enabled, revision: raw.revision };
}
export type ModelAccessEdit = { model: string; expected_revision: string };
export async function setPoolModelAccess(csrf: string, models: readonly ModelAccessEdit[], enabled: boolean) {
  const { items } = await control("admin/pools/model-access", {
    method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ models, enabled }),
  });
  if (!Array.isArray(items) || items.length !== models.length || models.some((entry, index) => {
    const item: unknown = items[index];
    return !record(item) || item.model !== entry.model || poolModelAccess(item).enabled !== enabled;
  })) return invalid();
}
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
