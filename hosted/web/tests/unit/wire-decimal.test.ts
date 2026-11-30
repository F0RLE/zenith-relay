import { expect, test } from "bun:test";
import { parseNonnegativeI64, parseUnsignedDecimal } from "../../src/api/wireDecimal";

test("wire integers require a bounded canonical decimal string", () => {
  expect(parseUnsignedDecimal("0", 1)).toBe(0n);
  expect(parseUnsignedDecimal("9007199254740993", 16)).toBe(9007199254740993n);
  expect(parseUnsignedDecimal("9007199254740993", 15)).toBeNull();
  expect(parseUnsignedDecimal("101", 3, 100n)).toBeNull();
  for (const invalid of [0, 1n, null, "", "01", "-0", "+1", "1.0", "1e2", "0x1", " 1", "1\n", "１"]) {
    expect(parseUnsignedDecimal(invalid, 64)).toBeNull();
  }
});

test("nonnegative wallet fields retain the signed 64-bit boundary", () => {
  expect(parseNonnegativeI64("0")).toBe(0n);
  expect(parseNonnegativeI64("9223372036854775807")).toBe(9223372036854775807n);
  expect(parseNonnegativeI64("9223372036854775808")).toBeNull();
});
