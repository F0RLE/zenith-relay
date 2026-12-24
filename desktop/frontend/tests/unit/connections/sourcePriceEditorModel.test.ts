import { describe, expect, test } from "bun:test";
import type { SourceSummary } from "@/features/relay/api/types";
import {
  applicablePriceBand,
  groupPriceBands,
  parseSourcePriceDrafts,
  removeSourcePriceDraft,
  sourcePriceDrafts,
  sourcePriceModels,
  updateSourcePriceScheduleDraft,
  selectedPriceRates,
  publishedPriceBands,
  publishedPriceTiers,
  priceContextRanges,
  sourcePriceQuote,
  sourcePriceCacheWrites,
  type SourcePriceDrafts,
} from "@/features/relay/components/sources/sourcePriceEditorModel";

const source = (overrides: Partial<SourceSummary> = {}): SourceSummary => ({
  id: "source",
  name: "Source",
  enabled: true,
  inPool: true,
  draining: false,
  operationalStatus: "rotation",
  baseUrl: "https://example.test/v1",
  wireApi: "responses",
  models: ["gpt-5.4", "claude-opus"],
  allowedModels: [],
  excludedModels: [],
  priority: 1,
  weight: 1,
  recoveryDelaySeconds: 0,
  apiEquivalent: { microUsd: 0, unpricedTokens: 0 },
  secretAvailable: true,
  lastErrorCode: null,
  ...overrides,
});

describe("source price editor model", () => {
  test("shared context selection respects each model's own price thresholds", () => {
    const early = publishedPriceBands({ input: 1, output: 2, above128k: { standard: { input: 3 } } });
    const late = publishedPriceBands({ input: 1, output: 2, above272k: { standard: { output: 4 } } });
    const flat = publishedPriceBands({ input: 1, output: 2 });
    const ranges = groupPriceBands([late, flat, early, early].map(bands => ({ bands })));
    expect(ranges).toEqual(["base", "above128k", "above272k"]);
    expect(ranges.map(band => applicablePriceBand(early, band))).toEqual(["base", "above128k", "above128k"]);
    expect(ranges.map(band => applicablePriceBand(late, band))).toEqual(["base", "base", "above272k"]);
    expect(ranges.map(band => applicablePriceBand(flat, band))).toEqual(["base", "base", "base"]);
  });

  test("context overlays preserve same-tier values for absent fields but keep explicit zeroes", () => {
    const price = {
      input: 1_000_000, output: 2_000_000, cacheRead: 100_000,
      priority: { input: 3_000_000, output: 4_000_000, cacheRead: 200_000 },
      above200k: { priority: { input: undefined, output: 0, cacheRead: undefined } },
    };
    expect(selectedPriceRates(price, "above200k", "priority")).toEqual({ input: 3_000_000, output: 0, cacheRead: 200_000 });
    expect(selectedPriceRates(price, "above200k", "flex")).toEqual({});
  });
  test("price schedules and thresholds require evidence for the selected tier", () => {
    expect(publishedPriceTiers(undefined)).toEqual(["standard"]);
    const price = {
      input: 1_000_000, output: 2_000_000,
      flex: {}, priority: { input: 0 },
      above200k: { standard: { input: 2_000_000 } },
      above272k: { priority: { output: 4_000_000 } },
      above512k: { ultrafast: { input: 0 } },
    };
    expect(publishedPriceTiers(price)).toEqual(["standard", "priority", "ultrafast"]);
    expect(publishedPriceBands(price)).toEqual(["base", "above200k"]);
    expect(publishedPriceBands(price, undefined, "priority")).toEqual(["base", "above272k"]);
    expect(publishedPriceBands(price, undefined, "flex")).toEqual(["base"]);
    const draft = sourcePriceDrafts({ model: {
      inputMicroUsdPerMillion: 1, outputMicroUsdPerMillion: 2,
      flex: { input: 0 }, above100k: { flex: { output: 3 } },
    } }).model;
    expect(publishedPriceTiers(undefined, draft)).toEqual(["standard", "flex"]);
    expect(publishedPriceBands(undefined, draft, "flex")).toEqual(["base", "above100k"]);
    expect(publishedPriceBands(undefined, draft)).toEqual(["base"]);
  });

  test("source-scoped resolution is authoritative and manual reset never becomes automatic", () => {
    const detected = { inputMicroUsdPerMillion: 80_000, outputMicroUsdPerMillion: 400_000 };
    const evidence = { source: "liteLlmExact" as const, quote: { input: 1_000_000, output: 2_000_000 },
      catalogRevision: "synthetic", catalogFetchedAtMs: 1, stale: false };
    expect(sourcePriceQuote(detected, evidence)).toEqual(evidence.quote);
    expect(sourcePriceQuote(undefined, { ...evidence, source: "manual" })).toBeUndefined();
    expect(sourcePriceQuote(detected, { ...evidence, source: "unpriced", quote: null })).toBeUndefined();
    expect(sourcePriceQuote(undefined, undefined)).toBeUndefined();
    expect(sourcePriceQuote(detected, undefined)).toMatchObject({ input: 80_000, output: 400_000 });
  });
  test("generic creation prices round-trip without a manufactured TTL or multiplier", () => {
    const price = {
      inputMicroUsdPerMillion: 1_000_000, outputMicroUsdPerMillion: 2_000_000,
      cacheWriteMicroUsdPerMillion: 870_000,
      flex: { cacheWrite: 0 },
    };
    const quote = sourcePriceQuote(price, undefined);
    expect(quote?.cacheWrite).toBe(870_000);
    expect(quote?.cacheWrite5m).toBeUndefined();
    expect(parseSourcePriceDrafts(sourcePriceDrafts({ model: price }))).toEqual({ model: price });
    expect(sourcePriceCacheWrites(quote)).toEqual(["cacheWrite"]);
    expect(selectedPriceRates(quote, "base", "flex")).toEqual({ cacheWrite: 0 });
  });
  test("editing a source keeps exact Responses windows across schedules, including zero", () => {
    const price = {
      inputMicroUsdPerMillion: 8_000_000, outputMicroUsdPerMillion: 40_000_000,
      cacheWrite30mMicroUsdPerMillion: 0, cacheWrite12hMicroUsdPerMillion: 21_000_000,
      above272k: { standard: { cacheWrite12h: 24_000_000 } },
    };
    const quote = sourcePriceQuote(price, undefined);
    expect(sourcePriceCacheWrites(quote)).toEqual(["cacheWrite30m", "cacheWrite12h"]);
    expect(selectedPriceRates(quote, "above272k", "standard")).toMatchObject({ cacheWrite30m: 0, cacheWrite12h: 24_000_000 });
    const drafts = updateSourcePriceScheduleDraft({}, "Model", "base", "standard", "output", "32", quote);
    expect(parseSourcePriceDrafts(drafts)).toEqual({ model: { ...price, outputMicroUsdPerMillion: 32_000_000 } });
  });
  test("context choices come only from published or saved model prices", () => {
    expect(publishedPriceBands(undefined)).toEqual(["base"]);
    expect(publishedPriceBands({ input: 1, output: 2, above200k: { standard: {} } })).toEqual(["base"]);
    expect(publishedPriceBands({ input: 1, output: 2, above272k: { flex: { input: 0 } } })).toEqual(["base"]);
    expect(publishedPriceBands({ input: 1, output: 2, above272k: { flex: { input: 0 } } }, undefined, "flex")).toEqual(["base", "above272k"]);
    const draft = sourcePriceDrafts({ model: {
      inputMicroUsdPerMillion: 1, outputMicroUsdPerMillion: 2,
      above128k: { priority: { cacheRead: 0 } },
    } }).model;
    expect(publishedPriceBands(undefined, draft)).toEqual(["base"]);
    expect(publishedPriceBands(undefined, draft, "priority")).toEqual(["base", "above128k"]);
    expect(priceContextRanges(["base", "above100k", "above512k"])).toEqual([
      { band: "base", min: undefined, max: 100_000 },
      { band: "above100k", min: 100_000, max: 512_000 },
      { band: "above512k", min: 512_000, max: undefined },
    ]);
  });

  test("price fields describe the exact input-token ranges", () => {
    expect(priceContextRanges([
      "base", "above100k", "above128k", "above200k", "above272k", "above512k",
    ])).toEqual([
      { band: "base", min: undefined, max: 100_000 },
      { band: "above100k", min: 100_000, max: 128_000 },
      { band: "above128k", min: 128_000, max: 200_000 },
      { band: "above200k", min: 200_000, max: 272_000 },
      { band: "above272k", min: 272_000, max: 512_000 },
      { band: "above512k", min: 512_000, max: undefined },
    ]);
  });

  test("editing one base field preserves automatic prices and every model-specific schedule", () => {
    const price = {
      inputMicroUsdPerMillion: 1_000_000, outputMicroUsdPerMillion: 2_000_000,
      above100k: { standard: { input: 2_000_000 } },
      above128k: { flex: { input: 0 } },
      above512k: { priority: { output: 8_000_000, cacheWrite1h: 0 } },
    };
    const quote = sourcePriceQuote(price, undefined);
    const draft = updateSourcePriceScheduleDraft({}, "Model", "base", "standard", "input", "1.5", quote);
    expect(parseSourcePriceDrafts(draft)).toEqual({ model: { ...price, inputMicroUsdPerMillion: 1_500_000 } });
    expect(selectedPriceRates(quote, "above512k", "standard")).toMatchObject({ input: 2_000_000, output: 2_000_000 });
    expect(selectedPriceRates(quote, "above512k", "flex")).toEqual({ input: 0 });
    expect(sourcePriceCacheWrites(quote)).toEqual(["cacheWrite1h"]);
    expect(publishedPriceBands(quote)).toEqual(["base", "above100k"]);
    expect(publishedPriceBands(quote, undefined, "flex")).toEqual(["base", "above128k"]);
    expect(publishedPriceBands(quote, undefined, "priority")).toEqual(["base", "above512k"]);
  });

  test("editing long Flex preserves the base, published tiers, and exact zero cache prices", () => {
    const price = {
      inputMicroUsdPerMillion: 1_000_000, outputMicroUsdPerMillion: 2_000_000,
      flex: { input: 500_000, output: 1_000_000, cacheRead: 0 },
      above272k: { standard: { input: 2_000_000, output: 4_000_000 } },
    };
    const drafts = updateSourcePriceScheduleDraft({}, "Model", "above272k", "flex", "input", "1.25", sourcePriceQuote(price, undefined));
    expect(parseSourcePriceDrafts(drafts)).toEqual({ model: {
      ...price, above272k: { ...price.above272k, flex: { input: 1_250_000 } },
    } });
    expect(selectedPriceRates({ input: 1, output: 2 }, "above272k", "flex")).toEqual({});
    expect(selectedPriceRates({ input: 1, output: 2, above200k: { standard: { input: 3 } } }, "above272k", "standard"))
      .toMatchObject({ input: 3, output: 2 });
  });
  test("merges price, detected, allow, deny, and catalog models once", () => {
    expect(sourcePriceModels(source({
      models: ["GPT-5.4", "custom"],
      allowedModels: ["gpt-5.4"],
      excludedModels: ["CUSTOM"],
      modelPriceOverrides: { "model-x": { inputMicroUsdPerMillion: 1, outputMicroUsdPerMillion: 2 } },
      detectedModelPrices: { "MODEL-X": { inputMicroUsdPerMillion: 3, outputMicroUsdPerMillion: 4 } },
    }))).toEqual(["GPT-5.4", "custom", "model-x"]);
  });

  test("updates and removes a draft immutably using a normalized model key", () => {
    const current: SourcePriceDrafts = {};
    const updated = updateSourcePriceScheduleDraft(current, "GPT-5.4", "base", "standard", "input", "1.25");
    expect(updated["gpt-5.4"]).toMatchObject({ input: "1.25", output: "" });
    expect(current).toEqual({});
    expect(removeSourcePriceDraft(updated, "GPT-5.4")).toEqual({});
  });

  test("round-trips valid prices and omits optional blank values", () => {
    const drafts = sourcePriceDrafts({ model: {
      inputMicroUsdPerMillion: 1_250_000,
      outputMicroUsdPerMillion: 7_500_000,
      cachedInputMicroUsdPerMillion: 125_000,
    } });
    expect(drafts).toMatchObject({ model: { input: "1.25", output: "7.5", cached: "0.125" } });
    expect(parseSourcePriceDrafts(drafts)).toEqual({ model: {
      inputMicroUsdPerMillion: 1_250_000,
      outputMicroUsdPerMillion: 7_500_000,
      cachedInputMicroUsdPerMillion: 125_000,
    } });
  });

  test("rejects malformed required prices and malformed optional values", () => {
    expect(parseSourcePriceDrafts({ model: { input: "bad", output: "1", cached: "", cacheWrite5m: "", cacheWrite1h: "" } })).toBeNull();
    expect(parseSourcePriceDrafts({ model: { input: "1", output: "1", cached: "", cacheWrite5m: "bad", cacheWrite1h: "" } })).toBeNull();
  });

  test("requires base rates but preserves explicitly zero base and scheduled rates", () => {
    const rates = { input: "0", output: "0", cached: "", cacheWrite5m: "", cacheWrite1h: "" };
    expect(parseSourcePriceDrafts({ model: { ...rates, input: "" } })).toBeNull();
    expect(parseSourcePriceDrafts({ model: { ...rates, schedules: { flex: { ...rates, input: "" } } } })).toEqual({
      model: { inputMicroUsdPerMillion: 0, outputMicroUsdPerMillion: 0, flex: { output: 0 } },
    });
  });
});
