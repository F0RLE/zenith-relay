import { components } from "../../api/catalog";
import type { PriceDraftRow } from "../../api/priceDrafts";
import type { ModelRates } from "../models/model";
import { canonicalRetailRate } from "../models/retailRate";

type PreviewBasis = {
  model: string; key: string; admitted: boolean; official: ModelRates | undefined;
  variant?: PriceDraftRow["variant"];
  draft: ModelRates | undefined; current: ModelRates; published: boolean; supplyReady: boolean; pending: boolean;
};

const keys = { input: "input", cached: "cacheRead", output: "output" } as const;
function discounted(rate: string, bps: number) {
  const units = BigInt(rate.replace(".", "")) * BigInt(10_000 - bps);
  const result = ((units + 9_999n) / 10_000n).toString().padStart(13, "0");
  return `${result.slice(0, -12)}.${result.slice(-12)}`;
}

export function planPreviewPriceDrafts(publisher: string, bps: number, models: PreviewBasis[]) {
  const changes: Record<string, ModelRates> = Object.create(null);
  const rows = models.map((item): PriceDraftRow => {
    const { model, variant, official, draft, current, published, pending, supplyReady } = item;
    const target = variant ? { model, variant } : { model };
    const officialInput = canonicalRetailRate(official?.input), officialOutput = canonicalRetailRate(official?.output);
    if (officialInput === null || officialOutput === null) return { ...target, reason: "missing_reference" };
    if (!item.admitted) return { ...target, reason: "outside_pool" };
    const prior = draft ?? (published ? current : undefined);
    const referenceCache = canonicalRetailRate(official?.cacheRead);
    const cached = referenceCache !== null ? discounted(referenceCache, bps) : canonicalRetailRate(prior?.cacheRead);
    if (cached === null) return { ...target, reason: "missing_cache_read" };
    const rates = { input: discounted(officialInput, bps), output: discounted(officialOutput, bps), cached };
    const save_draft = components.some(k => rates[k] !== canonicalRetailRate(prior?.[keys[k]]));
    const increases = components.some(k => {
      const live = canonicalRetailRate(current[keys[k]]);
      return live !== null && BigInt(rates[k].replace(".", "")) > BigInt(live.replace(".", ""));
    });
    const publication = pending ? "pending_change"
      : published && components.every(k => rates[k] === canonicalRetailRate(current[keys[k]])) ? "already_live"
      : increases ? "notice_required" : supplyReady ? "ready" : "supply_required";
    if (!save_draft && publication === "already_live") return { ...target, reason: "unchanged" };
    if (save_draft) changes[item.key] = { ...(draft ?? current), input: rates.input, output: rates.output, cacheRead: rates.cached };
    const replaces_draft = save_draft && !!draft && (!published || Object.keys(draft).some(k => {
      const key = k as keyof ModelRates;
      return canonicalRetailRate(draft[key]) !== canonicalRetailRate(current[key]);
    }));
    return { ...target, rates, replaces_draft, keeps_cache_read: referenceCache === null, below_cost: false, save_draft, publication };
  });
  return { changes, quote: { revision: JSON.stringify([publisher, bps, models]), rows } };
}
