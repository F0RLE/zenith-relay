const canonicalUnsigned = /^(?:0|[1-9]\d*)$/;
export const maxI64 = 9_223_372_036_854_775_807n;

export function parseUnsignedDecimal(value: unknown, maxDigits: number, max?: bigint): bigint | null {
  if (typeof value !== "string" || value.length > maxDigits || !canonicalUnsigned.test(value)) return null;
  const parsed = BigInt(value);
  return max !== undefined && parsed > max ? null : parsed;
}

export function parseNonnegativeI64(value: unknown): bigint | null {
  return parseUnsignedDecimal(value, 19, maxI64);
}

export function isNonnegativeI64(value: unknown): value is string {
  return parseNonnegativeI64(value) !== null;
}
