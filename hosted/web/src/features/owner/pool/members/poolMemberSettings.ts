import { parseMicroUsdInput } from "@/api/moneyInput";

/** Exact USD-to-microUSD conversion; empty means unknown, not a free account. */
export function parseMemberPurchaseCost(text: string): number | null | undefined {
  const value = text.trim();
  if (!value) return null;
  const amount = parseMicroUsdInput(value.replace(/^0+(?=\d)/, ""));
  if (amount === null) return undefined;
  const cost = Number(amount);
  return validPurchaseCost(cost) ? cost : undefined;
}

function validPurchaseCost(cost: number): boolean {
  return Number.isSafeInteger(cost) && cost >= 0 && cost <= 1_000_000_000_000;
}
