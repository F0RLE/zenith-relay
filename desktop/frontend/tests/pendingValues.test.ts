import { expect, test } from "bun:test";
import { clearPendingValues, reconcilePendingValues, rememberPendingValues } from "../src/features/relay/state/pendingValues";
import { sameModelContextPolicy } from "../src/features/relay/pages/pool/modelContextPolicy";

test("authoritative snapshots clear only confirmed values and preserve unchanged references", () => {
  const pending = { first: false, second: true };
  const rows = [{ id: "first", enabled: true }, { id: "second", enabled: false }];
  expect(reconcilePendingValues(pending, rows, row => row.enabled)).toBe(pending);
  rows[0]!.enabled = false;
  expect(reconcilePendingValues(pending, rows, row => row.enabled)).toEqual({ second: true });
  expect(pending).toEqual({ first: false, second: true });
});

test("only authoritative inventories discard a missing row", () => {
  const pending = { missing: true, saving: false };
  const rows = [{ id: "saving" }];
  expect(reconcilePendingValues(pending, rows, () => undefined)).toBe(pending);
  expect(reconcilePendingValues(pending, rows, () => undefined, { dropMissing: true })).toEqual({ saving: false });
});

test("a policy confirms only on matching content and when its mutation is no longer saving", () => {
  const pending = { model: { mode: "custom", tokens: 4096 } as const };
  const rows = [{ id: "model", saved: { mode: "custom", tokens: 4096 } as const }];
  const options = { matches: sameModelContextPolicy };
  expect(reconcilePendingValues(pending, rows, () => undefined, options)).toBe(pending);
  expect(reconcilePendingValues(pending, rows, row => row.saved, options)).toEqual({});
  expect(clearPendingValues(pending, ["model"], { mode: "custom", tokens: 4096 }, sameModelContextPolicy)).toEqual({});
});

test("a failed batch removes only values which still match its submission", () => {
  const original = { unrelated: true };
  const pending = rememberPendingValues(original, ["left", "right"], false);
  const changed = rememberPendingValues(pending, ["left"], true);
  expect(clearPendingValues(changed, ["left", "right"], false)).toEqual({ unrelated: true, left: true });
  expect(clearPendingValues(changed, ["left", "unknown"], false)).toBe(changed);
  expect(original).toEqual({ unrelated: true });
});
