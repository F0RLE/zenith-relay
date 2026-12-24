import { describe, expect, test } from "bun:test";
import { parsePublicModelCatalog, parsePublicModels } from "@/api/public/publicModels";
import { parseListings } from "@/api/models/catalog";
import { pricePairPresentation, publishedPricing } from "@/features/models/model";

const fixture = {
  model: "fixture-model", publisher: "openai", revision: "1", effective_at_s: 1_780_000_000,
  rates: { input: "0.030000000000", output: "0.000000000000" },
  official: { input: "2.000000000000", output: "10.000000000000", source: "https://prices.example.org/model",
    discount_tenths: { input: 985, output: 1000 } },
};

describe("public model prices", () => {
  test("both readers use the active base pair and distinguish catalog and official rates", () => {
    const rates = { ...fixture.rates, cached: "0.010000000000" };
    const terms = { ...rates, long: "2", bands: [{ after: 128000, rates: { input: "3" } }] };
    const listing = { ...fixture, protocol: "responses", rates };
    const present = (item: Parameters<typeof publishedPricing>[0]) => pricePairPresentation(publishedPricing(item));
    const pair = present(parsePublicModels([fixture])[0]!);
    expect(present(parseListings([listing])[0]!)).toEqual(pair);
    expect(pair.reference?.source).toBe(fixture.official.source);
    expect(pair.reference?.savings).toEqual({ input: 98.5, output: 100 });
    for (const source of [null, fixture.official.source]) {
      const base = { official: null, base_reference: { ...fixture.official, source } };
      const publicRow = parsePublicModels([{ ...fixture, ...base, base_only: true }])[0]!;
      const customerRow = parseListings([{ ...listing, ...base, terms }])[0]!;
      expect(present(publicRow)).toEqual(present(customerRow));
      expect(present(customerRow).reference).toEqual({ ...pair.reference, source });
      expect(customerRow.terms?.bands?.[0]?.rates.input).toBe("3.000000000000");
    }
    for (const extra of [
      { terms }, { base_reference: fixture.official },
      { official: { ...fixture.official, source: null } },
      { official: { ...fixture.official, source: "https://example.org/?token=secret" } },
      { official: null, base_reference: { ...fixture.official, source: null, discount_tenths: { input: 1000, output: 1000 } } },
    ]) expect(() => parseListings([{ ...listing, ...extra }])).toThrow();
  });

  test("customer comparisons match a current threshold, its effective rates and its source", () => {
    const rates = { ...fixture.rates, cached: "0.010000000000" };
    const terms = { ...rates, bands: [{ after: 97531, rates: { input: "3" } }] };
    const base_reference = { ...fixture.official, source: null };
    const listing = { ...fixture, protocol: "responses", rates, terms, official: null, base_reference };
    const reference = { ...base_reference, input: "6.000000000000", discount_tenths: { input: 500, output: 1000 } };
    const band = { after: 97531, reference };
    const parse = (...band_references: unknown[]) => parseListings([{ ...listing, band_references }])[0]!;
    expect(parse(band).band_references).toEqual([band]);
    expect(() => parse(band, band)).toThrow();
    expect(() => parse({ ...band, after: 97532 })).toThrow();
    expect(() => parse({ ...band, reference: base_reference })).toThrow();
    expect(() => parse({ ...band, reference: { ...reference, source: fixture.official.source } })).toThrow();
  });

  test("public bands accept exact retail pairs only and cannot inherit another range's comparison", () => {
    const reference = { ...fixture.official, input: "6.000000000000", discount_tenths: { input: 500, output: 1000 } };
    const rates = { input: "3.000000000000", output: fixture.rates.output };
    const band = { after: 97531, rates };
    const item = { ...fixture, official: null, base_only: true, bands: [band],
      base_reference: fixture.official, band_references: [{ after: band.after, reference }] };
    const parsed = parsePublicModels([item])[0]!;
    expect(parsed.terms).toEqual({ ...fixture.rates, bands: item.bands });
    expect(parsed.band_references).toEqual(item.band_references);
    expect(parsed.baseOnly).toBeUndefined();
    for (const extra of [
      { base_only: undefined }, { bands: [] }, { bands: [band, band] }, { bands: [{ ...band, after: 0 }] },
      { bands: [{ ...band, rates: { ...rates, cached: rates.input } }] },
      { bands: [{ ...band, rates: { input: rates.input } }] },
      { bands: [{ ...band, rates: { ...rates, input: "3" } }] },
      { band_references: [{ after: 100000, reference }] },
      { band_references: [{ after: band.after, reference: fixture.official }] },
    ]) expect(() => parsePublicModels([{ ...item, ...extra }])).toThrow();
  });

  test("public retail terms and the customer tariff agree, including sparse cache bands", () => {
    const rates = { ...fixture.rates, cached: "0.010000000000" };
    const terms = { ...rates, long: "0.5", bands: [
      { after: 12345, rates: { cached: "0", input: "4" } },
      { after: 67890, rates: { short: "0.25" } },
    ] };
    const item = { ...fixture, protocol: "responses", official: null, terms, base_only: true,
      bands: [
        { after: 12345, rates: { ...fixture.rates, input: "4.000000000000" } },
        { after: 67890, rates: fixture.rates },
      ] };
    const guest = parsePublicModels([item])[0]!;
    const customer = parseListings([{ ...item, rates }])[0]!;
    expect(guest.protocol).toBe(customer.protocol);
    expect(guest.terms).toEqual(customer.terms);
    expect(guest.terms?.bands?.[0]?.rates.cached).toBe("0.000000000000");
    for (const extra of [
      { protocol: undefined }, { protocol: "other" }, { terms: undefined },
      { terms: { ...terms, cached: undefined } }, { terms: { ...terms, short: "-1" } },
      { terms: { ...terms, cost: "10" } }, { terms: { ...terms, input: "5" } },
      { terms: rates }, { bands: undefined },
      { bands: [{ ...item.bands[0], after: 12344 }, item.bands[1]] },
      { bands: [item.bands[0], { after: 67890, rates: item.bands[0]!.rates }] },
    ]) expect(() => parsePublicModels([{ ...item, ...extra }])).toThrow();
  });

  test("preserve order, zero, and exact decimal strings without filling missing comparisons", () => {
    const plain = { ...fixture, model: "fixture-other", official: null };
    expect(parsePublicModels([fixture, plain])).toEqual([fixture, plain]);
    expect(parsePublicModels([])).toEqual([]);
  });

  test("accepts the full paid catalog in server order, including unknown companies", () => {
    const items = Array.from({ length: 128 }, (_, i) => ({
      ...fixture, model: `fixture-${i}`, publisher: i % 2 ? null : "openai",
    }));
    expect(parsePublicModelCatalog({ items, has_more: false })).toEqual({ items, hasMore: false });
    expect(() => parsePublicModelCatalog({ items, has_more: true })).toThrow();
    expect(() => parsePublicModels([...items, fixture])).toThrow();
    expect(() => parsePublicModels([...items.slice(0, -1), items[0]])).toThrow();
  });

  test("reads earlier previews without guessing a publisher from the model name", () => {
    const { publisher, ...legacy } = fixture;
    const items = Array.from({ length: 4 }, (_, i) => ({ ...legacy, model: `openai-${i}` }));
    expect(parsePublicModelCatalog({ items }).items[0]?.publisher).toBeNull();
    expect(parsePublicModelCatalog({ items, has_more: true }).hasMore).toBe(true);
    expect(() => parsePublicModelCatalog({ items: items.slice(1), has_more: true })).toThrow();
    expect(() => parsePublicModelCatalog({ items: [fixture, ...items.slice(1)], has_more: true })).toThrow();
    expect(() => parsePublicModelCatalog({ items: [], has_more: true })).toThrow();
    expect(() => parsePublicModelCatalog({ items, has_more: "true" })).toThrow();
  });

  test("reject duplicate, unsafe or malformed projections", () => {
    for (const payload of [
      [fixture, fixture],
      [{ ...fixture, publisher: "other" }],
      [{ ...fixture, publisher: "not a publisher" }],
      [{ ...fixture, publisher: false }],
      [{ ...fixture, base_only: true }],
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
