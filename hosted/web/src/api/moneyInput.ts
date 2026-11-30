const microUsdPerDollar = 1_000_000n;

export function parseMicroUsdInput(text: string): bigint | null {
  const match = /^(\d{1,13})(?:[.,](\d{1,6}))?$/.exec(text.trim());
  return match ? BigInt(match[1]!) * microUsdPerDollar + BigInt((match[2] ?? "").padEnd(6, "0")) : null;
}

export function formatMicroUsdInput(amount: bigint): string {
  const fraction = (amount % microUsdPerDollar).toString().padStart(6, "0").replace(/0+$/, "");
  return `${amount / microUsdPerDollar}${fraction ? `.${fraction}` : ""}`;
}
