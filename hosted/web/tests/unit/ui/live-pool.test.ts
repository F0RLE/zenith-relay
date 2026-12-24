import { expect, test } from "bun:test";
import type { Rule } from "@/api/models/catalog";
import { parsePoolActivity } from "@/api/pool/poolActivity";
import { parseAccountPoolRotation, parsePoolRotation } from "@/api/pool/poolRotation";
import { inventoryForPool, liveAccountMembers, liveMemberOrder, livePoolActivity } from "@/features/owner/pool/livePool";

const source = crypto.randomUUID(), other = crypto.randomUUID();

test("account cards use runtime order within status without reordering connections", () => {
  const rows = [
    { id: "paused", in_pool: true, pool_status: "disabled" },
    { id: "known", in_pool: true, pool_status: "rotation", pool_rank: 2 },
    { id: "outside", in_pool: false },
    { id: "waiting", in_pool: true, pool_status: "waiting", pool_rank: 0 },
    { id: "no-reading", in_pool: true, pool_status: "rotation", pool_rank: 1 },
    { id: "other", in_pool: true, pool_status: "rotation" },
  ] as const;
  expect(liveAccountMembers(rows).map(row => row.id)).toEqual(["no-reading", "known", "other", "waiting", "paused"]);
  expect(rows.map(row => row.id)).toEqual(["paused", "known", "outside", "waiting", "no-reading", "other"]);
});
const binding = (fields: Partial<Rule> = {}): Rule => ({
  id: crypto.randomUUID(), source_id: source, source: "API source", model: "Fixture-text", proxy: true,
  revision: "1", admitted: true, enabled: false, ready: true, supply_ready: false, purchase: null, draft: null,
  effective: null, source_markup: { revision: "0", percent: null },
  sale_rule: { revision: "0", mode: "fixed", percent: null, stale: false, below_cost: false },
  serving: { revision: "0", state: "enabled", in_pool: true, draining: false }, ...fields,
});

test("members are physical sources, not model bindings or shared labels", () => {
  const checked = binding({ source_id: other, admitted: false, model: "ready" });
  const checkedSecond = binding({ source_id: other, admitted: false, model: "ready-second" });
  const { members, candidates, availableSources } = inventoryForPool([
    binding(), binding(), binding({ model: "fixture-text" }), binding({ source_id: other }), checked, checkedSecond,
    binding({ admitted: false, ready: false }), binding({ admitted: false, serving: null }),
    binding({ admitted: false, serving: { revision: "2", state: "paused", in_pool: false, draining: false } }),
    binding({ admitted: false, enabled: true }),
  ]);
  expect(members.map(member => [member.id, member.models])).toEqual([
    [source, ["Fixture-text", "fixture-text"]], [other, ["Fixture-text"]],
  ]);
  expect(candidates).toEqual([checked, checkedSecond]);
  expect(availableSources).toBe(1);
});

test("activity keeps observed IDs and includes work draining after a member leaves", () => {
  const { members } = inventoryForPool([binding()]);
  const model = "Fixture-text";
  const view = parsePoolActivity({ strategy: "automatic", member_order: [], items: [
    { source_id: source, source: "Older label", model, requests: 1 },
    { source_id: other, source: "Parked source", model: "fixture-text", requests: 1 },
  ] });
  expect(livePoolActivity(view, members)).toEqual({
    total: 2, observed: true, current: [{ name: "API source" }, { name: "Parked source" }],
    requests: new Map([[source, 1], [other, 1]]),
    models: [{ id: model, requests: 1 }, { id: "fixture-text", requests: 1 }],
  });
  expect(livePoolActivity(undefined, members)).toMatchObject({ observed: false, total: 0, current: [] });
  expect(livePoolActivity(parsePoolActivity({ strategy: "automatic", member_order: [], items: [] }), members)).toMatchObject({ observed: true, total: 0, current: [] });
});

test("live pool health uses verified models, not admission or publishing", () => {
  const { members } = inventoryForPool([
    binding({ ready: false }), binding({ model: "not-admitted", admitted: false }),
    binding({ source_id: other, ready: false, enabled: true }),
  ]);
  expect(members.map(member => [member.id, member.hasVerifiedModels])).toEqual([[source, true], [other, false]]);
});

test("invalid or repeated dispatch data fails closed", () => {
  const row = { source_id: source, source: "API source", model: "Fixture-text", requests: 1 };
  for (const view of [
    { strategy: "weighted_round_robin", items: [] }, { strategy: null, items: [row] },
    { strategy: "automatic", items: [row, row] },
    { strategy: "automatic", member_order: [source], items: [] },
    { strategy: "failover", member_order: [source, source], items: [] },
    ...[0, -1, NaN, "1", 0.5, 129].map(requests => ({ strategy: "automatic", items: [{ ...row, requests }] })),
    { strategy: "automatic", items: [{ ...row, model: "Fixture-text\n" }] },
  ]) expect(() => parsePoolActivity({ member_order: [], ...view })).toThrow();
});

test("saved order ranks only members, with new or unranked connections last", () => {
  const { members } = inventoryForPool([binding(), binding({ source_id: other })]);
  const state = parsePoolActivity({ strategy: "failover", member_order: [crypto.randomUUID(), other], items: [] });
  expect(liveMemberOrder(members, state).map(member => member.id)).toEqual([other, source]);
  const cycle = parsePoolActivity({ ...state, strategy: "round_robin" });
  expect(liveMemberOrder(members, cycle).map(member => member.id)).toEqual([other, source]);
  expect(livePoolActivity(state, members).current).toEqual([]);
});

test("live rotation exposes only backed modes and rejects invalid policy snapshots", () => {
  const member = { source_id: source, label: "Member", paused: true };
  const snapshot = { scope_id: crypto.randomUUID(), revision: "a".repeat(64), mode: "failover", members: [member] };
  const nil = "00000000-0000-0000-0000-000000000000";
  expect(parsePoolRotation(snapshot)).toEqual(snapshot);
  const edited = { ...member, max_concurrency: 0, requests_per_minute: 20, active: 1, slots: 2, pressure: "minute" };
  expect(parsePoolRotation({ ...snapshot, members: [edited] }).members[0]).toEqual({
    ...member, limits: { max_concurrency: 0, requests_per_minute: 20 }, load: { active: 1, slots: 2, pressure: "minute" },
  });
  for (const invalid of [{ max_concurrency: undefined }, { max_concurrency: 33 }, { requests_per_minute: -1 },
    { requests_per_minute: 1_000_001 }, { requests_per_minute: "7" }, { active: -1 }, { pressure: "untrusted" }]) {
    expect(() => parsePoolRotation({ ...snapshot, members: [{ ...edited, ...invalid }] })).toThrow();
  }
  expect(parsePoolRotation({ ...snapshot, mode: "round_robin" }).mode).toBe("round_robin");
  for (const corrupted of [{ mode: "weighted_round_robin" }, { members: [member, member] }, { revision: 1 },
    { scope_id: nil }, { members: [{ ...member, source_id: nil }] },
    { members: [{ ...member, paused: "false" }] }, { members: [{ ...member, label: "\n" }] }]) {
    expect(() => parsePoolRotation({ ...snapshot, ...corrupted })).toThrow();
  }
});

test("live account rotation rejects invalid controls instead of clamping a server snapshot", () => {
  function snapshot(weight: unknown, maxConcurrency: unknown) {
    return { revision: "a".repeat(64),
      policy: { version: 3, mode: "weighted_round_robin", members: [{ kind: "account", id: source, weight, maxConcurrency }] },
      members: [{ id: source, label: "Member", status: "waiting" }],
    };
  }
  for (const [weight, limit] of [[1, 0], [100, 1024]]) {
    expect(parseAccountPoolRotation(snapshot(weight, limit)).policy.members[0]).toMatchObject({ weight, maxConcurrency: limit });
  }
  const { policy, ...view } = snapshot(2, 3);
  const limited = { ...policy, conservative: true, members: [{ ...policy.members[0], requestsPerMinute: 23 }] };
  expect(parseAccountPoolRotation({ ...view, policy: limited }).policy).toEqual(limited);
  limited.members[0]!.requestsPerMinute = 1.25;
  expect(() => parseAccountPoolRotation({ ...view, policy: limited })).toThrow();
  for (const [weight, limit] of [[0, 0], [101, 0], ["1", 0], [1.5, 0], [1, -1], [1, 1025], [1, 0.5], [1, "0"]]) {
    expect(() => parseAccountPoolRotation(snapshot(weight, limit))).toThrow("Invalid pool rotation");
  }
});
