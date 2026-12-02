import { control, isUnixSeconds, isUuid, record } from "./control";
import { parseUnsignedDecimal } from "./wireDecimal";

export type PayoutMethod = "card" | "usdt";
export type PayoutState = "requested" | "processing" | "paid" | "declined" | "failed";

export type CustomerReferralsData = {
  code: string | null;
  rewardBps: number;
  invited: number;
  funded: number;
  earned: bigint;
  pending: bigint;
  available: bigint;
  reserved: bigint;
  offsetDue: bigint;
  volume: bigint;
  threshold: bigint | null;
  nextRelease: number | null;
  nextPayout: number;
  canRedeem: boolean;
  welcome: { rate: number; used: boolean } | null;
  promo: { code: string; rate: number } | null;
  methods: { code: PayoutMethod; fee: bigint }[];
  payouts: ReturnType<typeof parsePayout>[];
};

const count = (value: unknown): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
const invalid = (): never => { throw new Error("Invalid referral response"); };
export const referralUnits = (value: unknown) => parseUnsignedDecimal(value, 30) ?? invalid();
export const payoutMethod = (value: unknown) => value === "card" || value === "usdt" ? value : invalid();
export const referralId = (value: unknown) => isUuid(value) ? value : invalid();
const time = (value: unknown) => isUnixSeconds(value) ? value : invalid();
const rate = (value: unknown) => count(value) && (value === 500 || (value >= 700 && value <= 1000)) ? value : invalid();

export function parsePayout(v: unknown) {
  if (!record(v)) return invalid();
  if (v.state !== "requested" && v.state !== "processing" && v.state !== "paid" &&
    v.state !== "declined" && v.state !== "failed") return invalid();
  const amount = referralUnits(v.amount_micro_usd), fee = referralUnits(v.fee_micro_usd);
  if (amount < 50_000_000n || amount % 10000n !== 0n || fee >= amount || fee % 10000n !== 0n) return invalid();
  return { id: referralId(v.id), method: payoutMethod(v.method), state: v.state as PayoutState, amount, fee, due: time(v.due_at_s) };
}

export function parseCustomerReferrals(v: Record<string, unknown>): CustomerReferralsData {
  const { code, reward_bps: rewardBps, invited, funded, welcome, promo } = v;
  if (!(rewardBps === 0 || rewardBps === 500 || rewardBps === 700 || rewardBps === 1000) ||
    (code === null) !== (rewardBps === 0) || !count(invited) || !count(funded) || funded > invited ||
    typeof v.can_redeem !== "boolean" ||
    (welcome !== null && (!record(welcome) || typeof welcome.used !== "boolean")) ||
    (promo !== null && !record(promo)) ||
    !Array.isArray(v.payout_methods) || v.payout_methods.length > 2 ||
    !Array.isArray(v.payouts) || v.payouts.length > 8) return invalid();
  return {
    code: code === null ? null : referralId(code), rewardBps, invited, funded, earned: referralUnits(v.earned_micro_usd),
    pending: referralUnits(v.pending_micro_usd), available: referralUnits(v.available_micro_usd),
    reserved: referralUnits(v.reserved_micro_usd), offsetDue: referralUnits(v.offset_due_micro_usd), volume: referralUnits(v.volume_micro_usd),
    threshold: v.next_threshold_micro_usd === null ? null : referralUnits(v.next_threshold_micro_usd),
    nextRelease: v.next_release_at_s === null ? null : time(v.next_release_at_s), nextPayout: time(v.next_payout_at_s),
    canRedeem: v.can_redeem,
    welcome: welcome === null ? null : { rate: rate(welcome.bonus_bps), used: welcome.used as boolean },
    promo: promo === null ? null : { code: referralId(promo.code), rate: rate(promo.bonus_bps) },
    methods: v.payout_methods.map(m => {
      if (!record(m)) return invalid();
      const fee = referralUnits(m.fee_micro_usd);
      if (fee >= 50_000_000n || fee % 10000n !== 0n) return invalid();
      return { code: payoutMethod(m.code), fee };
    }),
    payouts: v.payouts.map(parsePayout),
  };
}

export async function readCustomerReferrals(signal?: AbortSignal) {
  return parseCustomerReferrals(await control("account/referrals", signal ? { signal } : {}));
}

export type ReferralAction = {
  operation: string; amount: bigint; fee: bigint; due: number; method: "api" | PayoutMethod;
};

export async function applyReferralAction(csrf: string, action: ReferralAction) {
  const body = { operation_id: action.operation,
    amount_micro_usd: action.amount.toString(), method: action.method, fee_micro_usd: action.fee.toString(), due_at_s: action.due };
  const data = await control("account/referrals/redeem", {
    method: "POST", headers: { "X-Relay-CSRF": csrf, "Content-Type": "application/json" }, body: JSON.stringify(body),
  });
  if (data.applied !== true) invalid();
}
