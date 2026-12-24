import { describe, expect, test } from "bun:test";
import { parseMemberPurchaseCost } from "@/features/owner/pool/members/poolMemberSettings";

test("purchase cost is exact microUSD and preserves unknown versus observed zero", () => {
  expect(parseMemberPurchaseCost("")).toBeNull();
  expect(parseMemberPurchaseCost("  ")).toBeNull();
  expect(parseMemberPurchaseCost("0")).toBe(0);
  expect(parseMemberPurchaseCost("12,500001")).toBe(12_500_001);
  expect(parseMemberPurchaseCost("0.000001")).toBe(1);
  expect(parseMemberPurchaseCost("1000000.000000")).toBe(1_000_000_000_000);
  expect(parseMemberPurchaseCost("000000000000000000012,500001")).toBe(12_500_001);
  for (const invalid of ["-1", "NaN", "Infinity", "1e2", "1.0000001", "1000000.000001", "1,2,3", "1_000", "999999999999999999999"]) {
    expect(parseMemberPurchaseCost(invalid)).toBeUndefined();
  }
});
