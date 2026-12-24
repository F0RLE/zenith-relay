import { control, record } from "../control";
import { parsePayout, referralId, type PayoutTab } from "../customer/customerReferrals";
import { confirmPaymentAction } from "./ownerSession";

export const referralPageSize = 16;

export async function readOwnerReferrals(tab: PayoutTab, page: number, signal: AbortSignal) {
  const { count, payouts } = await control(`admin/referrals?paid=${tab === "paid"}&page=${page - 1}`, { signal });
  if (!Array.isArray(payouts) || payouts.length > referralPageSize
    || typeof count !== "number" || !Number.isSafeInteger(count) || count < payouts.length)
    throw new Error("Invalid payout queue");
  return {
    count,
    payouts: payouts.map(p => {
      if (!record(p)) throw new Error("Invalid payout");
      const payout = parsePayout(p);
      const { recipient_name: recipient } = p;
      if ((tab === "paid") !== (payout.state === "paid")
        || (recipient !== null && (typeof recipient !== "string" || [...recipient].length > 64))) throw new Error("Invalid payout details");
      return { ...payout, workspace: referralId(p.workspace_id), recipient,
        destination: p.destination_ref === null ? null : referralId(p.destination_ref) };
    }),
  };
}

export type OwnerReferralsData = Awaited<ReturnType<typeof readOwnerReferrals>>;

export type ReferralOwnerCommand =
  | { action: "start" | "decline" | "failed"; target: string }
  | { action: "paid"; target: string; reference: string };

export function changeReferrals(csrf: string, command: ReferralOwnerCommand, operation_id: string) {
  return confirmPaymentAction("admin/referrals", csrf, { ...command, operation_id });
}
