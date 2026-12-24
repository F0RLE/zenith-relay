import { describe, expect, test } from "bun:test";
import type { AccountSummary, CandidateRuntimeSnapshot, RuntimeSnapshot } from "@/features/relay/api/types";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { applyPoolRotation, preferNewerPoolRotation, preferNewerRuntimeOrder, sameRuntimeOrder, type RuntimeActivityOverlay } from "@/features/relay/routingOrder";
import {
  orderedPoolMembers,
  poolActivityState,
  poolMemberRuntimeStates,
  poolMembersFromRuntime,
  poolMemberStatusCounts,
  poolMemberDisplayStatus,
  poolProviderCreditsSummary,
  poolRoutingAvailability,
} from "@/features/relay/pages/pool/poolMembersModel";
import { activityOverlay, runtimeCandidate } from "../../support/runtimeFixtures";

const member = (kind: "account" | "source", id: string, overrides: Record<string, unknown> = {}) => ({
  kind,
  id,
  inPool: true,
  enabled: true,
  operationalStatus: "rotation",
  secretAvailable: true,
  proxyAvailable: true,
  priority: kind === "source" ? 1 : undefined,
  models: [],
  lastErrorCode: null,
  ...(kind === "account" ? { authState: { state: "ready" }, quota: {}, quotaRefreshStatus: "updated" } : {}),
  ...overrides,
} as unknown as PoolMember);

const candidate = (id: string, overrides?: Partial<CandidateRuntimeSnapshot>) => runtimeCandidate(`account:${id}`, overrides);
const sourceRoute = (id: string, candidateId = id, overrides?: Partial<CandidateRuntimeSnapshot>) =>
  runtimeCandidate(`source:${id}`, { candidateId, ...overrides });

function inventoryFor(members: PoolMember[]) {
  return {
    accounts: members.filter((item) => item.kind === "account"),
    sources: members.filter((item) => item.kind === "source"),
  };
}

function projectActivity(members: PoolMember[], order: CandidateRuntimeSnapshot[], activity: RuntimeActivityOverlay) {
  activity.acknowledge(order);
  const effective = activity.project(order, inventoryFor(members));
  return poolActivityState(members, poolMemberRuntimeStates(members, effective), effective, activity.lastMemberKey);
}

function linkedQuotaPool(donorKind: "codex" | "excel_bps" = "excel_bps") {
  const now = Date.now();
  const window = (remaining: number) => ({ kind: "primary", availableBasisPoints: remaining,
    observedAtMs: now - 1_000, resetAtMs: now + 60_000, windowMinutes: 300 });
  const account = (id: string, overrides: Record<string, unknown> = {}) => member("account", id, {
    oauthClientKind: "excel_bps", subscription: {}, refreshState: { quota: "fresh" }, ...overrides,
  }) as Extract<PoolMember, { kind: "account" }>;
  const selected = account("siwc", { oauthClientKind: "siwc", routeGroupId: "linked",
    quota: { primary: null, secondary: null, supplemental: [], limitReached: false } });
  const donor = account("reference", { oauthClientKind: donorKind, routeGroupId: "linked", routeInactive: true,
    inPool: false, quota: { primary: window(5_600), secondary: { ...window(6_500), kind: "secondary" } } });
  const members = [3_400, 2_800, 900].map((remaining) => account(`quota-${remaining}`, { quota: { primary: window(remaining) } }));
  members.push(selected);
  return { selected, donor, members, accounts: [...members, donor], now };
}

describe("pool members model", () => {
  test("member projection revisions preserve newer statuses across full and lightweight reads", () => {
    const current = { inventoryRevision: 3, preset: null, memberOrder: [], memberStatuses: { "account:one": "rotation" } } as const;
    const projection = { ...current, memberOrder: [] };
    const stale = { ...projection, inventoryRevision: 2 };
    const newer = { ...projection, inventoryRevision: 4 };
    expect(preferNewerPoolRotation(projection, stale, true)).toBe(projection);
    expect(preferNewerPoolRotation(projection, { ...projection }, false)).toBe(projection);
    expect(preferNewerPoolRotation(projection, newer, false)).toBe(newer);
    expect(preferNewerPoolRotation(projection, null, true)).toBe(projection);
    expect(preferNewerPoolRotation(undefined, newer, true)).toBe(newer);
  });

  test("applies backend status recovery without inferring readiness from activity", () => {
    const account = member("account", "shared", { operationalStatus: "unavailable" });
    const source = member("source", "shared", { operationalStatus: "unavailable" });
    const snapshot = { accounts: [account], sources: [source], gateway: {} } as unknown as RuntimeSnapshot;
    const rotation = { inventoryRevision: 2, preset: null, memberOrder: ["account:shared", "source:shared"],
      memberStatuses: { "account:shared": "rotation", "source:shared": "unavailable" } } as const;
    const updated = applyPoolRotation(snapshot, { ...rotation, memberOrder: [...rotation.memberOrder] });
    expect(updated.accounts[0]?.operationalStatus).toBe("rotation");
    expect(updated.sources).toBe(snapshot.sources);
    expect(updated.accounts[0]?.authState).toBe(snapshot.accounts[0]?.authState);
    expect(snapshot.accounts[0]?.operationalStatus).toBe("unavailable");
    expect(applyPoolRotation(updated, updated.gateway.poolRotation!).accounts).toBe(updated.accounts);
    const legacy = applyPoolRotation(snapshot, { preset: null, memberOrder: [] });
    expect(legacy.accounts).toBe(snapshot.accounts);
    expect(legacy.sources).toBe(snapshot.sources);
  });

  test("counts requests on the active member, not on a ranked candidate", () => {
    const members = [member("account", "account"), member("source", "source-a")];
    const order = [
      candidate("account", { nextForNewRequest: true }),
      runtimeCandidate("source:source-a", { available: false, inFlight: 1, activeRequestCount: 1 }),
    ];
    const state = poolActivityState(members, poolMemberRuntimeStates(members, order), order);
    expect(state.activeMembers.map((item) => item.id)).toEqual(["source-a"]);
    expect(state.activeRequestTotal).toBe(1);
  });

  test("missing or stale route telemetry does not block ready members in a mixed pool", () => {
    const members = [
      member("account", "healthy", { models: ["gpt-5.4"] }),
      member("account", "quota", { operationalStatus: "quotaWait" }),
      member("account", "reauth", { operationalStatus: "unavailable", authState: { state: "requires_reauth", reason: "invalidated_refresh_token" } }),
    ];
    for (const order of [[], [candidate("reauth", { available: false })], [candidate("healthy", { available: false })]]) {
      const state = poolActivityState(members, poolMemberRuntimeStates(members, order), order);
      expect(poolRoutingAvailability(members, ["gpt-5.4"], state.activeRequestTotal)).toBe("ready");
    }
    expect(poolRoutingAvailability(members.slice(1), ["gpt-5.4"], 0)).toBe("unavailable");
    expect(poolRoutingAvailability(members, [], 0)).toBe("noModels");
    expect(poolRoutingAvailability(members.slice(1), [], 1)).toBe("active");
  });

  test("fresh snapshots retire only activity events they have observed", () => {
    const order = [candidate("account", { runtimeId: 2, activityRevision: 4, nextForNewRequest: true })];
    const completed = { runtimeId: 2, revision: 5, candidateId: "account", memberKey: "account:account", inFlight: 0, activeRequestCount: 0, activeModels: [] };
    const overlay = activityOverlay(completed);
    overlay.acknowledge(order);
    expect(overlay.project(order)[0]?.nextForNewRequest).toBe(false);
    const fresh = order.map((item) => ({ ...item, activityRevision: 6, activeRequestCount: 1 }));
    overlay.acknowledge(fresh);
    expect(overlay.project(fresh)).toBe(fresh);
    expect(overlay.project(order)).toBe(order);
    expect(overlay.lastMemberKey).toBe(completed.memberKey);
  });

  test("image activity survives delayed polls without replacing backend readiness", () => {
    const model = "gpt-image-test";
    for (const [overrides, status] of [
      [{}, "rotation"],
      [{ operationalStatus: "unavailable", secretAvailable: false }, "unavailable"],
      [{ draining: true }, "draining"],
      [{ enabled: false, operationalStatus: "disabled" }, "disabled"],
    ] as const) {
      const account = member("account", "image-account", {
        models: [model], authState: { state: "active" }, ...overrides,
      });
      const base = [candidate(account.id, {
        runtimeId: 1, activityRevision: 0, available: status === "rotation",
        nextForNewRequest: false,
      })];
      const admitted = {
        runtimeId: 1, revision: 1, candidateId: account.id, memberKey: `account:${account.id}`, inFlight: 0,
        activeRequestCount: 1, activeModels: [{ model, requestCount: 1 }],
      };
      const activity = activityOverlay(admitted);
      const inventory = inventoryFor([account]);
      const project = (order: CandidateRuntimeSnapshot[]) => {
        activity.acknowledge(order);
        const effective = activity.project(order, inventory);
        const byMember = poolMemberRuntimeStates([account], effective);
        expect(poolMemberDisplayStatus(account, byMember.get(admitted.memberKey))).toBe(status);
        return poolActivityState([account], byMember, effective, activity.lastMemberKey);
      };
      expect(project(base).activeModels).toEqual([{ model, requestCount: 1 }]);
      const active = base.map((item) => ({ ...item, activityRevision: 1,
        activeRequestCount: 1, activeModels: admitted.activeModels }));
      expect(project(active).activeRequestTotal).toBe(1);
      expect(activity.project(active)).toBe(active);

      activity.record({ ...admitted, revision: 2, activeRequestCount: 0, activeModels: [] });
      expect(project(active).activeRequestTotal).toBe(0);
      const idle = base.map((item) => ({ ...item, activityRevision: 2 }));
      expect(project(idle).activeRequestTotal).toBe(0);
      expect(activity.project(idle)).toBe(idle);
    }
  });

  test("runtime replacement discards old activity without hiding its first new request", () => {
    const members = [member("account", "account"), member("account", "removed")];
    const order = [candidate("account", { runtimeId: 2, activityRevision: 0, nextForNewRequest: true })];
    const old = { runtimeId: 1, revision: 99, candidateId: "account", memberKey: "account:account", inFlight: 2, activeRequestCount: 2, activeModels: [] };
    const retired = { ...old, candidateId: "removed", memberKey: "account:removed" };
    const activity = activityOverlay(old, retired);
    const state = projectActivity(members, order, activity);
    expect(state.activeRequestTotal).toBe(0);
    expect(state.lastActivityMember).toBeNull();
    expect(activity.project(order)).toBe(order);
    const fresh = { ...old, runtimeId: 2, revision: 1, inFlight: 1, activeRequestCount: 1 };
    expect(activity.record(fresh)).toBe(true);
    expect(activity.record(old)).toBe(false);
    const result = activity.project(order);
    expect(result[0]?.activeRequestCount).toBe(1);
    expect(result[0]?.nextForNewRequest).toBe(false);
  });

  test("a late poll cannot resurrect a released request after its overlay was retired", () => {
    const stale = [candidate("account", { runtimeId: 1, activityRevision: 8, activeRequestCount: 1 })];
    const fresh = [candidate("account", { runtimeId: 1, activityRevision: 9, activeRequestCount: 0 })];
    expect(preferNewerRuntimeOrder(stale, fresh)).toBe(fresh);
    expect(preferNewerRuntimeOrder(fresh, stale)).toBe(fresh);
    const restarted = [candidate("account", { runtimeId: 2, activityRevision: 0 })];
    expect(preferNewerRuntimeOrder(fresh, restarted)).toBe(restarted);
    expect(preferNewerRuntimeOrder(restarted, fresh)).toBe(restarted);
    expect(preferNewerRuntimeOrder(restarted, [])).toEqual([]);
  });

  test("renders backend order without sorting by status or name", () => {
    const members = [
      member("account", "error", { label: "A", operationalStatus: "unavailable" }),
      member("account", "disabled", { label: "B", operationalStatus: "disabled" }),
      member("account", "wait", { label: "C", operationalStatus: "quotaWait" }),
      member("source", "source-ready", { name: "Z" }),
      member("account", "ready", { label: "Y" }),
    ];
    const order = ["source:source-ready", "account:ready", "account:wait", "account:error", "account:disabled"];
    expect(orderedPoolMembers(members, order).map((item) => item.id)).toEqual(["source-ready", "ready", "wait", "error", "disabled"]);
    expect(orderedPoolMembers(members, [])).toEqual(members);
    expect(orderedPoolMembers(members, ["account:disabled", ...order]).map((item) => item.id)).toEqual(["disabled", "source-ready", "ready", "wait", "error"]);
  });

  test("projects only pooled accounts and sources", () => {
    const runtime = {
      accounts: [{ id: "account-1", inPool: true }, { id: "account-2", inPool: false }],
      sources: [{ id: "source-2", inPool: true }, { id: "source-1", inPool: true }],
    } as unknown as RuntimeSnapshot;
    const members = poolMembersFromRuntime(runtime);
    expect(members.map((item) => `${item.kind}:${item.id}`)).toEqual([
      "account:account-1",
      "source:source-2",
      "source:source-1",
    ]);
  });

  test("maps protocol candidates back to source cards and preserves backend order", () => {
    const members = [member("source", "source-1"), member("account", "account-1")];
    const order = [candidate("account-1"), sourceRoute("source-1", "opaque-response-route")];
    const runtimeByMember = poolMemberRuntimeStates(members, order);
    expect(runtimeByMember.get("source:source-1")).toBe(order[1]);
    expect(orderedPoolMembers(members, ["account:account-1", "source:source-1"]).map((item) => item.id)).toEqual(["account-1", "source-1"]);
  });

  test("keeps backend identities distinct and retains members missing from a projection", () => {
    const members = [
      member("account", "first", { label: "First" }),
      member("account", "second", { label: "Second" }),
    ];
    members.push(member("source", "first"));
    expect(orderedPoolMembers(members, ["source:first", "account:removed", "source:first", "account:second"]).map((item) => `${item.kind}:${item.id}`))
      .toEqual(["source:first", "account:second", "account:first"]);
  });

  test("quota and credit changes cannot override the backend projection", () => {
    const window = (availableBasisPoints: number) => ({ availableBasisPoints });
    const members = [
      member("source", "api", { name: "Zenith API" }),
      member("account", "empty", {
        label: "Empty",
        quota: { primary: window(0), providerCreditsAvailable: true, availableCreditsMicroUnits: 40_000_000 },
        refreshState: { models: "stale", quota: "fresh" },
      }),
      member("account", "empty-lower", {
        label: "Empty lower",
        quota: { primary: window(0), providerCreditsAvailable: true, availableCreditsMicroUnits: 20_000_000 },
        refreshState: { models: "stale", quota: "fresh" },
      }),
      member("account", "lower", { label: "Lower", quota: { primary: window(7_800), secondary: window(9_000) }, refreshState: { quota: "fresh" } }),
      member("account", "leader", { label: "Leader", quota: { primary: window(8_300) }, refreshState: { quota: "fresh" } }),
    ];
    const order = ["source:api", "account:empty", "account:lower", "account:leader", "account:empty-lower"];
    expect(orderedPoolMembers(members, order).map((item) => item.id)).toEqual(["api", "empty", "lower", "leader", "empty-lower"]);
    expect(orderedPoolMembers(members)).toEqual(members);
  });

  test("live unavailable members cannot outrank ready members, even with a stale preview", () => {
    const members = [
      member("account", "disabled", { enabled: false, lastErrorCode: "invalid_grant" }),
      member("account", "draining", { draining: true }),
      member("account", "error", { operationalStatus: "unavailable" }),
      member("account", "wait-late"), member("account", "wait-soon"),
      member("account", "ready"), member("account", "no-secret", { secretAvailable: false }),
    ];
    const order = members.map((item) => candidate(item.id, item.id.startsWith("wait")
      ? { available: false, quotaWait: true, nextRetryAtMs: item.id === "wait-soon" ? 100 : 200, selectionRank: 0 }
      : { available: true, selectionRank: item.id === "ready" ? 1 : 0 }));
    const states = poolMemberRuntimeStates(members, order);
    expect(poolMemberDisplayStatus(members[0]!, states.get("account:disabled"))).toBe("disabled");
    expect(poolMemberStatusCounts(members, states)).toMatchObject({ rotation: 1, quotaWait: 2, disabled: 2 });
  });

  test("source aliases preserve preference and only wait when no binding is ready", () => {
    const members = [member("source", "source"), member("account", "account")];
    const order = [sourceRoute("source", "source::messages", { available: false, quotaWait: true }),
      sourceRoute("source", "source::responses", { selectionRank: 0 }), candidate("account", { selectionRank: 1 })];
    const states = poolMemberRuntimeStates(members, order);
    expect(states.get("source:source")).toMatchObject({ available: true, quotaWait: false, selectionRank: 0 });
    expect(orderedPoolMembers(members, ["source:source", "account:account"]).map((item) => item.id)).toEqual(["source", "account"]);
    expect(sameRuntimeOrder(order, order.map((item) => ({ ...item, selectionRank: 2 })))).toBe(false);
    expect(sameRuntimeOrder(order, order.map((item) => ({ ...item, quotaWait: false })))).toBe(false);
  });

  test("distinguishes cooldown, capacity, recovery and draining from terminal errors", () => {
    const ready = member("account", "account");
    const cooling = candidate("account", { available: false, nextRetryAtMs: 200 });
    expect(poolMemberDisplayStatus(ready, cooling)).toBe("cooldown");
    expect(poolMemberDisplayStatus(ready, candidate("account", { available: false, capacityWait: true, activeRequestCount: 1 }))).toBe("busy");
    expect(poolMemberDisplayStatus(member("account", "account", { operationalStatus: "unavailable" }),
      candidate("account", { available: false, activeRequestCount: 1 }))).toBe("unavailable");
    expect(poolMemberDisplayStatus(ready, candidate("account", { halfOpen: true }))).toBe("rotation");
    expect(poolMemberDisplayStatus({ ...ready, draining: true }, cooling)).toBe("draining");
    expect(poolMemberDisplayStatus(member("account", "account", { authState: { state: "requires_reauth" } }), cooling)).toBe("unavailable");
    expect(poolMemberDisplayStatus(member("account", "account", { routingBlockReason: "subscription_expired" }), cooling)).toBe("unavailable");
    expect(poolMemberDisplayStatus(ready, candidate("account", { available: false }))).toBe("rotation");
    expect(poolMemberDisplayStatus(ready, { ...cooling, available: true })).toBe("rotation");
    expect(poolMemberStatusCounts([ready], new Map([[cooling.memberKey, cooling]])))
      .toEqual({ rotation: 0, quotaWait: 0, waiting: 1, errors: 0, disabled: 0 });
    const source = member("source", "source", { operationalStatus: "unavailable" });
    const busySource = runtimeCandidate("source:source", { available: false, capacityWait: true });
    expect(poolMemberStatusCounts([source], new Map([[busySource.memberKey, busySource]])))
      .toEqual({ rotation: 0, quotaWait: 0, waiting: 1, errors: 0, disabled: 0 });
  });

  test("one failed catalog binding does not take a healthy source out of rotation", () => {
    const catalogIssue = { code: "upstream_insufficient_balance", status: 429, protocol: "messages", partial: true };
    for (const lastErrorCode of [null, catalogIssue.code]) {
      const source = member("source", "multi", { lastErrorCode, catalogIssue });
      expect(poolMemberDisplayStatus(source)).toBe("rotation");
      expect(poolMemberStatusCounts([source])).toMatchObject({ rotation: 1, errors: 0 });
      const wait = sourceRoute("multi", "multi", { available: false, balanceWait: true });
      expect(poolMemberDisplayStatus(source, wait)).toBe("paymentRequired");
      expect(poolMemberStatusCounts([source], new Map([["source:multi", wait]]))).toMatchObject({ rotation: 0, errors: 1 });
    }
  });

  test("source bindings retain full coverage and payment cause only when every route confirms them", () => {
    const members = [member("source", "source")];
    const paused = {
      available: false, allModelsHaveRetry: true, balanceWait: true,
      nextRetryAtMs: 500,
      modelRetries: [{ model: "synthetic-one", retryAtMs: 500 }, { model: "synthetic-two", retryAtMs: 600 }],
    };
    const first = sourceRoute("source", "responses", paused);
    const second = sourceRoute("source", "messages", {
      ...paused, modelRetries: [{ model: "SYNTHETIC-ONE", retryAtMs: 550 }, { model: "synthetic-two", retryAtMs: 700 }],
    });
    const combined = (other = second) => poolMemberRuntimeStates(members, [first, other]).get("source:source")!;
    expect(combined()).toMatchObject({ allModelsHaveRetry: true, balanceWait: true, available: false, nextRetryAtMs: 500 });
    expect(combined().modelRetries).toEqual(paused.modelRetries);
    expect(poolMemberDisplayStatus(members[0]!, combined())).toBe("paymentRequired");
    expect(poolMemberStatusCounts(members, new Map([["source:source", combined()]])))
      .toMatchObject({ errors: 1, waiting: 0, quotaWait: 0 });
    for (const allModelsHaveRetry of [undefined, false]) {
      expect(combined({ ...second, allModelsHaveRetry, balanceWait: false }))
        .toMatchObject({ allModelsHaveRetry: false, balanceWait: false });
    }
    expect(combined({ ...second, available: true })).toMatchObject({ allModelsHaveRetry: false, balanceWait: false, available: true });
    expect(sameRuntimeOrder([first], [{ ...first, balanceWait: false }])).toBe(false);
  });

  test("quota, cooldown and capacity waits have the same precedence for both member kinds", () => {
    for (const kind of ["account", "source"] as const) {
      const ready = member(kind, kind);
      const busy = runtimeCandidate(`${kind}:${ready.id}`, { available: false, capacityWait: true });
      const cooling = { ...busy, nextRetryAtMs: 200 };
      const quota = { ...cooling, quotaWait: true };
      expect(poolMemberDisplayStatus(ready, busy)).toBe("busy");
      expect(poolMemberDisplayStatus(ready, cooling)).toBe("cooldown");
      expect(poolMemberDisplayStatus(ready, quota)).toBe("quotaWait");
      expect(poolMemberDisplayStatus(ready, { ...quota, available: true })).toBe("rotation");
      expect(poolMemberDisplayStatus({ ...ready, secretAvailable: false }, quota)).toBe("unavailable");
    }
  });

  test("new activity invalidates the whole preference, not just its first member", () => {
    const members = [member("account", "a"), member("account", "b")];
    const order = [candidate("a", { activityRevision: 2, selectionRank: 1 }), candidate("b", { activityRevision: 2, selectionRank: 0, nextForNewRequest: true })];
    const activity = activityOverlay({ candidateId: "b", memberKey: "account:b", revision: 3, inFlight: 1, activeRequestCount: 1, activeModels: [] });
    const states = poolMemberRuntimeStates(members, activity.project(order, inventoryFor(members)));
    expect(states.get("account:a")?.selectionRank).toBeNull();
    expect(states.get("account:b")?.selectionRank).toBeNull();
    expect(orderedPoolMembers(members, ["account:a", "account:b"]).map((item) => item.id)).toEqual(["a", "b"]);
  });

  test("linked account metadata never substitutes a frontend ordering policy", () => {
    for (const kind of ["codex", "excel_bps"] as const) {
      const { accounts } = linkedQuotaPool(kind);
      const before = JSON.stringify(accounts);
      const visible = poolMembersFromRuntime({ accounts, sources: [] } as unknown as RuntimeSnapshot);
      const order = ["account:quota-900", "account:siwc", "account:quota-3400", "account:quota-2800"];
      expect(orderedPoolMembers(visible, order).map((item) => item.id))
        .toEqual(["quota-900", "siwc", "quota-3400", "quota-2800"]);
      expect(orderedPoolMembers(visible)).toEqual(visible);
      expect(JSON.stringify(accounts)).toBe(before);
      expect(visible).toHaveLength(4);
    }
  });

  test("linked observation changes await a new backend order", () => {
    const invalid: Record<string, (donor: AccountSummary, now: number) => void> = {
      stale: (a, now) => { a.quota.primary!.observedAtMs = now - 20 * 60_000; },
      future: (a, now) => { a.quota.primary!.observedAtMs = now + 60_000; },
      undated: (a) => { a.quota.primary!.observedAtMs = 0; },
      reset: (a, now) => { a.quota.primary!.resetAtMs = now - 1; },
      subscription: (a, now) => { a.subscription.activeUntilMs = now - 1; },
      missingCounter: (a) => { a.quota.primary!.availableBasisPoints = null; },
      invalidCounter: (a) => { a.quota.primary!.availableBasisPoints = 10_001; },
      exhausted: (a) => { a.quota.secondary!.availableBasisPoints = 0; },
      limit: (a) => { a.quota.limitReached = true; },
      failed: (a) => { a.quota.error = { code: "quota_failed", occurredAtMs: Date.now() }; },
      unavailable: (a) => { a.secretAvailable = false; },
      disabled: (a) => { a.enabled = false; },
      draining: (a) => { a.draining = true; },
      reauth: (a) => { a.authState = { state: "requires_reauth", reason: "invalidated_refresh_token" }; },
      recovery: (a) => { a.recoveryRequired = true; },
      unlinked: (a) => { a.routeGroupId = "unrelated"; },
    };
    for (const [reason, invalidate] of Object.entries(invalid)) {
      const { donor, members, now } = linkedQuotaPool();
      invalidate(donor, now);
      expect(orderedPoolMembers(members, ["account:quota-900", "account:siwc"])[0]?.id, reason).toBe("quota-900");
    }
  });

  test("resource-only snapshot changes are not discarded as unchanged activity", () => {
    const before = candidate("account", { resourceHeadroom: { quotaRemainingBasisPoints: 1_000, providerCreditsMicroUnits: 2_000_000, providerCreditsUnlimited: false } });
    expect(sameRuntimeOrder([before], [structuredClone(before)])).toBe(true);
    for (const change of [{ quotaRemainingBasisPoints: null }, { providerCreditsMicroUnits: null }, { providerCreditsUnlimited: true }]) {
      const after = { ...before, resourceHeadroom: { ...before.resourceHeadroom!, ...change } };
      expect(sameRuntimeOrder([before], [after])).toBe(false);
    }
  });

  test("derives active and last-used route state from runtime snapshots", () => {
    const members = [member("account", "active"), member("source", "source-last"), member("source", "source-next")];
    const order = [
      candidate("active", { available: false, activeRequestCount: 2, inFlight: 2, activeModels: [{ model: "gpt-5.4", requestCount: 2 }] }),
      sourceRoute("source-last", "source-last::responses", { available: false, lastUsedAtMs: 20 }),
      sourceRoute("source-next", "source-next::responses", { available: true, nextForNewRequest: true }),
    ];
    const state = poolActivityState(members, poolMemberRuntimeStates(members, order), order);
    expect(state.activeMembers.map((item) => item.id)).toEqual(["active"]);
    expect(state.activeRequestTotal).toBe(2);
    expect(state.activeModels).toEqual([{ model: "gpt-5.4", requestCount: 2 }]);
    expect(state.lastUsedMember?.id).toBe("source-last");
    expect(state.lastActivityMember).toBeNull();
  });

  test("preserves the last member after the overlay and its route are gone", () => {
    const members = [member("account", "account-top"), member("source", "stabilizer::team"), member("source", "stabilizer")];
    const order = [
      candidate("account-top", { available: true, nextForNewRequest: true }),
    ];
    const runtimeByMember = poolMemberRuntimeStates(members, order);
    const state = poolActivityState(members, runtimeByMember, order, "source:stabilizer::team");

    expect(state.lastActivityMember).toBe(members[1]);
    expect(state.lastUsedMember).toBeNull();
  });

  test("matches the last-used member by identity when timestamps are equal", () => {
    const members = [member("account", "account-first"), member("source", "source-last")];
    const order = [
      sourceRoute("source-last", "source-last::responses", { lastUsedAtMs: 20 }),
      candidate("account-first", { lastUsedAtMs: 20 }),
    ];
    const state = poolActivityState(members, poolMemberRuntimeStates(members, order), order);

    expect(state.lastUsedMember?.id).toBe("source-last");
  });

  test("does not assign a removed candidate's last use to another member", () => {
    const members = [member("account", "account-current")];
    const order = [
      candidate("account-removed", { lastUsedAtMs: 20 }),
      candidate("account-current", { lastUsedAtMs: 20 }),
    ];
    const state = poolActivityState(members, poolMemberRuntimeStates(members, order), order);

    expect(state.lastUsedMember).toBeNull();
  });

  test("shows an active account from the activity overlay before a stale order catches up", () => {
    const members = [member("account", "account-active"), member("source", "source-api-next", { models: ["gpt-5.4"] })];
    const order = [sourceRoute("source-api-next", "source-api-next::responses")];
    const activity = activityOverlay({
      revision: 11, candidateId: "account-active", memberKey: "account:account-active",
      inFlight: 1, activeRequestCount: 1, activeModels: [{ model: "gpt-5.4", requestCount: 1 }],
    });
    const state = projectActivity(members, order, activity);

    expect(state.activeMembers.map((item) => item.id)).toEqual(["account-active"]);
    expect(state.activeRequestTotal).toBe(1);
    expect(state.activeModels).toEqual([{ model: "gpt-5.4", requestCount: 1 }]);
  });

  test("an empty routing read acknowledges neither a new admission nor its release", () => {
    const account = member("account", "in-flight");
    const event = { candidateId: "binding", memberKey: "account:in-flight", runtimeId: 2, revision: 5,
      inFlight: 0, activeRequestCount: 1, activeModels: [{ model: "image-test", requestCount: 1 }] };
    const activity = activityOverlay(event);
    const inventory = inventoryFor([account]);
    activity.acknowledge([]);
    expect(activity.project([], inventory)).toMatchObject([{ memberKey: event.memberKey, available: false, activeRequestCount: 1 }]);

    expect(activity.record({ ...event, revision: 6, activeRequestCount: 0, activeModels: [] })).toBe(true);
    activity.acknowledge([]);
    expect(activity.project([], inventory)).toEqual([]);
    const stale = [candidate(account.id, { candidateId: event.candidateId, runtimeId: 2, activityRevision: 5,
      activeRequestCount: 1, activeModels: event.activeModels })];
    activity.acknowledge(stale);
    expect(activity.project(stale)[0]?.activeRequestCount).toBe(0);
    expect(activity.lastMemberKey).toBe(event.memberKey);
  });

  test("a new runtime event clears old snapshot counts without granting readiness", () => {
    const members = [member("account", "old"), member("account", "new")];
    const stale = [candidate("old", { runtimeId: 1, activityRevision: 100, inFlight: 3, activeRequestCount: 3,
      nextForNewRequest: true, selectionRank: 0 })];
    const event = { candidateId: "new-binding", memberKey: "account:new", runtimeId: 2, revision: 1,
      inFlight: 1, activeRequestCount: 1, activeModels: [] };
    const activity = activityOverlay(event);
    activity.acknowledge(stale);
    expect(activity.record({ ...event, runtimeId: 1, revision: 101 })).toBe(false);
    const effective = activity.project(stale, inventoryFor(members));
    expect(effective).toMatchObject([
      { memberKey: "account:new", available: false, activeRequestCount: 1 },
      { memberKey: "account:old", activeRequestCount: 0, inFlight: 0, nextForNewRequest: false, selectionRank: null },
    ]);
    expect(stale[0]?.activeRequestCount).toBe(3);
  });

  test("aggregates a missing route with a known route only for their actual owner", () => {
    const members = [
      member("source", "shared"),
      member("source", "shared::team", { models: ["gpt-5.4"] }),
      member("account", "shared::team", { models: ["gpt-5.4"] }),
    ];
    const order = [candidate("shared::team", { nextForNewRequest: true }),
      sourceRoute("shared::team", "opaque-image-route")];
    const activity = activityOverlay(
      { revision: 12, candidateId: "shared::team::responses", memberKey: "source:shared::team",
        inFlight: 2, activeRequestCount: 2, activeModels: [{ model: "gpt-5.4", requestCount: 2 }] },
      { revision: 12, candidateId: "opaque-image-route", memberKey: "source:shared::team",
        inFlight: 0, activeRequestCount: 1, activeModels: [{ model: "gpt-image-test", requestCount: 1 }] },
    );
    const effective = activity.project(order, inventoryFor(members));
    const runtimeByMember = poolMemberRuntimeStates(members, effective);
    const state = poolActivityState(members, runtimeByMember, effective, activity.lastMemberKey);

    expect(state.activeMembers).toEqual([members[1]]);
    expect(runtimeByMember.get("source:shared::team")?.inFlight).toBe(2);
    expect(runtimeByMember.get("account:shared::team")?.activeRequestCount).toBe(0);
    expect(runtimeByMember.get("source:shared")).toBeUndefined();
    expect(state.activeRequestTotal).toBe(3);
    expect(state.activeModels).toEqual([{ model: "gpt-5.4", requestCount: 2 }, { model: "gpt-image-test", requestCount: 1 }]);

    const updated = order.map((route) => ({ ...route, activityRevision: 12 }));
    const afterPoll = projectActivity(members, updated, activity);
    expect(afterPoll.activeRequestTotal).toBe(0);
    expect(afterPoll.lastActivityMember).toBe(members[1]);
  });

  test("activity on a reused route ID does not move work to the old owner", () => {
    const members = [member("account", "shared"), member("source", "shared", { operationalStatus: "unavailable" })];
    const order = [candidate("shared", { runtimeId: 1, activityRevision: 5 })];
    const event = {
      candidateId: "shared", memberKey: "source:shared", runtimeId: 2, revision: 1,
      activeRequestCount: 1, activeModels: [], inFlight: 1,
    };
    const activity = activityOverlay(event);
    const effective = activity.project(order, inventoryFor(members));
    const states = poolMemberRuntimeStates(members, effective);
    expect(states.get("account:shared")).toBe(order[0]);
    expect(states.get("source:shared")?.available).toBe(false);
    expect(poolActivityState(members, states, effective, activity.lastMemberKey).activeMembers).toEqual([members[1]]);
  });

  test("an unavailable source does not make a visible model routable", () => {
    const members = [member("source", "source", { operationalStatus: "unavailable", models: ["gpt-5.4"] })];
    expect(poolRoutingAvailability(members, ["gpt-5.4"], 0)).toBe("unavailable");
  });

  test("counts account and source errors without changing status semantics", () => {
    const members = [
      member("account", "ready"),
      member("account", "error", { quotaRefreshStatus: "failed", quota: { error: { code: "quota_transport" } } }),
      member("source", "source-error", { operationalStatus: "unavailable", lastErrorCode: "upstream_404" }),
      member("source", "disabled", { operationalStatus: "disabled" }),
      member("account", "quota", { operationalStatus: "quotaWait" }),
    ];
    expect(poolMemberStatusCounts(members)).toEqual({ rotation: 2, quotaWait: 1, waiting: 1, errors: 2, disabled: 1 });
  });

  test("unavailable accounts without an error code are counted, but busy accounts are not", () => {
    const accounts = [
      member("account", "unavailable", { operationalStatus: "unavailable" }),
      member("account", "busy", { operationalStatus: "unavailable" }),
    ];
    const states = new Map([
      ["account:unavailable", candidate("unavailable", { available: false })],
      ["account:busy", candidate("busy", { available: false, capacityWait: true, activeRequestCount: 1 })],
    ]);
    expect(poolMemberStatusCounts(accounts, states)).toEqual({ rotation: 0, quotaWait: 0, waiting: 1, errors: 1, disabled: 0 });
  });

  test("sums provider credits only for accounts currently in the pool", () => {
    const members = [
      member("account", "account-one", { quota: { availableCreditsMicroUnits: 1_250_000 } }),
      member("account", "account-two", { quota: { availableCreditsMicroUnits: 2_750_000 } }),
      member("account", "account-outside", { inPool: false, quota: { availableCreditsMicroUnits: 99_000_000 } }),
      member("source", "source-without-account-credits"),
    ];

    expect(poolProviderCreditsSummary(members)).toEqual({ kind: "finite", availableCredits: 4 });
  });

  test("shows unlimited provider credits and omits the summary without a ledger", () => {
    expect(poolProviderCreditsSummary([
      member("account", "unlimited", { quota: { providerCreditsUnlimited: true } }),
      member("account", "finite", { quota: { availableCreditsMicroUnits: 2_000_000 } }),
    ])).toEqual({ kind: "unlimited" });
    expect(poolProviderCreditsSummary([member("account", "missing"), member("source", "source-only")])).toBeNull();
  });

  test("omits a zero credit balance from the summary", () => {
    expect(poolProviderCreditsSummary([
      member("account", "empty", { quota: { availableCreditsMicroUnits: 0 } }),
    ])).toBeNull();
  });
});
