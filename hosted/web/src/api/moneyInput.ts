const microUsdPerDollar = 1_000_000n;
export const microUsdPerCent = 10_000n;

function parseUsdInput(text: string, pattern: RegExp): bigint | null {
  const match = pattern.exec(text.trim());
  return match ? BigInt(match[1]!) * microUsdPerDollar + BigInt((match[2] ?? "").padEnd(6, "0")) : null;
}

export function parseCreditInput(text: string): bigint | null {
  return parseUsdInput(text, /^(\d{1,5})(?:[.,](\d{0,2}))?$/);
}

export function parseMicroUsdInput(text: string): bigint | null {
  return parseUsdInput(text, /^(\d{1,13})(?:[.,](\d{1,6}))?$/);
}

export function formatMicroUsdInput(amount: bigint, minFractionDigits = 0): string {
  const fraction = (amount % microUsdPerDollar).toString().padStart(6, "0").replace(/0+$/, "").padEnd(minFractionDigits, "0");
  return `${amount / microUsdPerDollar}${fraction ? `.${fraction}` : ""}`;
}
