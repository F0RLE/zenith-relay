import { isHostedModelId } from "../../../../shared/frontend/hostedModels";
import { publicationRevision, publicationTime, textRate } from "./catalog";
import { control, record } from "./control";
import { publicHttpsUrl } from "./publicConfig";
import { higherRate } from "../features/models/retailRate";

type Pair<T> = { input: T; output: T };
export interface PublicModelPrice {
  model: string;
  rates: Pair<string>;
  revision: string;
  effective_at_s: number;
  official: (Pair<string> & { source: string; discount_tenths: Pair<number | null> }) | null;
}

const invalid = (): never => { throw new Error("Invalid public catalog"); };

function prices(row: Record<string, unknown>): Pair<string> {
  const { input, output } = row;
  if (typeof input !== "string" || typeof output !== "string" || textRate(input) !== input || textRate(output) !== output) return invalid();
  return { input, output };
}

function official(v: unknown, rates: Pair<string>): PublicModelPrice["official"] {
  if (v === null) return null;
  if (!record(v) || !record(v.discount_tenths)) return invalid();
  const reference = prices(v), values = v.discount_tenths;
  const discount = (side: keyof typeof rates) => {
    const amount = values[side];
    if (amount === null) return null;
    if (typeof amount !== "number" || !Number.isInteger(amount) || amount < 1 || amount > 1000 || !higherRate(reference[side], rates[side])
      || (amount === 1000) !== (rates[side] === "0.000000000000")) return invalid();
    return amount;
  };
  return { ...reference, source: publicHttpsUrl(v.source), discount_tenths: { input: discount("input"), output: discount("output") } };
}

export function parsePublicModels(value: unknown): PublicModelPrice[] {
  if (!Array.isArray(value) || value.length > 4) return invalid();
  const rows = value.map((row): PublicModelPrice => {
    if (!record(row) || !isHostedModelId(row.model) || !record(row.rates) || !publicationRevision(row.revision) || !publicationTime(row.effective_at_s)) return invalid();
    const rates = prices(row.rates);
    return { model: row.model, rates, revision: row.revision, effective_at_s: row.effective_at_s, official: official(row.official, rates) };
  });
  return new Set(rows.map(row => row.model)).size === rows.length ? rows : invalid();
}

export function parsePublicModelCatalog(value: unknown) {
  if (!record(value)) return invalid();
  const items = parsePublicModels(value.items);
  const hasMore = value.has_more;
  if (hasMore !== undefined && (typeof hasMore !== "boolean" || (hasMore && items.length !== 4))) return invalid();
  return { items, hasMore: hasMore === true };
}

export async function readPublicModels(signal: AbortSignal) {
  return parsePublicModelCatalog(await control("public/models", { credentials: "omit", signal }));
}
