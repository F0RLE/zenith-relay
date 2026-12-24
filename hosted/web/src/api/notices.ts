import { isHostedModelId } from "@shared/hosted/hostedModels";
import { isTextProtocol, parseScheduledChange, parseSupplierTerms, publicationRevision, publicationTime, type Listing, type ScheduledChange, type SupplierTerms } from "./models/catalog";
import { control, isUuid, record } from "./control";
import { postOwnerOperation } from "./owner/ownerSession";

export type PriceAnnouncement = Extract<ScheduledChange, { action: "price" }> & {
  model: string; previous_terms?: SupplierTerms; protocol?: Listing["protocol"]; applied?: boolean;
};
type ModelChange = PriceAnnouncement | { model: string; action: "withdraw" | "cancel"; effective_at_s: number; rates: null };
export type ReferralEvent = "requested" | "processing" | "paid" | "declined" | "failed";
export type Notice = { id: string; title: string; message: string; editedAt?: number; suspendedModel?: string; modelChange?: ModelChange;
  referralEvent?: ReferralEvent; supplierCost?: { source: string; model: string } };
export type PublishedNotice = Notice & { publishedAt: number; read: boolean };
export type OwnerNotice = Notice & { revision: number; draftAt?: number; pendingPlan?: { id: string; revision: string } } & (
  { publishedAt: null; recipients: null } | { publishedAt: number; recipients: number });
export type NoticeCommand = { operation_id: string; expected_revision: number; command:
  | { action: "save" | "amend"; title: string; message: string }
  | { action: "publish" | "discard" | "retract" } };

export const noticeTitleLimit = 120;
export const noticeMessageLimit = 4000;

export function noticeFields(title: string, message: string) {
  const fields = { title: title.trim(), message: message.trim() };
  if (fields.title.length < 1 || fields.title.length > noticeTitleLimit || fields.message.length < 1 || fields.message.length > noticeMessageLimit
    || /[\u0000-\u001f\u007f-\u009f]/u.test(fields.title) || /[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/u.test(fields.message)) return;
  return fields;
}

function item(v: unknown): Notice {
  if (!record(v) || !isUuid(v.id)
    || typeof v.title !== "string" || typeof v.message !== "string" || !noticeFields(v.title, v.message))
    throw new Error("Invalid notification");
  const event = v.model_change, model = v.suspended_model;
  const notice = { id: v.id, title: v.title, message: v.message };
  if (v.edited_at_ms !== undefined) {
    if (!timestamp(v.edited_at_ms) || !timestamp(v.published_at_ms) || model !== undefined || event !== undefined)
      throw new Error("Invalid notification correction");
    return { ...notice, editedAt: v.edited_at_ms };
  }
  if (model !== undefined) {
    if (!isHostedModelId(model) || !timestamp(v.published_at_ms) || event !== undefined) throw new Error("Invalid model suspension notice");
    return { ...notice, suspendedModel: model };
  }
  if (event === undefined) return notice;
  if (!timestamp(v.published_at_ms) || !record(event) || !isHostedModelId(event.model)) throw new Error("Invalid model change notice");
  if (event.previous_terms !== undefined || event.protocol !== undefined || event.applied !== undefined || event.terms !== undefined) {
    const change = parseScheduledChange(event);
    if (change.action !== "price" || !change.terms || !isTextProtocol(event.protocol) || typeof event.applied !== "boolean")
      throw new Error("Invalid price announcement");
    return { ...notice, modelChange: { model: event.model, ...change, previous_terms: parseSupplierTerms(event.previous_terms),
      protocol: event.protocol, applied: event.applied } };
  }
  if (event.action === "cancel" && event.rates === null && publicationTime(event.effective_at_s))
    return { ...notice, modelChange: { model: event.model, action: "cancel", rates: null, effective_at_s: event.effective_at_s } };
  return { ...notice, modelChange: { model: event.model, ...parseScheduledChange(event) } };
}

function timestamp(v: unknown): v is number {
  return typeof v === "number" && Number.isSafeInteger(v) && v > 0 && v <= 8.64e15;
}

function items(data: Record<string, unknown>, max: number): unknown[] {
  if (!Array.isArray(data.items) || data.items.length > max) throw new Error("Invalid notification list");
  return data.items;
}

export function parseOwnerNotices(data: Record<string, unknown>): OwnerNotice[] {
  return items(data, 112).map(v => {
    if (!record(v) || typeof v.revision !== "number" || !Number.isInteger(v.revision) || v.revision < 1 || v.revision > 2147483647)
      throw new Error("Invalid notification revision");
    const draft = { ...item(v), revision: v.revision };
    const plan = v.pending_plan;
    if (v.published_at_ms === null && v.recipient_count === null && plan === undefined) {
      if (v.draft_at_ms !== undefined && !timestamp(v.draft_at_ms)) throw new Error("Invalid draft time");
      return { ...draft, publishedAt: null, recipients: null, ...(v.draft_at_ms && { draftAt: v.draft_at_ms }) };
    }
    let pendingPlan;
    if (plan !== undefined) {
      if (!record(plan) || !isUuid(plan.id) || !publicationRevision(plan.revision)
        || !draft.modelChange || draft.modelChange.action === "cancel" || (draft.modelChange.action === "price" && draft.modelChange.applied))
        throw new Error("Invalid pending publication");
      pendingPlan = { id: plan.id, revision: plan.revision };
    }
    if (timestamp(v.published_at_ms) && typeof v.recipient_count === "number"
      && Number.isSafeInteger(v.recipient_count) && v.recipient_count >= 1)
      return { ...draft, publishedAt: v.published_at_ms, recipients: v.recipient_count,
        ...(pendingPlan && { pendingPlan }) };
    throw new Error("Invalid publication");
  });
}

export async function ownerNotices(signal: AbortSignal) {
  return parseOwnerNotices(await control("admin/notifications", { signal }));
}

export function changeNotice(id: string, csrf: string, command: NoticeCommand) {
  return postOwnerOperation(`admin/notifications/${id}`, csrf, command);
}

export function parseCustomerNotices(data: Record<string, unknown>): PublishedNotice[] {
  return items(data, 96).map(v => {
    if (!record(v) || !timestamp(v.published_at_ms) || typeof v.read !== "boolean") throw new Error("Invalid inbox notification");
    if (v.referral_event !== undefined) {
      const event = v.referral_event;
      if (!isUuid(v.id) || (event !== "requested" && event !== "processing"
        && event !== "paid" && event !== "declined" && event !== "failed")) throw new Error("Invalid referral notification");
      return { id: v.id, title: "", message: "", referralEvent: event, publishedAt: v.published_at_ms, read: v.read };
    }
    return { ...item(v), publishedAt: v.published_at_ms, read: v.read };
  });
}

export async function customerNotices(signal: AbortSignal) {
  return parseCustomerNotices(await control("notifications", { signal }));
}

export function parseOwnerInbox(data: Record<string, unknown>): PublishedNotice[] {
  return items(data, 96).map(v => {
    if (!record(v) || !isUuid(v.id) || !timestamp(v.published_at_ms) || typeof v.read !== "boolean")
      throw new Error("Invalid owner notification");
    const notice = { id: v.id, title: "", message: "", publishedAt: v.published_at_ms, read: v.read };
    const cost = v.supplier_cost;
    if (cost === undefined && v.referral_event === "requested") return { ...notice, referralEvent: "requested" };
    if (v.referral_event !== undefined || !record(cost) || !isHostedModelId(cost.model)
      || typeof cost.source !== "string" || !cost.source.trim()) throw new Error("Invalid supplier notification");
    return { ...notice, supplierCost: { source: cost.source, model: cost.model } };
  });
}

export async function ownerInboxNotices(signal: AbortSignal) {
  return parseOwnerInbox(await control("admin/inbox", { signal }));
}

export async function markNoticesRead(csrf: string, ids: string[], owner = false) {
  const data = await control(owner ? "admin/inbox/read" : "notifications/read", {
    method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ ids }),
  });
  if (data.applied !== true) throw new Error("Reading notifications not acknowledged");
}
