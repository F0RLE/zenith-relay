import { expect, test } from "bun:test";
import {
  discountedPrice, isAccountSalePricing, maxSaleRate, parseDiscount, parsePriceCell, parseSalePricing,
  quoteRateText, referenceBands, salePricingDraft, inheritedDiscount, isSaleDiscounts, priceEditorSelection,
  isSaleBand, modelSaleRates, previewAccountRates,
} from "@/pricing/accountSalePricing";

test("account rates round-trip manual zero, cache lifetimes and separate tiers", () => {
  const pricing = { discountBps: 1050, models: { example: { discountBps: 0, tiers: {
    standard: { 0: { input: 0, cacheWrite5m: 1, cacheWrite1h: 2, cacheWrite30m: 0, cacheWrite12h: 3 },
      128000: { output: maxSaleRate, cacheWrite12h: 4 } },
    priority: { 0: { output: 999999 } },
  } } } };
  const draft = salePricingDraft(pricing);
  expect(parseSalePricing(draft)).toEqual(pricing);
  expect(quoteRateText({ input: 0, cacheWrite5m: 1 })).toEqual({ input: "0", cacheWrite5m: "0.000001" });
  const inherited = { cacheWrite30m: 10_000_000, cacheWrite12h: 21_000_000 };
  expect(modelSaleRates({ inherited, minimum: {}, maximum: {} }, 9750))
    .toEqual({ cacheWrite30m: "0.25", cacheWrite12h: "0.525" });
  expect(referenceBands({ priority: { input: 5, output: 9 }, above128k: { priority: { input: 10 } } }, "priority"))
    .toEqual({ 0: { input: 5, output: 9 }, 128000: { input: 10, output: 9 } });
  const valid = (value: unknown) => isAccountSalePricing(value, key => key === "example");
  expect(valid(pricing)).toBe(true);
  for (const standard of [{}, { 0: {} }, { 0: { input: -1 } }, { 10000001: { output: 1 } }]) {
    expect(valid({ models: { example: { tiers: { standard } } } })).toBe(false);
  }
});

test("only distinct prices and existing manual overrides open a context choice", () => {
  const reference = {
    input: 10, output: 20, cacheRead: 0, priority: { input: 60 },
    above100k: { standard: { input: 10 } },
    above128k: { standard: { input: 21 } },
    above200k: { standard: { input: 21 }, flex: {} },
  };
  const standard = priceEditorSelection(reference, {}, "standard", 128000);
  expect(standard.eligible).toEqual(["standard", "priority"]);
  expect(standard.bands).toEqual([0, 128000]);
  expect(standard.references).toMatchObject({ input: 21, output: 20, cacheRead: 0 });
  expect(discountedPrice(standard.references?.input, 2000)).toBe(17);
  expect(priceEditorSelection(reference, {}, "priority", 128000)).toMatchObject({
    bands: [0], band: 0, references: { input: 60 },
  });
  const legacy = { standard: { 150000: { output: "0" } }, flex: { 64000: { input: "4" } } };
  const restored = priceEditorSelection(reference, legacy, "standard", 150000);
  expect(restored.bands).toEqual([0, 128000, 150000, 200000]);
  expect(restored.references?.input).toBe(21);
  expect(priceEditorSelection(reference, legacy, "flex", 64000).band).toBe(64000);
  expect(priceEditorSelection(reference, {}, "flex", 64000)).toMatchObject({ tier: "standard", band: 0 });
  expect(priceEditorSelection(undefined, {}, "standard", 64000)).toEqual({
    eligible: ["standard"], tier: "standard", bands: [0], band: 0, references: undefined,
  });
});

test("model overrides, explicit zero and account discounts do not stack or leak across groups", () => {
  const discounts = { groups: { openai: 5000, other: 125 }, models: { example: 2500 } };
  expect(isSaleDiscounts(discounts, () => true)).toBe(true);
  expect(isSaleDiscounts({ discountBps: 50 }, () => true)).toBe(false);
  expect(isSaleDiscounts({ groups: { openai: 10001 } }, () => true)).toBe(false);
  expect(inheritedDiscount(discounts, "Example", "openai", 0).value).toBe(0);
  expect(inheritedDiscount(discounts, "Example", "openai", undefined).value).toBe(2500);
  expect(inheritedDiscount(discounts, "future", "openai", undefined).value).toBe(5000);
  expect(inheritedDiscount(discounts, "future", "another", undefined).value).toBe(0);
  expect(inheritedDiscount(discounts, "future", null, undefined).value).toBe(125);
});

test("local sale prices compare ASCII case only, like the account store", () => {
  const discounts = { models: { "Модель-x": 9700, "модель-x": 0 } };
  expect(isSaleDiscounts(discounts, () => true)).toBe(true);
  expect(inheritedDiscount(discounts, "Модель-X", "other", undefined).value).toBe(9700);
  expect(inheritedDiscount(discounts, "модель-X", "other", undefined).value).toBe(0);
});

test("price inputs keep microUSD precision and never silently truncate a discount", () => {
  expect(parseDiscount("0,01")).toBe(1);
  expect(parseDiscount("100.01")).toBeNull();
  expect(parseDiscount("")).toBeUndefined();
  expect(parsePriceCell("1,000001")).toBe(1000001);
  expect(parsePriceCell("0.0000001")).toBeNull();
  expect(discountedPrice(maxSaleRate - 1, 1)).toBe(999900000000);
  expect(discountedPrice(1, 9999)).toBe(1);
  expect(discountedPrice(1, 10000)).toBe(0);
  expect(discountedPrice(undefined, 10000)).toBeUndefined();
});

test("model prices use the group rate once and never choose between conflicting source quotes", () => {
  const band = {
    inherited: { input: 8_000_000, output: 40_000_000, cacheRead: 400_000, cacheWrite5m: 1 },
    minimum: { input: 160_000, output: 0, cacheWrite1h: 20_000 },
    maximum: { input: 160_000, output: 2_000_000, cacheWrite1h: 20_000 },
  };
  expect(isSaleBand(band)).toBe(true);
  const catalog = { ...band, catalog: band.inherited };
  expect(modelSaleRates(catalog, 9700)).toEqual({
    input: "0.24", output: "1.2", cacheRead: "0.012", cacheWrite5m: "0.000001", cacheWrite1h: "0.02",
  });
  expect(modelSaleRates(catalog, 0).input).toBe("8");
  expect(modelSaleRates(catalog, 10000).input).toBe("0");
  expect(modelSaleRates(catalog, undefined).input).toBeNull();
  expect(modelSaleRates(band, 9800).input).toBe("0.16");
  expect(modelSaleRates(band, 9700).input).toBeNull();
  expect(modelSaleRates(band, 10000).cacheWrite).toBeUndefined();
  expect(isSaleBand({ ...band, catalog: { input: -1 } })).toBe(false);
  expect(previewAccountRates({ input: 0, output: 40_000_000 }, { output: 40_000_000 }, 9800))
    .toEqual({ input: 0, output: 800_000 });
  for (const maximum of [{}, { ...band.maximum, input: 159_999 }, { ...band.maximum, cacheRead: 0 }]) {
    expect(isSaleBand({ ...band, maximum })).toBe(false);
  }
  expect(isSaleBand({ ...band, inherited: { output: 1.5 } })).toBe(false);
});
