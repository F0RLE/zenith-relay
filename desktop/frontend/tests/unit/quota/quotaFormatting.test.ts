import { describe, expect, test } from "bun:test";
import type { QuotaWindow } from "@shared/quota/quota";
import { quotaLimitThumb } from "@shared/quota/quotaLimitEditor";
import { formatQuotaRemaining, formatSupplementalQuotaLabel, formatWindowDuration, isFastSupplementalQuota, quotaDisplayWindows, quotaLimitPresentation, quotaMeterReading, quotaWindowLabel } from "@shared/quota/quotaFormatting";

const countTranslation = ((key: string, options?: { count?: number }) => `${key}:${options?.count ?? ""}`) as never;

describe("quota formatting", () => {
  test("formats reported windows using stable human units", () => {
    expect(formatWindowDuration(10_080, "en-US", "Window")).toBe("1 week");
    expect(formatWindowDuration(90, "en-US", "Window")).toBe("90 minutes");
    expect(formatWindowDuration(null, "en-US", "Window")).toBe("Window");
  });

  test("formats remaining quota as a percentage without inventing unknown values", () => {
    expect(formatQuotaRemaining(7_500, "en-US")).toBe("75%");
    expect(formatQuotaRemaining(9_850, "ru")).toBe("98,5%");
    expect(formatQuotaRemaining(null, "en-US")).toBe("—");
  });

  test("meter distinguishes unknown readings, observed zero and rounded levels", () => {
    for (const availableBasisPoints of [null, NaN, Infinity, -1, 10_001, 1.5]) {
      expect(quotaMeterReading({ availableBasisPoints, resetAtMs: null }))
        .toMatchObject({ remaining: null, percent: null, level: "unknown" });
    }
    for (const [remaining, percent, level] of [
      [0, 0, "critical"], [549, 5.49, "critical"], [550, 5.5, "low"], [2049, 20.49, "low"], [2050, 20.5, "normal"], [10_000, 100, "normal"],
    ] as const) {
      expect(quotaMeterReading({ availableBasisPoints: remaining, resetAtMs: null }))
        .toMatchObject({ remaining, percent, level });
    }
    for (const [availableBasisPoints, label] of [[0, "0"], [1, "<1"], [99, "<1"], [100, "1"],
      [9900, "99"], [9901, ">99"], [9999, ">99"], [10000, "100"]] as const) {
      expect(quotaMeterReading({ availableBasisPoints, resetAtMs: null }))
        .toMatchObject({ label, percent: availableBasisPoints / 100 });
    }
  });

  test("meter keeps the last reading when the known reset time has passed", () => {
    const window = { availableBasisPoints: 7500, resetAtMs: 1000 };
    expect(quotaMeterReading(window, 999).expired).toBe(false);
    expect(quotaMeterReading(window, 1000)).toMatchObject({ percent: 75, resetAtMs: 1000, expired: true });
    expect(quotaMeterReading(window).expired).toBe(false);
    for (const resetAtMs of [null, 0, -100, NaN, Infinity, 8.64e15 + 1]) {
      expect(quotaMeterReading({ ...window, resetAtMs }, 1000)).toMatchObject({ resetAtMs: null, expired: false });
    }
  });

  test("account cards keep base slots and feature windows in order without fast tiers", () => {
    const primary: QuotaWindow = { kind: "primary", availableBasisPoints: null, resetAtMs: null, explicitlyFull: null, windowMinutes: null, observedAtMs: 1000 };
    const secondary = { ...primary, kind: "secondary" as const };
    const feature = { id: "images", label: "Images", window: primary };
    const windows = quotaDisplayWindows({ primary, secondary, supplemental: [
      { id: "typed-fast", label: "Speed", serviceTier: "ultrafast", window: primary },
      feature,
      { id: "legacy-fast", label: "GPT priority", window: primary },
    ] });
    expect(windows).toEqual([
      { id: "primary", slot: "primary", label: "", window: primary },
      { id: "secondary", slot: "secondary", label: "", window: secondary },
      feature,
    ]);
    expect(quotaDisplayWindows({ primary: null, secondary: null })).toEqual([]);
  });

  test("only a current quota reading at or beyond the limit reaches it", () => {
    expect(quotaLimitPresentation(4_250, 5_751, "en-US")).toEqual({
      limited: true, reached: false, percent: "42.5%",
    });
    expect(quotaLimitPresentation(4_250, 5_750, "en-US").reached).toBeTrue();
    expect(quotaLimitPresentation(4_250, null, "en-US").reached).toBeFalse();
    expect(quotaLimitPresentation(0, 10_000, "en-US").reached).toBeTrue();
    expect(quotaLimitPresentation(10_000, 0, "en-US")).toEqual({
      limited: false, reached: false, percent: "100%",
    });
  });

  test("a remaining reserve compares exact readings and only zero turns it off", () => {
    const reserve = (value: number, remaining: number | null) => quotaLimitPresentation(value, remaining, "en-US", "remaining");
    expect(reserve(3300, 6500)).toEqual({ limited: true, reached: false, percent: "33%" });
    expect(reserve(3300, 3301).reached).toBeFalse();
    expect(reserve(3300, 3300).reached).toBeTrue();
    expect(reserve(3300, 3299).reached).toBeTrue();
    expect(reserve(3300, null).reached).toBeFalse();
    expect(reserve(0, 0)).toEqual({ limited: false, reached: false, percent: "0%" });
    expect(reserve(10_000, 10_000).reached).toBeTrue();
    expect(reserve(10, 11).percent).toBe("0.1%");
    expect([0, 10, 9990, 10_000].map(quotaLimitThumb)).toEqual([0, 100, 9900, 10_000]);
  });

  test("does not round reported quota windows up to a larger unit", () => {
    expect(quotaWindowLabel({ windowMinutes: 61 } as never, "primary", countTranslation)).toBe("quota.minutes:61");
    expect(quotaWindowLabel({ windowMinutes: 1_441 } as never, "primary", countTranslation)).toBe("quota.minutes:1441");
    expect(quotaWindowLabel({ windowMinutes: 120 } as never, "primary", countTranslation)).toBe("quota.hours:2");
  });

  test("identifies provider priority quota as the fast service tier", () => {
    const translate = ((key: string) => key === "quota.fastTier" ? "Fast tier" : key) as never;
    expect(formatSupplementalQuotaLabel("GPT-5.4 priority", "fast", translate)).toBe("GPT-5.4 · Fast tier");
    expect(formatSupplementalQuotaLabel("Code Review", undefined, translate)).toBe("Code Review");
  });

  test("identifies and labels the provider ultrafast quota", () => {
    const translate = ((key: string) => key === "quota.ultrafastTier" ? "Ultrafast tier" : key) as never;
    expect(formatSupplementalQuotaLabel("GPT-5 ultrafast", "ultrafast", translate)).toBe("GPT-5 · Ultrafast tier");
    expect(isFastSupplementalQuota({ label: "GPT-5 ultrafast", serviceTier: "ultrafast" })).toBe(true);
  });

  test("recognizes legacy fast labels without a typed service tier", () => {
    expect(isFastSupplementalQuota({ label: "GPT-5.4 priority", serviceTier: null })).toBe(true);
    expect(isFastSupplementalQuota({ label: "Code Review", serviceTier: undefined })).toBe(false);
  });
});
