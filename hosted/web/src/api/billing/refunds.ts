import { control, isUnixSeconds, isUuid as uuid, record } from "../control";
import { parseIdCursorPage } from "../cursorPage";
import { microUsdPerCent } from "../moneyInput";
import { confirmPaymentAction } from "../owner/ownerSession";
import { parseUnsignedDecimal } from "../wireDecimal";

export function refundAmount(v: unknown) {
  const n = parseUnsignedDecimal(v, 11, 10_000_000_000n);
  if (n === null || n % microUsdPerCent !== 0n) throw new Error("Invalid refund amount");
  return n;
}

export const refundLabels = {
  requested: "refund.requested", declined: "refund.declined", queued: "refund.queued",
  reconciling: "refund.reconciling", succeeded: "billing.refunded", failed: "refund.failed",
} as const;
type State = keyof typeof refundLabels;
export const refundIsOpen = (state: State) => state === "requested" || state === "queued" || state === "reconciling";

export function readRefund(v: unknown) {
  if (!record(v) || !uuid(v.id) || !uuid(v.payment_id) || typeof v.state !== "string" ||
    !Object.hasOwn(refundLabels, v.state) || !isUnixSeconds(v.requested_at_s))
    throw new Error("Invalid refund");
  const state = v.state as State, amount = refundAmount(v.amount_micro_usd);
  const posted = state === "succeeded" || state === "failed";
  if (!amount || (posted ? !uuid(v.receipt_id) : v.receipt_id !== null)) throw new Error("Invalid refund receipt");
  return { id: v.id, paymentId: v.payment_id, state, amount, at: v.requested_at_s, receipt: v.receipt_id as string | null };
}

const post = (path: string, csrf: string, body: object) => control(path, {
  method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf }, body: JSON.stringify(body),
});

export async function requestRefund(csrf: string, payment: string, operation: string, amount: bigint) {
  const response = await post(`payments/${payment}/refund-requests`, csrf, {
    operation_id: operation, amount_micro_usd: amount.toString(),
  });
  const result = readRefund(response.refund);
  if (result.paymentId !== payment || result.amount !== amount) throw new Error("Unexpected refund");
  return result;
}

export async function readRefundCases(paymentId: string | null, before?: string, signal?: AbortSignal) {
  const query = new URLSearchParams();
  if (paymentId) query.set("payment_id", paymentId);
  if (before) query.set("before", before);
  const v = await control("admin/payments?" + query, signal ? { signal } : {});
  const invalidPage = "Invalid refund page";
  const page = parseIdCursorPage(v.items, v.next_before, item => {
    if (!record(item) || typeof item.label !== "string" || !item.label || [...item.label].length > 64 || !uuid(item.workspace_id))
      throw new Error("Invalid payment case");
    return { ...readRefund(item), label: item.label, workspace: item.workspace_id };
  }, invalidPage);
  if (paymentId && page.items.some(item => item.paymentId !== paymentId)) throw new Error(invalidPage);
  return page;
}

export type RefundAction = "approve" | "decline";
export function reviewRefund(csrf: string, id: string, operation: string, action: RefundAction) {
  return confirmPaymentAction("admin/payments/refunds/" + id, csrf, {
    operation_id: operation, action, expected_state: "requested",
  });
}
