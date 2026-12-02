import { isHostedModelId } from "../../../../shared/frontend/hostedModels";
import { exactPrices, type Prices } from "./catalog";
import { control, csrfText, record } from "./control";

const reasons = ["missing_reference", "outside_pool", "missing_cache_read", "unchanged"] as const;
const publicationStates = ["ready", "already_live", "pending_change", "notice_required", "supply_required"] as const;
export type SkipPriceDraft = typeof reasons[number];
export type PricePublicationStatus = typeof publicationStates[number];
export type PriceDraftRow = { model: string; variant?: { id: string; label: string } } & (
  { rates: Prices; replaces_draft: boolean; below_cost: boolean; keeps_cache_read: boolean;
    save_draft: boolean; publication: PricePublicationStatus } | { reason: SkipPriceDraft }
);
export type PriceDraftQuote = { revision: string; rows: PriceDraftRow[] };
export type PriceDraftActions = {
  preview: (publisher: string, discount: number) => Promise<PriceDraftQuote>;
  save: (publisher: string, discount: number, revision: string) => Promise<number>;
  publish: (publisher: string, discount: number, revision: string) => Promise<number>;
  blocked?: boolean;
};

const path = "admin/pools/model-price-drafts";
const invalid = (): never => { throw new Error("Invalid price draft response"); };
const isBatchCount = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= 128;

export const canPublishPrice = (row: PriceDraftRow): row is Extract<PriceDraftRow, { rates: Prices }> =>
  "rates" in row && row.publication === "ready";

export function discountBasisPoints(raw: string) {
  const parts = /^([0-9]{1,3})(?:[.,]([0-9]{1,2}))?$/.exec(raw.trim());
  if (!parts) return null;
  const bps = Number(parts[1]) * 100 + Number((parts[2] ?? "").padEnd(2, "0"));
  return bps <= 10_000 ? bps : null;
}

export function parsePriceDraftQuote(raw: Record<string, unknown>): PriceDraftQuote {
  const { revision, rows } = raw;
  if (typeof revision !== "string" || !csrfText.test(revision) || !Array.isArray(rows) || rows.length > 128) return invalid();
  const parsed = rows.map((item): PriceDraftRow => {
    if (!record(item) || !isHostedModelId(item.model)) return invalid();
    const { model, reason, replaces_draft, below_cost, keeps_cache_read, save_draft, publication } = item;
    if (reasons.some(value => value === reason) && Object.keys(item).length === 2) return { model, reason: reason as SkipPriceDraft };
    if (typeof replaces_draft !== "boolean" || typeof below_cost !== "boolean" || typeof keeps_cache_read !== "boolean"
      || typeof save_draft !== "boolean" || !publicationStates.some(state => state === publication)
      || Object.keys(item).length !== 7) return invalid();
    return { model, rates: exactPrices(item.rates), replaces_draft, below_cost, keeps_cache_read,
      save_draft, publication: publication as PricePublicationStatus };
  });
  if (new Set(parsed.map(item => item.model)).size !== parsed.length) return invalid();
  return { revision, rows: parsed };
}

function post(endpoint: string, csrf: string, body: object) {
  return control(endpoint, {
    method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify(body),
  });
}

export async function previewPriceDrafts(csrf: string, publisher: string, discount_bps: number) {
  return parsePriceDraftQuote(await post(`${path}/preview`, csrf, { publisher, discount_bps }));
}

export async function savePriceDrafts(csrf: string, publisher: string, discount_bps: number, expected_revision: string) {
  const { saved } = await post(path, csrf, { publisher, discount_bps, expected_revision });
  if (!isBatchCount(saved)) return invalid();
  return saved;
}

export async function publishPriceDrafts(csrf: string, publisher: string, discount_bps: number, expected_revision: string) {
  const { published } = await post(`${path}/publish`, csrf, { publisher, discount_bps, expected_revision });
  if (!isBatchCount(published)) return invalid();
  return published;
}
