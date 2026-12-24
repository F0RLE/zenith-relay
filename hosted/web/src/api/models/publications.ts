import { isHostedModelId } from "@shared/hosted/hostedModels";
import { exactPrices, isTextProtocol, listingTerms, parseScheduledChange, publicationRevision, publicationTime,
  type Prices, type PriceTiming, type Rule, type ScheduledChange, type SupplierTerms } from "./catalog";
import { control, isUuid, record } from "../control";
import { postOwnerOperation } from "../owner/ownerSession";
type Pending = ScheduledChange & { id: string; reason: string; recipients: number; due: boolean };
type Impact = { workspaces: number; keys: number; reserved: number; holds: number };
export interface ModelPublication {
  model: string; revision: string; enabled: boolean; scope_id: string | null; rates: Prices; pending: Pending | null; impact: Impact;
  protocol?: Rule["wire"]; terms?: SupplierTerms;
}
const path = "admin/pools/model-publications";
const invalid = (): never => { throw new Error("Invalid model publication"); };
const count = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const publicationReason = (v: string) => v.trim() === v && v !== "" && [...v].length <= 160 && !/\p{Cc}/u.test(v);

function pending(v: unknown): Pending | null {
  if (v === null) return null;
  if (!record(v) || !isUuid(v.id) || typeof v.reason !== "string" || !publicationReason(v.reason)
    || !count(v.recipients) || typeof v.due !== "boolean") return invalid();
  return { ...parseScheduledChange(v), id: v.id, reason: v.reason, recipients: v.recipients, due: v.due };
}

export function parsePublications(raw: Record<string, unknown>) {
  if (!publicationTime(raw.earliest_effective_at_s) || !Array.isArray(raw.items) || raw.items.length > 160) return invalid();
  const models = new Map<string, ModelPublication>();
  for (const v of raw.items) {
    if (!record(v) || !isHostedModelId(v.model) || !publicationRevision(v.revision) || typeof v.enabled !== "boolean"
      || !(v.scope_id === null || isUuid(v.scope_id))
      || !record(v.impact) || models.has(v.model)) return invalid();
    const { workspaces, keys, reserved, holds } = v.impact;
    if (!count(workspaces) || !count(keys) || !count(reserved) || !count(holds) || reserved > holds) return invalid();
    const rates = exactPrices(v.rates);
    if (v.terms !== undefined && !isTextProtocol(v.protocol)) return invalid();
    models.set(v.model, {
      model: v.model, revision: v.revision, enabled: v.enabled, scope_id: v.scope_id, rates, pending: pending(v.pending),
      ...(isTextProtocol(v.protocol) && { protocol: v.protocol, terms: listingTerms(v.terms, rates) }),
      impact: { workspaces, keys, reserved, holds },
    });
  }
  return { earliest: raw.earliest_effective_at_s, models };
}

export async function readPublications(signal?: AbortSignal) {
  return parsePublications(await control(path, signal ? { signal } : undefined));
}

export function cancelPublication(csrf: string, operationId: string, model: string, plan: { id: string; revision: string }) {
  return postOwnerOperation(path, csrf, {
    model, expected_revision: plan.revision, operation_id: operationId, change: { action: "cancel", plan_id: plan.id },
  });
}

export function retimePrice(csrf: string, operationId: string, publication: ModelPublication, timing: PriceTiming) {
  if (publication.pending?.action !== "price") return invalid();
  return postOwnerOperation(path, csrf, {
    model: publication.model, expected_revision: publication.revision, operation_id: operationId,
    change: { action: "retime", plan_id: publication.pending.id, timing },
  });
}
