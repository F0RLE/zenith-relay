import { expect, test } from "bun:test";
import { formatMicroUsdInput, parseCreditInput, parseMicroUsdInput } from "../../src/api/moneyInput";

test("wallet credit accepts up to five whole digits and exact cents", () => {
  for (const [input, expected] of [
    ["10", 10_000_000n], ["10.", 10_000_000n], ["10,", 10_000_000n],
    ["10.5", 10_500_000n], [" 10,05 ", 10_050_000n], ["0.01", 10_000n],
    ["10000.00", 10_000_000_000n],
  ] as const) expect(parseCreditInput(input)).toBe(expected);
  for (const input of ["", "-5", "1.005", "1e3", "$10", "1,000", "1.2.3", "100000", "Infinity"])
    expect(parseCreditInput(input)).toBeNull();
});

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

test("checkout presets keep two fraction digits in the input", () => {
  expect(formatMicroUsdInput(10_000_000n, 2)).toBe("10.00");
  expect(formatMicroUsdInput(10_500_000n, 2)).toBe("10.50");
  expect(formatMicroUsdInput(10_010_000n, 2)).toBe("10.01");
});
