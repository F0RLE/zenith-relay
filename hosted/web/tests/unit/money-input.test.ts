import { expect, test } from "bun:test";
import { formatMicroUsdInput, parseMicroUsdInput } from "../../src/api/moneyInput";

test("money fields preserve exact microUSD and restore ungrouped decimal input", () => {
  for (const [input, amount, output] of [
    ["0", 0n, "0"],
    ["0.000001", 1n, "0.000001"],
    [" 001,020030 ", 1_020_030n, "1.02003"],
    ["9007199254.740993", 9_007_199_254_740_993n, "9007199254.740993"],
  ] as const) {
    expect(parseMicroUsdInput(input)).toBe(amount);
    expect(formatMicroUsdInput(amount)).toBe(output);
  }
  for (const input of ["", "-1", "+1", "1.", ".1", "1e3", "1,000.00", "0.0000001", "12345678901234"])
    expect(parseMicroUsdInput(input)).toBeNull();
});
