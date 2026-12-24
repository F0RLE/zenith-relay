import {
  isTextProtocol, parseCatalogIdentity, parseCatalogItems, parsePriceBands, parseSupplierTerms, parseTariffComparisons,
  publicationRevision, publicationTime, type CatalogIdentity, type Listing, type SupplierTerms,
} from "../models/catalog";
import { exactPricePair, type PricePair, type PublishedComparisons } from "../models/priceComparison";
import { control, record } from "../control";

export interface PublicModelPrice extends CatalogIdentity, PublishedComparisons {
  rates: PricePair<string>;
  protocol?: Listing["protocol"];
  terms?: SupplierTerms;
  revision: string;
  effective_at_s: number;
  baseOnly?: true;
}

const invalid = (): never => { throw new Error("Invalid public catalog"); };

export function parsePublicModels(value: unknown): PublicModelPrice[] {
  return parseCatalogItems<PublicModelPrice>(value, row => {
    if (!record(row.rates) || !publicationRevision(row.revision) || !publicationTime(row.effective_at_s)) return invalid();
    if (row.official === undefined || row.base_only !== undefined && row.base_only !== true) return invalid();
    const identity = parseCatalogIdentity({ model: row.model, publisher: row.publisher ?? null });
    const rates = exactPricePair(row.rates);
    const bands = row.bands === undefined ? undefined : parsePriceBands(row.bands, pair => {
      if (Object.keys(pair).length !== 2) return invalid();
      return exactPricePair(pair);
    });
    if (bands && (!bands.length || row.base_only !== true)) return invalid();
    // Pair-only servers have no cache quote. Never fill it from a reference price.
    let terms: SupplierTerms | undefined = bands && { ...rates, bands };
    let protocol: Listing["protocol"] | undefined;
    if (row.terms !== undefined || row.protocol !== undefined) {
      if (!isTextProtocol(row.protocol)) return invalid();
      protocol = row.protocol;
      terms = parseSupplierTerms(row.terms);
      if (terms.input !== rates.input || terms.output !== rates.output
        || terms.bands?.length !== bands?.length || Boolean(bands) !== Boolean(row.base_only)) return invalid();
      for (const [index, band] of (terms.bands ?? []).entries()) {
        const pair = bands?.[index];
        if (pair?.after !== band.after || pair.rates.input !== (band.rates.input ?? rates.input)
          || pair.rates.output !== (band.rates.output ?? rates.output)) return invalid();
      }
    }
    return { ...identity, rates, revision: row.revision, effective_at_s: row.effective_at_s,
      ...parseTariffComparisons(row, rates, terms, row.base_only === true),
      ...(terms && { terms }), ...(protocol && { protocol }),
      ...(!bands && row.base_only === true && { baseOnly: true }) };
  }, row => row.model);
}

export function parsePublicModelCatalog(value: unknown) {
  if (!record(value)) return invalid();
  const items = parsePublicModels(value.items);
  const hasMore = value.has_more;
  if (hasMore !== undefined && typeof hasMore !== "boolean") return invalid();
  // Only the old four-row preview could advertise a continuation.
  if (hasMore && (items.length !== 4 || items.some(item => item.publisher !== null))) return invalid();
  return { items, hasMore: hasMore === true };
}

export async function readPublicModels(signal: AbortSignal) {
  return parsePublicModelCatalog(await control("public/models", { credentials: "omit", signal }));
}
