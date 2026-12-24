import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/i18n/LocaleProvider";
import { CatalogChoice } from "@/features/models/CatalogChoice";
import { ModelContext } from "@/features/models/ModelContext";
import { TokenTariff } from "@/features/models/PriceBreakdown";
import { formatModelPrice, modelContextRanges, modelRate, pricePresentation, selectedModelVariant } from "@/features/models/model";
import type { CustomerModel } from "@/features/models/model";
import retailRates from "../../../../server/tests/fixtures/retail-rates.json";
import { canonicalRetailRate } from "@/pricing/retailRate";

const base: CustomerModel = {
  id: "test-model", name: "Test model", protocols: [],
  rates: { input: "0.4", output: "1.2" },
};
const tiered: CustomerModel = {
  ...base, contextTokens: 128000, defaultPricingVariantId: "standard-short",
  pricingVariants: [
    { id: "standard-short", tier: "standard", contextBand: "base", rates: base.rates },
    { id: "standard-long", tier: "standard", contextBand: "above100k", rates: { input: "0.8", output: "2.4" } },
    { id: "flex-short", tier: "flex", contextBand: "base", rates: { input: "0.2", output: "0.6", cacheWrite: null } },
    { id: "ultrafast-short", tier: "ultrafast", contextBand: "base", rates: { input: "1", output: "3" } },
  ],
};
const renderContext = (model: CustomerModel) => renderToStaticMarkup(<LocaleProvider>
  <ModelContext model={model} selected={selectedModelVariant(model)} onChange={() => {}} />
</LocaleProvider>);

describe("Server-owned model pricing", () => {
  test("missing prices remain unknown and explicit zero remains a price", () => {
    expect(modelRate(undefined)).toBeNull();
    expect(modelRate(null)).toBeNull();
    expect(modelRate(-1n)).toBeNull();
    expect(modelRate(0n)).toBeNull();
    expect(modelRate("0")).toBe("0");
    expect(pricePresentation(base, "cacheRead")).toEqual({ price: null, reference: null, discount: null });
  });

  test("the server percentage is preserved, never derived from price arithmetic", () => {
    const model: CustomerModel = { ...base, comparison: { referenceRates: { input: "2" }, savingsPercent: { input: 73.125 } } };
    expect(pricePresentation(model, "input")).toEqual({ price: "0.4", reference: "2", discount: 73.125 });
  });

  test("a reference price alone never invents a percentage", () => {
    const model: CustomerModel = { ...base, comparison: { referenceRates: { input: "2", output: "1.2" } } };
    expect(pricePresentation(model, "input")).toEqual({ price: "0.4", reference: "2", discount: null });
    expect(pricePresentation(model, "output")).toEqual({ price: "1.2", reference: "1.2", discount: null });
  });

  test("a lower input price never claims an output or model-wide discount", () => {
    const model: CustomerModel = { ...base, comparison: { referenceRates: { input: "2" }, savingsPercent: { input: 80, output: 98 } } };
    expect(pricePresentation(model, "input").discount).toBe(80);
    expect(pricePresentation(model, "output")).toEqual({ price: "1.2", reference: null, discount: null });
  });

  test("invalid, negative or misleading comparison values cannot become badges", () => {
    for (const value of [0, -2, 101, Infinity, NaN, 100]) {
      const model: CustomerModel = { ...base, comparison: { referenceRates: { input: "2" }, savingsPercent: { input: value } } };
      expect(pricePresentation(model, "input").discount).toBeNull();
    }
    for (const official of [null, "-1", "0", "0.4", "0.2"]) {
      const model: CustomerModel = { ...base, comparison: { referenceRates: { input: official }, savingsPercent: { input: 98 } } };
      expect(pricePresentation(model, "input").reference).toBeNull();
      expect(pricePresentation(model, "input").discount).toBeNull();
    }
    const free: CustomerModel = { ...base, rates: { input: "0" }, comparison: { referenceRates: { input: "0.000001" }, savingsPercent: { input: 100 } } };
    expect(pricePresentation(free, "input").discount).toBe(100);
  });

  test("PostgreSQL and Rust rate vectors display without rounding or conversion to Number", () => {
    expect(formatModelPrice(null, "en")).toBe("—");
    for (const { input, wire, display_en } of retailRates.valid) {
      expect(canonicalRetailRate(input)).toBe(wire);
      expect(formatModelPrice(wire, "en")).toBe(display_en);
    }
    for (const value of retailRates.invalid) expect(canonicalRetailRate(value)).toBeNull();
    expect(formatModelPrice("0.000001", "en")).toBe("$0.000001");
    expect(formatModelPrice("0.125", "ru")).toBe("$0,125");
    expect(formatModelPrice("0.125", "zh-CN")).toBe("$0.125");
    expect(formatModelPrice("0.000000000001", "ru", 0, "thousand")).toBe("$0,000000000000001");
    expect(formatModelPrice("9007199254740993.123456789012", "en", 0, "thousand")).toBe("$9,007,199,254,740.993123456789012");
    expect(formatModelPrice("0", "en", 0, "thousand")).toBe("$0");
    expect(formatModelPrice(null, "en", 0, "thousand")).toBe("—");
  });

  test("catalog selection uses published variant IDs and their own prices", () => {
    expect(selectedModelVariant(tiered)!.id).toBe("standard-short");
    expect(selectedModelVariant(tiered, "missing")!.id).toBe("standard-short");
    const long = selectedModelVariant(tiered, "standard-long")!;
    expect(long.rates.input).toBe("0.8");
    const flex = selectedModelVariant(tiered, "flex-short")!;
    expect(flex.tier).toBe("flex");
    expect(flex.contextBand).toBe("base");
    expect(pricePresentation(flex, "input")).toEqual({ price: "0.2", reference: null, discount: null });
    expect(pricePresentation(flex, "cacheWrite")).toEqual({ price: null, reference: null, discount: null });
    expect(selectedModelVariant(base)).toBeUndefined();
    expect(selectedModelVariant({ ...tiered, pricingVariants: [] })).toBeUndefined();
    expect(selectedModelVariant({ ...tiered, defaultPricingVariantId: "standard-long" })!.id).toBe("standard-long");
  });

  test("catalog choices are static for one, inline for two, and menus only above two", () => {
    const options = ["Standard", "Flex", "Priority"].map(value => ({ value, label: value }));
    const choice = (count: number) => renderToStaticMarkup(<LocaleProvider><CatalogChoice label="Pricing tier" value="Standard" options={options.slice(0, count)} onChange={() => {}} /></LocaleProvider>);
    expect(choice(0)).toBe("");
    expect(choice(1)).toContain('class="catalog-static-choice"');
    expect(choice(1)).not.toContain("<button");
    expect(choice(2).match(/aria-pressed=/g)).toHaveLength(2);
    expect(choice(2)).toContain('aria-pressed="true" aria-label="Standard"');
    expect(choice(2)).toContain('aria-pressed="false" aria-label="Flex"');
    expect(choice(2)).not.toContain('role="combobox"');
    expect(choice(3)).toContain('role="combobox"');
    expect(choice(3)).not.toContain('aria-pressed=');
  });

  test("context options stay within the selected tier and use maximum context only as a hint", () => {
    const html = renderContext(tiered);
    expect(html.match(/aria-pressed=/g)).toHaveLength(2);
    expect(html).not.toContain('role="combobox"');
    expect(html).toContain('data-relay-tooltip="Maximum context window: 128K"');
    expect(html).not.toContain('title="Maximum context window: 128K"');
    expect(html).not.toContain('<span>128K</span>');
    expect(html).toContain('aria-label="Short · ≤ 100K"');
    expect(html).toContain('aria-label="Long · &gt; 100K"');
    expect(renderContext({ ...base, contextTokens: 128000 })).toBe("<span>128K</span>");
    expect(renderContext({ ...base, contextTokens: null })).toBe("<span>—</span>");
  });

  test("core bands are ordered independently of maximum context and preserve multiple thresholds", () => {
    const variant = tiered.pricingVariants![0]!;
    const model: CustomerModel = { ...base, contextTokens: 1000000, pricingVariants: [
      { ...variant, id: "last", contextBand: "above272k" },
      { ...variant, id: "base", contextBand: "base" },
      { ...variant, id: "middle", contextBand: "above128k" },
      { ...variant, id: "flex", tier: "flex", contextBand: "base" },
    ] };
    expect(modelContextRanges(model, "standard")).toEqual([
      { band: "base", min: undefined, max: 128000 },
      { band: "above128k", min: 128000, max: 272000 },
      { band: "above272k", min: 272000, max: undefined },
    ]);
    expect(modelContextRanges(model, "flex")).toEqual([{ band: "base", min: undefined, max: undefined }]);
    expect(modelContextRanges(model, "ultrafast")).toEqual([]);
    expect(modelContextRanges(base, "standard")).toEqual([]);
    expect(renderContext({ ...model, pricingVariants: [model.pricingVariants![0]!] })).toContain("Long · &gt; 272K");
  });

  test("ultrafast is a published core tier, not a frontend-invented multiplier", () => {
    const selected = selectedModelVariant({ ...tiered, defaultPricingVariantId: "ultrafast-short" })!;
    expect(selected.tier).toBe("ultrafast");
    expect(selected.rates.input).toBe("1");
    expect(pricePresentation(selected, "cacheWrite").price).toBeNull();
    expect(pricePresentation(selected, "input").discount).toBeNull();
  });

  test("core cache-write TTL rates stay distinct and explicit zero is preserved", () => {
    const html = renderToStaticMarkup(<LocaleProvider><TokenTariff rates={{ cacheWrite5m: "0.125", cacheWrite1h: "0" }} /></LocaleProvider>);
    expect(html).toContain('data-component="cacheWrite5m"><dt>Cache write · 5 min</dt><dd><strong>$0.125</strong>');
    expect(html).toContain('data-component="cacheWrite1h"><dt>Cache write · 1 hour</dt><dd><strong>$0</strong>');
    expect(html).not.toContain('data-component="cacheWrite"');
  });
});
