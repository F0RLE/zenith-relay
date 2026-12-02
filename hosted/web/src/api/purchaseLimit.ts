import { control, csrfText, record, uuidText } from "./control";
import { formatMicroUsdInput, parseMicroUsdInput } from "./moneyInput";
import { postOwnerOperation } from "./ownerSession";
import { isNonnegativeI64, maxI64, parseNonnegativeI64, parseUnsignedDecimal } from "./wireDecimal";

export function purchaseLimitMicros(dollars: string): string | undefined {
  const amount = parseMicroUsdInput(dollars);
  if (amount !== null && amount <= maxI64) return amount.toString();
}

export function purchaseLimitInput(micros: string | null) {
  return micros === null ? "" : formatMicroUsdInput(BigInt(micros));
}

type PurchaseLimit = {
  revision: string;
  month_utc: string;
  limit_micro_usd: string | null;
  accounted: bigint;
  outstanding: bigint;
  remaining: bigint | null;
  unpriced: boolean;
};

export type PurchaseLimitChange = {
  operation_id: string;
  expected_revision: string;
  limit_micro_usd: string | null;
};

const pathFor = (source: string) => {
  if (source.length !== 36 || !uuidText.test(source)) throw new Error("Invalid source ID");
  return `admin/connections/${source}/purchase-limit`;
};

export function parsePurchaseLimit(v: unknown, source: string): PurchaseLimit {
  if (!record(v) || v.source_id !== source || !isNonnegativeI64(v.revision)
    || typeof v.month_utc !== "string" || !/^\d{4}-(?:0[1-9]|1[0-2])-01$/.test(v.month_utc) || v.month_utc.length !== 10
    || !(v.limit_micro_usd === null || isNonnegativeI64(v.limit_micro_usd)) || typeof v.unpriced !== "boolean") {
    throw new Error("Invalid purchase limit");
  }
  const accounted = parseUnsignedDecimal(v.accounted_micro_usd, 64);
  const outstanding = parseUnsignedDecimal(v.outstanding_micro_usd, 64);
  const remaining = parseNonnegativeI64(v.remaining_micro_usd);
  if (accounted === null || outstanding === null
    || (v.unpriced || v.limit_micro_usd === null ? v.remaining_micro_usd !== null : remaining === null)) {
    throw new Error("Invalid purchase limit");
  }
  return { revision: v.revision, month_utc: v.month_utc, limit_micro_usd: v.limit_micro_usd,
    accounted, outstanding, unpriced: v.unpriced, remaining };
}

export const readPurchaseLimit = async (source: string) => parsePurchaseLimit(await control(pathFor(source)), source);

export async function changePurchaseLimit(source: string, csrf: string, change: PurchaseLimitChange) {
  if (csrf.length !== 64 || !csrfText.test(csrf)) throw new Error("Invalid CSRF token");
  return postOwnerOperation(pathFor(source), csrf, change);
}
