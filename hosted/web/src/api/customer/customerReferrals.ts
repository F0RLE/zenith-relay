import { control, isUnixSeconds, isUuid, record } from "../control";
import { maxI64, parseUnsignedDecimal } from "../wireDecimal";

export type PayoutState = "requested" | "processing" | "paid" | "declined" | "failed";
export type PayoutTab = "current" | "paid";
export type FeePayer = "operator" | "recipient";
type Asset = { asset: string; network: string; decimals: number; feePayer: FeePayer };
export type PayoutMethod = Asset & { code: string; rate: bigint; fee: bigint; revision: string };
export type PayoutWallet = Asset & { address: string; atoms: bigint };
export type Payout = {
  id: string; method: string; state: PayoutState; amount: bigint; fee: bigint; due: number;
  requested: number; changed: number | null; wallet: PayoutWallet | null; reference: string | null;
};
export const payoutMinimum = 50_000_000n;
export const payoutCentsUnit = 10_000n;
const methodCode = /^[a-z][a-z0-9-]{1,47}$/;
export const walletAddress = /^[a-zA-Z0-9][a-zA-Z0-9._:/-]{7,159}$/;
export const transferReference = walletAddress;
const quoteRevision = /^[a-f0-9]{64}$/;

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
  methods: PayoutMethod[];
  payouts: Payout[];
};

const count = (value: unknown): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
const invalid = (): never => { throw new Error("Invalid referral response"); };
export const referralUnits = (value: unknown) => parseUnsignedDecimal(value, 30) ?? invalid();
export const referralId = (value: unknown) => isUuid(value) ? value : invalid();
const time = (value: unknown) => isUnixSeconds(value) ? value : invalid();
const rate = (value: unknown) => count(value) && (value === 500 || (value >= 700 && value <= 1000)) ? value : invalid();

function parseAsset(v: Record<string, unknown>): Asset {
  const { asset, network, decimals, fee_payer: feePayer } = v;
  if (typeof asset !== "string" || !/^[A-Z][A-Z0-9]{1,11}$/.test(asset)
    || typeof network !== "string" || !/^[A-Za-z0-9][A-Za-z0-9 .()/_-]{0,39}$/.test(network)
    || !count(decimals) || decimals > 18 || (feePayer !== "operator" && feePayer !== "recipient")) return invalid();
  return { asset, network, decimals, feePayer };
}

function parsePayoutMethod(v: unknown): PayoutMethod {
  if (!record(v) || typeof v.code !== "string" || !methodCode.test(v.code) || ["api", "card", "usdt"].includes(v.code)
    || typeof v.revision !== "string" || !quoteRevision.test(v.revision)) return invalid();
  const rate = referralUnits(v.usd_per_asset_micro_usd), fee = referralUnits(v.fee_micro_usd);
  if (rate <= 0n || rate > maxI64 || fee >= payoutMinimum || fee % payoutCentsUnit !== 0n) return invalid();
  return { ...parseAsset(v), code: v.code, rate, fee, revision: v.revision };
}

function parseWallet(v: unknown): PayoutWallet {
  if (!record(v) || typeof v.address !== "string" || !walletAddress.test(v.address)) return invalid();
  const atoms = parseUnsignedDecimal(v.asset_amount_atomic, 38) ?? invalid();
  if (atoms <= 0n) return invalid();
  return { ...parseAsset(v), address: v.address, atoms };
}

export function parsePayout(v: unknown): Payout {
  if (!record(v)) return invalid();
  if (v.state !== "requested" && v.state !== "processing" && v.state !== "paid" &&
    v.state !== "declined" && v.state !== "failed") return invalid();
  const amount = referralUnits(v.amount_micro_usd), fee = referralUnits(v.fee_micro_usd);
  if (amount < payoutMinimum || amount > maxI64 || amount % payoutCentsUnit !== 0n
    || fee >= payoutMinimum || fee % payoutCentsUnit !== 0n) return invalid();
  const wallet = v.wallet === null ? null : parseWallet(v.wallet);
  const reference = v.external_reference;
  if (typeof v.method !== "string" || !methodCode.test(v.method)
    || (wallet === null) !== (v.method === "card" || v.method === "usdt") || v.method === "api"
    || (reference !== null && (typeof reference !== "string" || !transferReference.test(reference)))
    || (v.state === "paid") !== (reference !== null)) return invalid();
  return { id: referralId(v.id), method: v.method, state: v.state, amount, fee,
    due: time(v.due_at_s), requested: time(v.requested_at_s),
    changed: v.state_changed_at_s === null ? null : time(v.state_changed_at_s), wallet, reference };
}

export function parseCustomerReferrals(v: Record<string, unknown>): CustomerReferralsData {
  const { code, reward_bps: rewardBps, invited, funded, welcome, promo } = v;
  if (!(rewardBps === 0 || rewardBps === 500 || rewardBps === 700 || rewardBps === 1000) ||
    (code === null) !== (rewardBps === 0) || !count(invited) || !count(funded) || funded > invited ||
    typeof v.can_redeem !== "boolean" ||
    (welcome !== null && (!record(welcome) || typeof welcome.used !== "boolean")) ||
    (promo !== null && !record(promo)) ||
    !Array.isArray(v.payout_methods) || v.payout_methods.length > 32 ||
    !Array.isArray(v.payouts) || v.payouts.length > 16) return invalid();
  return {
    code: code === null ? null : referralId(code), rewardBps, invited, funded, earned: referralUnits(v.earned_micro_usd),
    pending: referralUnits(v.pending_micro_usd), available: referralUnits(v.available_micro_usd),
    reserved: referralUnits(v.reserved_micro_usd), offsetDue: referralUnits(v.offset_due_micro_usd), volume: referralUnits(v.volume_micro_usd),
    threshold: v.next_threshold_micro_usd === null ? null : referralUnits(v.next_threshold_micro_usd),
    nextRelease: v.next_release_at_s === null ? null : time(v.next_release_at_s), nextPayout: time(v.next_payout_at_s),
    canRedeem: v.can_redeem,
    welcome: welcome === null ? null : { rate: rate(welcome.bonus_bps), used: welcome.used as boolean },
    promo: promo === null ? null : { code: referralId(promo.code), rate: rate(promo.bonus_bps) },
    methods: v.payout_methods.map(parsePayoutMethod),
    payouts: v.payouts.map(parsePayout),
  };
}

export async function readCustomerReferrals(signal?: AbortSignal) {
  return parseCustomerReferrals(await control("account/referrals", signal ? { signal } : {}));
}

export type ReferralAction = { operation: string; amount: bigint } & (
  { kind: "api" } | { kind: "payout"; terms: PayoutMethod; due: number; address: string });

export function payoutAtoms(amount: bigint, method: PayoutMethod) {
  const net = amount - (method.feePayer === "recipient" ? method.fee : 0n);
  return net * 10n ** BigInt(method.decimals) / method.rate;
}

export async function applyReferralAction(csrf: string, action: ReferralAction) {
  const body = {
    operation_id: action.operation, amount_micro_usd: action.amount.toString(),
    ...(action.kind === "api" ? { method: "api", fee_micro_usd: "0", due_at_s: 0 } : {
      method: action.terms.code, terms_revision: action.terms.revision, due_at_s: action.due, address: action.address,
    }),
  };
  const data = await control("account/referrals/redeem", {
    method: "POST", headers: { "X-Relay-CSRF": csrf, "Content-Type": "application/json" }, body: JSON.stringify(body),
  });
  if (data.applied !== true) invalid();
}
