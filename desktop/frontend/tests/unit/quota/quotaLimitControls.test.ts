import { expect, test } from "bun:test";
import { fullQuotaBasisPoints, isQuotaBasisPoints, isQuotaLimitBasisPoints, type AccountQuotaLimitControl } from "@shared/quota/quota";
import { matchQuotaLimitControls, visibleQuotaLimit } from "@shared/quota/quotaLimitControls";

const exactCap = { window: "five_hours", slot: "secondary", basisPoints: 9_950, confirmedUntilMs: 2_000 } satisfies AccountQuotaLimitControl;

test("an uncapped control requires fresh evidence from the displayed source", () => {
  const uncapped = { ...exactCap, basisPoints: fullQuotaBasisPoints };
  expect(visibleQuotaLimit(uncapped, true, 1_999)).toEqual({
    window: "five_hours", slot: "secondary", basisPoints: fullQuotaBasisPoints, fresh: true,
  });
  expect(visibleQuotaLimit(uncapped, true, 2_000)).toBeUndefined();
  expect(visibleQuotaLimit(uncapped, false, 1_999)).toBeUndefined();
});

test("an existing cap stays exact and only keeps the slot of its displayed reader", () => {
  expect(visibleQuotaLimit(exactCap, true, 2_000)).toEqual({
    window: "five_hours", slot: "secondary", basisPoints: 9_950, fresh: false,
  });
  expect(visibleQuotaLimit(exactCap, false, 1_999)).toEqual({
    window: "five_hours", basisPoints: 9_950, fresh: false,
  });
});

test("a cap attaches by its confirmed slot, not by a supplemental window ID", () => {
  const cap = visibleQuotaLimit(exactCap, true, 1_999)!;
  const absent = { window: "week", slot: "primary", basisPoints: 7_000, fresh: false } as const;
  const windows = [{ id: "secondary" }, { id: "base-slot", slot: "secondary" as const }];
  const { reported, detached } = matchQuotaLimitControls(windows, [cap, absent]);
  expect(reported.map(row => row.limit)).toEqual([undefined, cap]);
  expect(detached).toEqual([absent]);
});

test("saved caps snap to tenths of a percent but observed quota need not", () => {
  expect([0, 9_950, 10_000].every(isQuotaLimitBasisPoints)).toBe(true);
  expect(isQuotaBasisPoints(4_251)).toBe(true);
  expect(isQuotaLimitBasisPoints(4_251)).toBe(false);
  for (const invalid of [-1, 10_001, "0", null, NaN, Infinity, 50.5]) {
    expect(isQuotaBasisPoints(invalid)).toBe(false);
  }
});
