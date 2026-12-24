import { expect, test } from "bun:test";
import type { AccountSummary, RuntimeActivitySnapshot } from "@/features/relay/api/types";
import type { PoolMember } from "@/features/relay/poolHelpers";
import { poolMemberRuntimeStates, poolRoutingAvailability } from "@/features/relay/pages/pool/poolMembersModel";
import { activityOverlay, runtimeCandidate } from "../../support/runtimeFixtures";

function poolFixture(count: number) {
  const members = Array.from({ length: count }, (_, index) => ({
    id: `account-${index}`, kind: "account",
  } as PoolMember));
  const order = members.map(({ id }) => runtimeCandidate(`account:${id}`));
  return { members, order };
}

test("pool projection visits candidates linearly instead of scanning the pool per member", () => {
  const { members, order } = poolFixture(500);
  let candidateVisits = 0;
  for (const candidate of order) {
    const key = candidate.memberKey;
    Object.defineProperty(candidate, "memberKey", { get() { candidateVisits += 1; return key; } });
  }
  const projected = poolMemberRuntimeStates(members, order);
  expect(projected.size).toBe(members.length);
  expect(candidateVisits).toBe(members.length);
  for (const candidate of order) expect(projected.get(candidate.memberKey)).toBe(candidate);
});

test("runtime activity only reads inventory for missing routes, once per projection", () => {
  const { members, order } = poolFixture(4);
  const event: RuntimeActivitySnapshot = {
    candidateId: "account-0", memberKey: "account:account-0", revision: 1, inFlight: 1,
    activeRequestCount: 1, activeModels: [{ model: "gpt", requestCount: 1 }],
  };
  let inventoryReads = 0;
  const accounts = members.map(({ id }) => ({ id, inPool: true } as AccountSummary));
  const inventory = { sources: [], get accounts() { inventoryReads += 1; return accounts; } };
  const overlay = activityOverlay(event);
  expect(overlay.project(order, inventory)[0]?.activeRequestCount).toBe(1);
  expect(inventoryReads).toBe(0);

  overlay.record({ ...event, candidateId: "other-route-for-account-0", revision: 2 });
  overlay.record({ ...event, candidateId: "third-route-for-account-0", revision: 3 });
  const effective = overlay.project(order, inventory);
  expect(poolMemberRuntimeStates(members, effective).get(event.memberKey)?.activeRequestCount).toBe(3);
  expect(inventoryReads).toBe(1);
});

test("availability normalizes the catalog once per projection", () => {
  const { members } = poolFixture(500);
  for (const member of members) Object.assign(member, {
    inPool: true, enabled: true, operationalStatus: "rotation",
    secretAvailable: true, proxyAvailable: true, models: ["not-in-catalog"],
  });
  const catalog = Array.from({ length: 512 }, (_, index) => `model-${index}`);
  let reads = 0;
  for (let index = 0; index < catalog.length; index += 1) {
    const model = catalog[index];
    Object.defineProperty(catalog, index, { get() { reads += 1; return model; } });
  }
  expect(poolRoutingAvailability(members, catalog, 0)).toBe("noModels");
  expect(reads).toBe(catalog.length);

  members[499]!.models = ["MODEL-511"];

  // A new projection uses the current inventory, not a cross-snapshot cache.
  expect(poolRoutingAvailability(members, ["other-model"], 0)).toBe("noModels");
  expect(poolRoutingAvailability(members, [], 0)).toBe("noModels");
  expect(poolRoutingAvailability(members, catalog, 0)).toBe("ready");
  expect(reads).toBe(catalog.length * 2);
});

test("active or unavailable pools do not read the visible catalog", () => {
  const { members } = poolFixture(3);
  const catalog = ["synthetic"];
  Object.defineProperty(catalog, 0, { get() { throw new Error("catalog read without an eligible candidate"); } });
  expect(poolRoutingAvailability(members, catalog, 0)).toBe("unavailable");
  Object.assign(members[0]!, {
    inPool: true, enabled: true, operationalStatus: "rotation",
    secretAvailable: true, proxyAvailable: true, models: ["synthetic"],
  });
  expect(poolRoutingAvailability(members, catalog, 1)).toBe("active");
});

const measure = process.env.RELAY_MEASURE_POOL_PROJECTION === "1" ? test : test.skip;
measure("measure pool projection with synthetic inventories", () => {
  for (const size of [500, 1000]) {
    const { members, order } = poolFixture(size);
    for (let warmup = 0; warmup < 20; warmup += 1) poolMemberRuntimeStates(members, order);
    const samples: number[] = [];
    for (let index = 0; index < 100; index += 1) {
      const start = performance.now();
      const projected = poolMemberRuntimeStates(members, order);
      samples.push(performance.now() - start);
      expect(projected.size).toBe(size);
    }
    samples.sort((left, right) => left - right);
    console.info(JSON.stringify({ members: size, samples: samples.length,
      medianMs: samples[50], p95Ms: samples[95] }));
  }
});
