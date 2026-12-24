import { expect, test } from "bun:test";
import { parseListings, parseModelDisplayOrder, parseRules, textRate } from "@/api/models/catalog";

const prices = { input: "0", cached: "0.000000000001", output: "20.25" };
const row = { model: "provider/text-v2", publisher: null, rates: prices, revision: "1", protocol: "responses" };
const parked = { id: crypto.randomUUID(), source_id: crypto.randomUUID(), source: "Private connection", model: row.model, proxy: true, revision: "0",
  enabled: false, ready: true, supply_ready: false, admitted: false, purchase: null, effective: null, draft: null,
  serving: { revision: "0", state: "enabled", in_pool: false, draining: false },
  source_markup: { revision: "0", percent: null },
  sale_rule: { revision: "0", mode: "fixed", percent: null, stale: false, below_cost: false } };
const member = { ...parked, admitted: true, serving: { ...parked.serving, in_pool: true } };
test("qualification prices preserve explicit zero and twelve decimal places", () => {
  const [listing] = parseListings([row]);
  expect(listing.rates).toEqual({ input: "0.000000000000", cached: prices.cached, output: "20.250000000000" });
  for (const invalid of ["1e1", "", " ", 0, null, "0.0000000000001", "1000000000000", "-1", "1\n"]) {
    expect(textRate(invalid)).toBeNull();
  }
});
test("published operation formats are optional and independent of rates", () => {
  const [model] = parseListings([{ ...row, formats: { input: ["pdf", "text", "image", "text", "file"], output: ["text"] } }]);
  expect(model.formats).toEqual({ input: ["text", "image", "pdf"], output: ["text"] });
  expect(model.rates).toEqual(parseListings([row])[0].rates);
  expect(parseListings([{ ...row, formats: { input: [], output: ["audio"] } }])[0].formats)
    .toEqual({ input: [], output: ["audio"] });
  for (const formats of [undefined, { input: "text", output: [] }, { input: ["file", null], output: [] }]) {
    expect(parseListings([{ ...row, formats }])[0].formats).toBeUndefined();
  }
});
test("invalid or duplicate evidence never becomes a model or a zero price", () => {
  expect(parseListings([])).toEqual([]);
  for (const invalid of [[row,row], [{ ...row, rates: { input: "1" } }], [{ ...row, protocol: "unknown" }],
    [{ ...row, model: "\n" }], Array.from({length:129},(_,i)=>({...row, model:`m${i}`}))]) {
    expect(() => parseListings(invalid)).toThrow();
  }
});
test("publisher metadata is explicit and display-order snapshots contain complete, distinct blocks", () => {
  const revision = "c".repeat(64);
  const first = { model: "gpt-looking", publisher: null };
  const next = { model: "neutral-name", publisher: "sample-publisher" };
  const last = { model: "GPT-LOOKING", publisher: null };
  const snapshot = { revision, has_custom_order: true, items: [next, first, last] };
  expect(parseModelDisplayOrder(snapshot)).toEqual(snapshot);
  expect(parseModelDisplayOrder({ ...snapshot, has_custom_order: false }).has_custom_order).toBe(false);
  expect(parseListings([{ ...row, ...next }, { ...row, ...first }, { ...row, ...last }]).map(item => item.publisher))
    .toEqual(["sample-publisher", null, null]);
  for (const items of [[first, next, last], [first, first], [{ ...first, publisher: "other" }], [{ ...first, publisher: "Vendor\n" }], [{ model: "missing" }]])
    expect(() => parseModelDisplayOrder({ ...snapshot, items })).toThrow();
  expect(() => parseModelDisplayOrder({ ...snapshot, revision: "1" })).toThrow();
  expect(() => parseModelDisplayOrder({ ...snapshot, has_custom_order: undefined })).toThrow();
});
test("mixed snapshots preserve paid IDs and attach the local binding only once", () => {
  const layout = { revision: "b".repeat(64), has_custom_order: true, local_revision: crypto.randomUUID() };
  const shared = { model: "Fixture", publisher: "anthropic", local: { model: "FIXTURE", members: 2, enabled: false, only: false } };
  const only = { model: "local λ", publisher: null, local: { model: "local λ", members: 1, enabled: true, only: true } };
  const exactPaid = { model: "fixture", publisher: "openai" };
  const order = [shared, only, exactPaid];
  expect(parseModelDisplayOrder({ ...layout, items: order }).items).toEqual(order);
  for (const items of [
    [shared, only, { ...exactPaid, local: shared.local }],
    [shared, { ...only, local: { ...only.local, only: false } }],
    [{ ...shared, local: { ...shared.local, model: "other" } }],
    [{ ...only, local: { ...only.local, members: 0 } }],
  ]) expect(() => parseModelDisplayOrder({ ...layout, items })).toThrow();
  expect(() => parseModelDisplayOrder({ ...layout, local_revision: undefined, items: order })).toThrow();
});
test("owner references preserve provenance and partial exact prices without synthesizing missing rates", () => {
  const layout = { revision: "9".repeat(64), has_custom_order: false };
  const model = { model: "fixture-model", publisher: "openai" };
  const parse = (reference: unknown) => parseModelDisplayOrder({ ...layout, items: [{ ...model, reference }] }).items[0]?.reference;
  expect(parse(undefined)).toBeUndefined();
  for (const kind of ["official", "catalog", "cached_catalog"]) {
    expect(parse({ kind, rates: { input: "0", output: "0.000000000001" } })).toEqual({
      kind, rates: { input: "0.000000000000", output: "0.000000000001" },
    });
  }
  expect(parse({ kind: "official", cache_write_kind: "cached_catalog",
    rates: { input: "3", cacheWrite5m: "0", cacheWrite1h: "6.123456789012" } })).toEqual({
    kind: "official", cache_write_kind: "cached_catalog",
    rates: { input: "3.000000000000", cacheWrite5m: "0.000000000000", cacheWrite1h: "6.123456789012" },
  });
  for (const reference of [
    { kind: "published", rates: { input: "1" } },
    { kind: "catalog", rates: {} },
    { kind: "catalog", rates: { input: 0 } },
    { kind: "catalog", rates: { output: "0.0000000000001" } },
    { kind: "catalog", rates: { cacheWrite1h: 6 } },
    { kind: "official", cache_write_kind: "unverified", rates: { cacheWrite5m: "5" } },
    { kind: "official", cache_write_kind: "catalog", rates: { input: "2" } },
  ]) expect(() => parse(reference)).toThrow();
});
test("parked inventory has neither a tariff nor publication authority", () => {
  expect(parseRules([parked])).toEqual([parked]);
  expect(() => parseRules([{ ...parked, enabled: true, effective: prices }])).toThrow();
  expect(() => parseRules([{ ...parked, effective: prices }])).toThrow();
  expect(() => parseRules([parked,parked])).toThrow();
});
test("rule bindings use the saved source identifier, not a disambiguated label", () => {
  const sameName = { ...parked, id: crypto.randomUUID(), source_id: crypto.randomUUID() };
  expect(parseRules([parked, sameName])).toEqual([parked, sameName]);
  for (const source_id of [undefined, null, parked.source, `${parked.source_id}\n`]) {
    expect(() => parseRules([{ ...parked, source_id }])).toThrow();
  }
});
test("purchase rates must be a complete exact decimal set or explicit null", () => {
  const purchase = { input: "0.000000000000", cached: "0.000000000001", output: "999999999999.123456789012" };
  const active = { ...member, enabled: true, supply_ready: true, purchase, effective: prices };
  expect(parseRules([active])[0]?.purchase).toEqual(purchase);
  for (const invalid of [undefined, prices, { input: purchase.input }, { ...purchase, output: 0 }, { ...purchase, extra: "0" }]) {
    expect(() => parseRules([{ ...member, purchase: invalid }])).toThrow();
  }
});
test("a compatible supplier keeps the publication effective after its original source is lost", () => {
  const live = { ...parked, enabled: true, ready: false, supply_ready: true, effective: prices,
    serving: { revision: "1", state: "trashed", in_pool: false, draining: false } };
  expect(parseRules([live])[0]).toMatchObject({ admitted: false, ready: false, enabled: true, purchase: null, supply_ready: true });
  expect(parseRules([{ ...live, supply_ready: false, effective: null }])[0]?.effective).toBeNull();
  expect(() => parseRules([{ ...live, supply_ready: false }])).toThrow();
  expect(() => parseRules([{ ...live, admitted: true }])).toThrow();
});
test("inherited and custom reviews carry exact markup and never replace published rates", () => {
  const reviewed = { ...member, draft: prices,
    source_markup: { revision: "1", percent: "0.000000000000" },
    sale_rule: { revision: "2", mode: "model_markup", percent: "25.000000000000", stale: true, below_cost: false } };
  const [parsed] = parseRules([reviewed]);
  expect(parsed).toMatchObject({ source_markup: reviewed.source_markup, sale_rule: reviewed.sale_rule, effective: null });
  expect(() => parseRules([{ ...reviewed, draft: null }])).toThrow();
  expect(() => parseRules([{ ...reviewed, sale_rule: { ...reviewed.sale_rule, mode: "api_default" } }])).toThrow();
  expect(() => parseRules([{ ...reviewed, source_markup: { revision: "1", percent: 0 } }])).toThrow();
});
