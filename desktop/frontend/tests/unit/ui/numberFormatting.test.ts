import { describe, expect, test } from "bun:test";
import { formatNumber, getNumberFormatter } from "@shared/formatting/numberFormatting";

describe("number formatting cache", () => {
  test("preserves locale and precision", () => {
    expect(formatNumber(1234.567, "en-US", { maximumFractionDigits: 1 }))
      .toBe(new Intl.NumberFormat("en-US", { maximumFractionDigits: 1 }).format(1234.567));
    expect(formatNumber(0.125, "de-DE", { style: "percent", maximumFractionDigits: 1 }))
      .toBe(new Intl.NumberFormat("de-DE", { style: "percent", maximumFractionDigits: 1 }).format(0.125));
  });

  test("reuses equivalent options regardless of insertion order", () => {
    const first = getNumberFormatter("en-US", { maximumFractionDigits: 2, minimumFractionDigits: 1 });
    const second = getNumberFormatter("en-US", { minimumFractionDigits: 1, maximumFractionDigits: 2 });
    expect(second).toBe(first);
  });

  test("keeps large counts and decimal strings exact", () => {
    expect(formatNumber(9007199254740993n, "en-US")).toBe("9,007,199,254,740,993");
    expect(formatNumber("9007199254740993.000000000001", "en-US", { maximumFractionDigits: 12 }))
      .toBe("9,007,199,254,740,993.000000000001");
  });

  test("uses the runtime locale when none is supplied", () => {
    const formatter = getNumberFormatter(undefined);
    expect(formatter.resolvedOptions().locale).toBe(new Intl.NumberFormat().resolvedOptions().locale);
    expect(getNumberFormatter(undefined, {})).toBe(formatter);
  });
});
