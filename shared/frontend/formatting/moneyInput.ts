const microUsdPerDollar = 1_000_000n;

/** The field pattern captures unsigned whole dollars and up to six fractional digits. */
export function parseUsdInput(text: string, pattern: RegExp): bigint | null {
  const match = pattern.exec(text.trim());
  return match ? BigInt(match[1]!) * microUsdPerDollar + BigInt((match[2] ?? "").padEnd(6, "0")) : null;
}

export function formatMicroUsdInput(amount: bigint, minFractionDigits = 0): string {
  const fraction = (amount % microUsdPerDollar).toString().padStart(6, "0").replace(/0+$/, "").padEnd(minFractionDigits, "0");
  return `${amount / microUsdPerDollar}${fraction ? `.${fraction}` : ""}`;
}
