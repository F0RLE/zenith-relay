import { describe, expect, test } from "bun:test";
import { parsePublicModelCatalog, parsePublicModels } from "../../src/api/publicModels";

const fixture = {
  model: "fixture-model", revision: "1", effective_at_s: 1_780_000_000,
  rates: { input: "0.030000000000", output: "0.000000000000" },
  official: { input: "2.000000000000", output: "10.000000000000", source: "https://prices.example.org/model",
    discount_tenths: { input: 985, output: 1000 } },
};

describe("public model prices", () => {
  test("preserve order, zero, and exact decimal strings without filling missing comparisons", () => {
    const plain = { ...fixture, model: "fixture-other", official: null };
    expect(parsePublicModels([fixture, plain])).toEqual([fixture, plain]);
    expect(parsePublicModels([])).toEqual([]);
  });

  test("overflow requires a full public projection and a server flag", () => {
    const items = Array.from({ length: 4 }, (_, i) => ({ ...fixture, model: `fixture-${i}` }));
    expect(parsePublicModelCatalog({ items }).hasMore).toBe(false);
    expect(parsePublicModelCatalog({ items, has_more: false }).hasMore).toBe(false);
    expect(parsePublicModelCatalog({ items, has_more: true }).hasMore).toBe(true);
    expect(() => parsePublicModelCatalog({ items: [], has_more: true })).toThrow();
    expect(() => parsePublicModelCatalog({ items, has_more: "true" })).toThrow();
  });

  test("reject oversized, duplicate, unsafe or malformed projections", () => {
    for (const payload of [
      [fixture, fixture],
      Array.from({ length: 5 }, (_, i) => ({ ...fixture, model: `${fixture.model}-${i}` })),
      [{ ...fixture, model: "invalid model" }],
      [{ ...fixture, revision: "0" }],
      [{ ...fixture, rates: { ...fixture.rates, output: 0 } }],
      [{ ...fixture, rates: { ...fixture.rates, input: "0.03" } }],
      [{ ...fixture, official: { ...fixture.official, source: "https://prices.example.org/model?secret=value" } }],
      [{ ...fixture, official: { ...fixture.official, discount_tenths: { input: 1000, output: 1000 } } }],
      [{ ...fixture, official: { ...fixture.official, input: "0.020000000000" } }],
    ]) expect(() => parsePublicModels(payload)).toThrow();
  });
});
