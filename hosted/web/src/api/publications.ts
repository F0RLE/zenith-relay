import { isHostedModelId } from "../../../../shared/frontend/hostedModels";
import { exactPrices, parseScheduledChange, publicationRevision, publicationTime, type Prices, type ScheduledChange } from "./catalog";
import { control, record, uuidText } from "./control";
import { postOwnerOperation } from "./ownerSession";

type Announcement = { effective_at_s: number; scope_id: string; reason: string };
export type PublicationChange =
  | Announcement & { action: "price"; rates: Prices; review_revision: string }
  | Announcement & { action: "withdraw" }
  | { action: "cancel"; plan_id: string };
export type PublicationCommand = {
  operation_id: string; model: string; expected_revision: string; change: PublicationChange;
};
type Pending = ScheduledChange & { id: string; reason: string; recipients: number; due: boolean };
type Impact = { workspaces: number; keys: number; reserved: number; holds: number };
export interface ModelPublication {
  model: string; revision: string; enabled: boolean; scope_id: string | null; rates: Prices; pending: Pending | null; impact: Impact;
}
const path = "admin/pools/model-publications";
const invalid = (): never => { throw new Error("Invalid model publication"); };
const count = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const uuid = (v: unknown): v is string => typeof v === "string" && v.length === 36 && uuidText.test(v);
export const publicationReason = (v: string) => v.trim() === v && v !== "" && [...v].length <= 160 && !/\p{Cc}/u.test(v);

function pending(v: unknown): Pending | null {
  if (v === null) return null;
  if (!record(v) || !uuid(v.id) || typeof v.reason !== "string" || !publicationReason(v.reason)
    || !count(v.recipients) || v.recipients > 16 || typeof v.due !== "boolean") return invalid();
  return { ...parseScheduledChange(v), id: v.id, reason: v.reason, recipients: v.recipients, due: v.due };
}

export function parsePublications(raw: Record<string, unknown>) {
  if (!publicationTime(raw.earliest_effective_at_s) || !Array.isArray(raw.items) || raw.items.length > 160) return invalid();
  const models = new Map<string, ModelPublication>();
  for (const v of raw.items) {
    if (!record(v) || !isHostedModelId(v.model) || !publicationRevision(v.revision) || typeof v.enabled !== "boolean"
      || !(v.scope_id === null || uuid(v.scope_id))
      || !record(v.impact) || models.has(v.model)) return invalid();
    const { workspaces, keys, reserved, holds } = v.impact;
    if (!count(workspaces) || workspaces > 16 || !count(keys) || !count(reserved) || !count(holds) || reserved > holds) return invalid();
    models.set(v.model, {
      model: v.model, revision: v.revision, enabled: v.enabled, scope_id: v.scope_id, rates: exactPrices(v.rates), pending: pending(v.pending),
      impact: { workspaces, keys, reserved, holds },
    });
  }
  return { earliest: raw.earliest_effective_at_s, models };
}

export async function readPublications() {
  return parsePublications(await control(path));
}

export function changePublication(csrf: string, command: PublicationCommand) {
  return postOwnerOperation(path, csrf, command);
}

export function readPublicationReceipt(csrf: string, command: PublicationCommand) {
  return postOwnerOperation(`${path}/receipt`, csrf, command);
}
