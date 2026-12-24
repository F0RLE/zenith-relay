import { priceComponents, priceRangeStarts } from "@shared/pricing/pricing";
import type { SupplierTerms } from "@/api/models/catalog";
import type { PriceAnnouncement } from "@/api/notices";
import { higherRate, modelRate } from "@/pricing/retailRate";
import { tariffRates } from "./supplierTerms";

export function priceThresholds(current?: SupplierTerms, next?: SupplierTerms) {
  return [current, next].flatMap(terms => terms?.bands?.map(band => band.after) ?? []);
}

// Notices list only changes. The catalog shows the complete tariff at the group selection.
export function priceChange(change: PriceAnnouncement, selectedAfter?: number) {
  const { previous_terms: previous, protocol } = change;
  const next = change.terms ?? change.rates;
  const edges = priceRangeStarts(priceThresholds(previous, change.terms));
  const bands = edges.flatMap((after, i) => {
    const end = edges[i + 1];
    if (selectedAfter !== undefined && (selectedAfter < after || (end !== undefined && selectedAfter >= end))) return [];
    const before = previous && tariffRates(previous, after, protocol);
    const future = tariffRates(next, after, protocol);
    const rows = priceComponents.flatMap(component => {
      const from = modelRate(before?.[component]), to = modelRate(future[component]);
      if (from === to && (selectedAfter === undefined || from === null)) return [];
      const direction = from === to ? "same" : from === null || to === null ? "unknown" : higherRate(to, from) ? "up" : "down";
      return [{ component, from, to, direction }];
    });
    return rows.length ? [{ after, end, rows }] : [];
  });
  const directions = new Set(bands.flatMap(band => band.rows.map(row => row.direction)));
  directions.delete("same");
  const trend = directions.size === 1 && directions.has("up") ? "up"
    : directions.size === 1 && directions.has("down") ? "down" : "mixed";
  return { ...change, bands, trend, ranged: edges.length > 1 };
}

export type PriceChange = ReturnType<typeof priceChange>;
