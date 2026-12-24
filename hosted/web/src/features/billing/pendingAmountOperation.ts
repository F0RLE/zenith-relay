import { isNonNilUuid } from "@/api/control";
import { parseNonnegativeI64 } from "@/api/wireDecimal";

export type AmountOperation = { operation: string; amount: bigint };

export function readPendingAmountOperation(key: string | undefined): AmountOperation | undefined {
  if (!key) return;
  try {
    const [operation, raw, extra] = (sessionStorage.getItem(key) ?? "").split(":");
    const amount = parseNonnegativeI64(raw);
    if (extra === undefined && isNonNilUuid(operation) && amount !== null && amount > 0n)
      return { operation, amount };
  } catch { /* The open form can still retry. */ }
}

export function storeAmountOperation(key: string | undefined, value: AmountOperation, pending: boolean) {
  if (!key) return;
  try {
    const command = `${value.operation}:${value.amount}`;
    if (pending) sessionStorage.setItem(key, command);
    else if (sessionStorage.getItem(key) === command) sessionStorage.removeItem(key);
  } catch { /* Retain the form's in-memory recovery. */ }
}
