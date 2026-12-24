import { expect, test } from "bun:test";
import { weeklyResetThresholdBasisPoints } from "@shared/quota/weeklyQuotaReset";
import { buildAutomationSubmission } from "@/features/relay/pages/connections/automations/automationModel";

test("weekly thresholds accept whole percentages and treat blank as exhausted", () => {
  for (const [input, expected] of [["", 0], ["  ", 0], ["0", 0], ["20", 2_000], ["100", 10_000]] as const) {
    expect(weeklyResetThresholdBasisPoints(input)).toBe(expected);
  }
  for (const invalid of ["-1", "101", "1.5", "1e2", "NaN", "Infinity"]) {
    expect(weeklyResetThresholdBasisPoints(invalid)).toBeNull();
  }
});

test("threshold is absent by default and cleared on a non-weekly rule", () => {
  const input = {
    kind: "weekly" as const, accounts: null, model: null, thresholdBasisPoints: null,
  };
  expect(buildAutomationSubmission(null, input).base.weeklyResetRemainingBasisPoints).toBeNull();
  expect(buildAutomationSubmission(null, { ...input, thresholdBasisPoints: 2_000 }).base.weeklyResetRemainingBasisPoints).toBe(2_000);
  expect(buildAutomationSubmission(null, { ...input, kind: "quota_full", thresholdBasisPoints: 2_000 }).base.weeklyResetRemainingBasisPoints).toBeNull();
});
