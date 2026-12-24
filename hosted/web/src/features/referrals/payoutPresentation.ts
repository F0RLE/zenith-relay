import type { Payout, PayoutState } from "@/api/customer/customerReferrals";
import type { Locale } from "@/i18n/catalog";
import type { MessageKey, Translator } from "@/i18n/types";
import { formatInteger, formatUsd } from "@/i18n/values";

export const payoutLabels = {
  requested: "referral.payoutRequested", processing: "referral.payoutProcessing", paid: "referral.payoutPaid",
  declined: "referral.payoutDeclined", failed: "referral.payoutFailed",
} as const satisfies Record<PayoutState, MessageKey>;

export const payoutTabs = [["current", "referral.current"], ["paid", "referral.paid"]] as const;

export function formatAssetAmount(atoms: bigint, decimals: number, asset: string, locale: Locale) {
  const unit = 10n ** BigInt(decimals);
  const whole = formatInteger(atoms / unit, locale);
  if (!decimals) return `${whole} ${asset}`;
  const decimalsText = (atoms % unit).toString().padStart(decimals, "0").replace(/0+$/, "").padEnd(Math.min(decimals, 2), "0");
  const separator = new Intl.NumberFormat(locale).formatToParts(1.1).find(part => part.type === "decimal")!.value;
  return `${whole}${separator}${decimalsText} ${asset}`;
}

export function payoutAmount(p: Payout, locale: Locale) {
  return p.wallet ? formatAssetAmount(p.wallet.atoms, p.wallet.decimals, p.wallet.asset, locale) : formatUsd(p.amount - p.fee, locale);
}

export function payoutNetwork(p: Payout, t: Translator) {
  return p.wallet?.network ?? t(p.method === "card" ? "referral.card" : "referral.usdt");
}
