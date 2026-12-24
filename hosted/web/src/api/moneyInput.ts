import { parseUsdInput } from "@shared/formatting/moneyInput";

export { formatMicroUsdInput } from "@shared/formatting/moneyInput";
export const microUsdPerCent = 10_000n;

export function parseCreditInput(text: string): bigint | null {
  return parseUsdInput(text, /^(\d{1,5})(?:[.,](\d{0,2}))?$/);
}

export function parseMicroUsdInput(text: string): bigint | null {
  return parseUsdInput(text, /^(\d{1,13})(?:[.,](\d{1,6}))?$/);
}
