import { expect, test } from "bun:test";
import { discountBasisPoints, parsePriceDraftQuote } from "@/api/models/priceDrafts";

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
  const catalog = { ...draft, catalog_base: true };
  expect(parsePriceDraftQuote({ revision, rows: [catalog] }).rows).toEqual([catalog]);
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...draft, catalog_base: "yes" }] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [row, row] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...draft, rates: { ...draft.rates, input: "0.1" } }] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...row, reason: "unknown" }] })).toThrow();
  expect(() => parsePriceDraftQuote({ revision, rows: [{ ...draft, publication: "scheduled_now" }] })).toThrow();
});
