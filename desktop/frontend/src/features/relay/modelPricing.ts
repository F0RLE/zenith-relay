import { formatMicroUsdInput, parseUsdInput } from "@shared/formatting/moneyInput";

const MAX_MODEL_PRICE_MICRO_USD_PER_MILLION = 1_000_000_000_000n;

export function formatEditableModelPrice(microUsd: number | null | undefined) {
  return microUsd != null && Number.isSafeInteger(microUsd) && microUsd >= 0
    ? formatMicroUsdInput(BigInt(microUsd))
    : "";
}

export function formatModelPricePlaceholder(microUsd: number | null | undefined) {
  return formatEditableModelPrice(microUsd) || "—";
}

export function parseEditableModelPrice(priceText: string) {
  const microUsd = parseUsdInput(priceText, /^0*(\d{1,7})(?:[.,](\d{0,6}))?$/);
  return microUsd !== null && microUsd <= MAX_MODEL_PRICE_MICRO_USD_PER_MILLION ? Number(microUsd) : null;
}
