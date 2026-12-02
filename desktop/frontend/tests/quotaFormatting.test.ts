import { describe, expect, test } from "bun:test";
import { formatQuotaRemaining, formatSupplementalQuotaLabel, formatWindowDuration, isFastSupplementalQuota, quotaLimitPresentation, quotaWindowLabel } from "../../../shared/frontend/quotaFormatting";

const countTranslation = ((key: string, options?: { count?: number }) => `${key}:${options?.count ?? ""}`) as never;

describe("quota formatting", () => {
  test("formats reported windows using stable human units", () => {
    expect(formatWindowDuration(10_080, "en-US", "Window")).toBe("1 week");
    expect(formatWindowDuration(90, "en-US", "Window")).toBe("90 minutes");
    expect(formatWindowDuration(null, "en-US", "Window")).toBe("Window");
  });

  test("formats remaining quota as a percentage without inventing unknown values", () => {
    expect(formatQuotaRemaining(7_500, "en-US")).toBe("75%");
    expect(formatQuotaRemaining(null, "en-US")).toBe("—");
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
