import { isHostedModelId } from "@shared/hosted/hostedModels";
import { control, isUnixSeconds, isUuid, record } from "../control";
import { parseIdCursorPage } from "../cursorPage";
import { parseRequestTokenTotal } from "./usageMetrics";
import { parseNonnegativeI64 } from "../wireDecimal";

const invalidHistory = "Invalid history response";
const fail = (): never => { throw new Error(invalidHistory); };
const id = (v: unknown) => isUuid(v) ? v : fail();
const seconds = (v: unknown) => isUnixSeconds(v) ? v : fail();
const amount = (v: unknown) => parseNonnegativeI64(v) ?? fail();
const optional = (v: unknown) => v === null ? null : amount(v);
const member = <T extends string>(v: unknown, values: readonly T[]): T => values.includes(v as T) ? v as T : fail();
const states = ["reserved","dispatched","completed","incomplete","failed","uncertain"] as const;
const bases = ["provider_final","provider_partial","not_sent","policy_waiver"] as const;

function readCredit(v: unknown) {
  if (v === null) return null;
  if (!record(v)) return fail();
  const value = amount(v.amount_micro_usd);
  if (value === 0n) return fail();
  return { amount: value, id: id(v.wallet_receipt_id) };
}

export function readReceipt(v: unknown) {
  if (!record(v) || !isHostedModelId(v.model)
    || v.currency !== "USD" || v.precision !== 6) return fail();
  const tariff=amount(v.tariff_revision);
  if (tariff===0n) return fail();
  const input=optional(v.input_tokens), output=optional(v.output_tokens), cached=optional(v.cached_tokens);
  const total = v.total_tokens === null ? null : parseRequestTokenTotal(v.total_tokens) ?? fail();
  const charge=optional(v.charge_micro_usd), hold=amount(v.hold_micro_usd);
  const accounting=member(v.accounting,["held","pending","settled","released"] as const);
  const status=member(v.execution,states);
  const receipt=v.wallet_receipt_id === null ? null : id(v.wallet_receipt_id);
  const basis=v.basis === null ? null : member(v.basis,bases);
  const credit=readCredit(v.credit);
  const image=v.operation === "image_generation" || v.operation === "image_edit";
  if (image ? (input !== null || output !== null || cached !== null || credit !== null
    || v.image_count !== (status === "completed" ? 1 : null)
    || (status === "completed" && (accounting !== "settled" || charge !== hold || basis !== "provider_final")))
    : v.operation !== undefined || v.image_count !== undefined) return fail();
  if ((charge === null) !== (accounting === "held" || accounting === "pending") || (charge === null) !== (receipt === null)
    || (charge === null) !== (basis === null) || (charge !== null && charge>hold)
    || (accounting==="released" && charge!==0n)
    || (accounting==="released") !== (basis==="not_sent" || basis==="policy_waiver")
    || (basis==="not_sent" && status!=="failed")
    || total !== (input===null || output===null ? null : input+output)
    || (credit && (basis !== "provider_partial" || charge === null || credit.amount > charge || credit.id === receipt))
    || (cached !== null && (input === null || cached>input))) return fail();
  return { kind:"usage" as const,id:id(v.request_id),keyId:id(v.key_id),model:v.model,at:seconds(v.started_at_s),status,
    input,output,cached,total,hold,charge,accounting,basis,receipt,tariff,credit,
    image: image ? { count: status === "completed" ? 1 : null } : null };
}
export function readWalletEntry(v: unknown) {
  if (!record(v)) return fail();
  const type=member(v.kind,["payment_credit","request_hold","request_close","request_credit",
    "refund_hold","refund_paid","refund_release","referral_welcome","referral_transfer","referral_reversal"] as const);
  const value=amount(v.amount_micro_usd);
  const refund = type.startsWith("refund_");
  if (type.startsWith("request_") !== (v.request_id !== null) || refund !== (v.refund_id !== null)
    || (type === "request_credit" && value===0n) || (refund && (value === 0n || value % 10000n !== 0n))) return fail();
  return { kind:"wallet" as const,id:id(v.id),at:seconds(v.posted_at_s),type,amount:value,
    requestId:v.request_id===null?null:id(v.request_id), refundId:v.refund_id===null?null:id(v.refund_id) };
}
export async function readWalletReceipt(id: string, signal?: AbortSignal) {
  const data = await control("wallet/entries?" + new URLSearchParams({ id }), signal ? { signal } : {});
  const page = parseIdCursorPage(data.items, data.next_before, readWalletEntry, invalidHistory);
  const [entry] = page.items;
  if (page.next !== null || page.items.length > 1 || (entry && entry.id !== id)) return fail();
  return { entry };
}
