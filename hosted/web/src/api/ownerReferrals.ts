import { control, record } from "./control";
import { parsePayout, payoutMethod, referralId, referralUnits, type PayoutMethod } from "./customerReferrals";
import { confirmPaymentAction } from "./ownerSession";

export async function readOwnerReferrals(signal?: AbortSignal) {
  const { methods, payouts } = await control("admin/referrals", signal ? { signal } : {});
  if (!Array.isArray(methods) || methods.length > 2 || !Array.isArray(payouts) || payouts.length > 32)
    throw new Error("Invalid program data");
  return {
    methods: methods.map(m => {
      if (!record(m) || typeof m.enabled !== "boolean") throw new Error("Invalid payout method");
      return { code: payoutMethod(m.code), enabled: m.enabled, fee: referralUnits(m.fee_micro_usd) };
    }),
    payouts: payouts.map(p => {
      if (!record(p)) throw new Error("Invalid payout");
      return { ...parsePayout(p), workspace: referralId(p.workspace_id), destination: referralId(p.destination_ref),
        reference: p.external_reference === null ? null : referralId(p.external_reference) };
    }),
  };
}

export type ReferralOwnerCommand =
  | { action: "method"; method: PayoutMethod; value: number }
  | { action: "destination"; method: PayoutMethod; target: string; reference?: string }
  | { action: "partner" | "promo" | "risk"; target: string; value: number }
  | { action: "start" | "decline" | "failed"; target: string }
  | { action: "paid"; target: string; reference: string };

export function changeReferrals(csrf: string, command: ReferralOwnerCommand, operation_id: string) {
  return confirmPaymentAction("admin/referrals", csrf, { ...command, operation_id });
}
