import { expect, test } from "bun:test";
import { updateConnections, type OwnerConnection } from "../../src/features/owner/model";
import { previewQuotaControls, type PreviewQuotaWindow } from "../../src/features/owner/previewQuotaLimits";
import { previewOwnerAccount } from "../../src/preview/ownerAccounts";

const now = Date.parse("2026-10-20T14:32:00Z");
const fixture = (): OwnerConnection => ({
  id: "fixture", name: "Fixture", family: "test", kind: "account", models: [],
  inPool: true, paused: false, trashed: false, previewQuotaMethod: "excel_bps", account: previewOwnerAccount(now, "normal"),
});
const setLimit = (current: OwnerConnection[], window: PreviewQuotaWindow, limit: number, at = now) =>
  updateConnections(current, { type: "savePreviewQuotaLimit", id: "fixture", window, limit }, at);

test("the caps are independent, exact and separate from reported usage and pool membership", () => {
  const original = fixture();
  const other = { ...fixture(), id: "other" };
  const saved = setLimit(setLimit([original, other], "week", 4_250), "fiveHours", 7_000);
  expect(saved[0]).toEqual({ ...original, previewQuotaLimits: { week: 4_250, fiveHours: 7_000 } });
  expect(saved[0]!.account).toBe(original.account);
  expect(saved[1]).toBe(other);
  expect(previewQuotaControls(saved[0]!, now)).toEqual([
    { slot: "primary", id: "fiveHours", limit: 7_000, remaining: 7_500 },
    { slot: "secondary", id: "week", limit: 4_250, remaining: 5_800 },
  ]);
  expect(setLimit(saved, "week", 4_250)).toBe(saved);
  const reset = setLimit(saved, "week", 10_000);
  expect(reset[0]!.previewQuotaLimits).toEqual({ fiveHours: 7_000 });
  expect(setLimit(reset, "fiveHours", 0)[0]!.previewQuotaLimits).toEqual({ fiveHours: 0 });
  for (const invalid of [-1, 4_255, 10_010, NaN, Infinity]) expect(setLimit(reset, "fiveHours", invalid)).toBe(reset);
});

test("caps follow the window duration and only fresh direct observations are editable", () => {
  const direct = fixture();
  const { quota } = direct.account!;
  direct.account!.quota = { primary: quota.secondary, secondary: quota.primary };
  expect(previewQuotaControls(direct, now).map(({ slot, id }) => [slot, id]))
    .toEqual([["secondary", "fiveHours"], ["primary", "week"]]);
  for (const unavailable of [
    { ...direct, previewQuotaMethod: "codex" as const },
    { ...direct, trashed: true },
    { ...direct, kind: "api" as const },
    { ...direct, account: { ...direct.account!, quotaStatus: "requires_reauth" as const } },
  ]) {
    const current = [unavailable];
    expect(previewQuotaControls(unavailable, now)).toEqual([]);
    expect(setLimit(current, "week", 4_250)).toBe(current);
  }
  const current = [direct];
  expect(setLimit(current, "week", 4_250, now + 20 * 60_000 + 1)).toBe(current);
  expect(setLimit(current, "week", 4_250, now - 1)).toBe(current);

  direct.account!.quota.primary = { ...quota.secondary!, resetAtMs: now };
  expect(previewQuotaControls(direct, now).map(({ id }) => id)).toEqual(["fiveHours"]);
  direct.account!.quota = { primary: { ...quota.primary!, availableBasisPoints: 0 }, secondary: null };
  expect(previewQuotaControls(direct, now)[0]).toMatchObject({ id: "fiveHours", remaining: 0 });
  direct.account!.quota.primary.availableBasisPoints = null;
  expect(previewQuotaControls(direct, now)).toEqual([]);
});

test("changing sign-in method keeps the setting without borrowing the other method's readings", () => {
  const first = fixture();
  first.previewMethods = [{ method: "excel_bps" }, { method: "siwc" }];
  const saved = setLimit([first], "week", 4_250);
  const siwc = updateConnections(saved, { type: "selectPreviewMethod", id: first.id, method: "siwc" });
  expect(previewQuotaControls(siwc[0]!, now)).toEqual([]);
  expect(setLimit(siwc, "week", 7_000)).toBe(siwc);
  const excel = updateConnections(siwc, { type: "selectPreviewMethod", id: first.id, method: "excel_bps" });
  expect(previewQuotaControls(excel[0]!, now)).toContainEqual({ slot: "secondary", id: "week", remaining: 5_800, limit: 4_250 });
});

test("a fresh quota window keeps the saved cap", () => {
  const saved = setLimit([fixture()], "week", 5_500)[0]!;
  const quota = saved.account!.quota;
  const previous = quota.secondary!;
  const rollover = previous.resetAtMs!;
  const refreshed = {
    ...saved,
    account: { ...saved.account!, quota: { ...quota, secondary: {
      ...previous, windowStartMs: rollover, observedAtMs: rollover,
      resetAtMs: rollover + 7 * 24 * 60 * 60_000, availableBasisPoints: 10_000,
    } } },
  };
  expect(previewQuotaControls(refreshed, rollover)).toContainEqual(
    { slot: "secondary", id: "week", remaining: 10_000, limit: 5_500 },
  );
});
