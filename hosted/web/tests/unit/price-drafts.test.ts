import { expect, test } from "bun:test";
import { discountBasisPoints, parsePriceDraftQuote } from "../../src/api/priceDrafts";
import { planPreviewPriceDrafts } from "../../src/features/owner/previewPriceDrafts";

test("discount input uses basis points without floating point rounding", () => {
  expect(["95", " 95,07 ", "95.5", "0", "100.00"].map(discountBasisPoints)).toEqual([9500, 9507, 9550, 0, 10000]);
  for (const invalid of ["", "-1", "+95", "100,01", "95e0", "95.123", "95%", "1 00", "95,"]) {
    expect(discountBasisPoints(invalid)).toBeNull();
  }
});

test("the client checks exact result rows and disallows duplicate models", () => {
  const revision = "a".repeat(64);
  const row = { model: "test-b", reason: "missing_reference" };
  const draft = { model: "test-a", rates: { input: "0.100000000000", cached: "0.025000000000", output: "0.400000000000" },
    replaces_draft: true, below_cost: false, keeps_cache_read: false, save_draft: true, publication: "ready" };
  expect(parsePriceDraftQuote({ revision, rows: [draft, row] }).rows).toEqual([draft, row]);
  expect(() => parsePriceDraftQuote({ revision, rows: [row, row] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...draft, rates: { ...draft.rates, input: "0.1" } }] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...row, reason: "unknown" }] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...draft, publication: "scheduled_now" }] })).toThrow();
});

test("preview uses each model's own reference and keeps unrelated draft components", () => {
  const fixture = (model: string, input: string, cacheRead?: string) => ({
    model, key: `${model}-standard`, admitted: true, published: true, supplyReady: true, pending: false,
    official: { input, output: "8", ...(cacheRead !== undefined && { cacheRead }) },
    current: { input: "1", output: "3", cacheRead: "0.9", cacheWrite: "5" },
    draft: undefined,
  });
  const a = fixture("test-a", "2", "0.5");
  const b = fixture("test-b", "25.000000000001");
  const c = fixture("test-c", "0.000000000001", "0");
  const { quote, changes } = planPreviewPriceDrafts("openai", 9500, [
    a, { ...b, draft: { ...b.current, cacheRead: "0.7", cacheWrite: "6" } }, c,
    { ...fixture("test-d", "2"), official: undefined },
    { ...fixture("test-e", "2"), admitted: false },
    { ...fixture("test-f", "2"), published: false },
  ]);
  expect(quote.rows).toMatchObject([
    { model: "test-a", rates: { input: "0.100000000000", cached: "0.025000000000", output: "0.400000000000" }, publication: "ready" },
    { model: "test-b", rates: { input: "1.250000000001", cached: "0.700000000000" }, keeps_cache_read: true, replaces_draft: true,
      publication: "notice_required" },
    { model: "test-c", rates: { input: "0.000000000001", cached: "0.000000000000" } },
    { model: "test-d", reason: "missing_reference" },
    { model: "test-e", reason: "outside_pool" },
    { model: "test-f", reason: "missing_cache_read" },
  ]);
  expect(changes["test-b-standard"]?.cacheWrite).toBe("6");
  expect(b.current.cacheRead).toBe("0.9");
  expect(planPreviewPriceDrafts("openai", 9500, [{ ...a, draft: changes["test-a-standard"] }]).quote.rows)
    .toMatchObject([{ model: "test-a", save_draft: false, publication: "ready" }]);
  expect(planPreviewPriceDrafts("openai", 9500, [{ ...a, current: changes["test-a-standard"]! }]).quote.rows)
    .toEqual([{ model: "test-a", reason: "unchanged" }]);
});
