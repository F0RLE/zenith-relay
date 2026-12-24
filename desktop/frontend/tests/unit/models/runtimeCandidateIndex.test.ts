import { describe, expect, test } from "bun:test";
import { indexRuntimeCandidates } from "@/features/relay/runtimeCandidateIndex";
import { runtimeCandidate } from "../../support/runtimeFixtures";

describe("runtime candidate index", () => {
  test("cards, positions and route locks share one scan of the order", () => {
    const order = Array.from({ length: 600 }, (_, index) => runtimeCandidate(`account:account-${index}`));
    order.push(runtimeCandidate("account:account-599", { candidateId: "account-route", inFlight: 1 }));
    order.push(runtimeCandidate("account:reported", { activeRequestCount: 1 }));
    order.push(runtimeCandidate("source:account-598", { activeRequestCount: 1 }));
    let visits = 0;
    const snapshot = new Proxy(order, {
      get(target, key, receiver) {
        if (typeof key === "string" && /^\d+$/.test(key)) visits += 1;
        return Reflect.get(target, key, receiver);
      },
    });
    for (let index = 0; index < 600; index += 1) {
      const { get, positions, isBusy } = indexRuntimeCandidates(snapshot);
      const key = `account:account-${index}`;
      expect(isBusy(key)).toBe(index === 599);
      expect(positions.get(key)).toBe(index);
      expect(get(key)?.activeRequestCount).toBe(0);
    }
    const index = indexRuntimeCandidates(snapshot);
    expect(index.isBusy("account:reported")).toBe(true);
    expect(index.isBusy("account:account-598")).toBe(false);
    expect(visits).toBe(order.length);
    expect(indexRuntimeCandidates(order.slice(0, 600)).isBusy("account:account-599")).toBe(false);
  });

  test("aggregates only routes of the exact owner across overlapping IDs", () => {
    const order = [
      runtimeCandidate("account:shared::nested"),
      runtimeCandidate("source:shared::nested", { candidateId: "idle-route" }),
      runtimeCandidate("source:shared::nested", { candidateId: "shared::nested::messages", activeRequestCount: 2, inFlight: 2 }),
      runtimeCandidate("source:shared::nested", { candidateId: "unrelated-route-id", activeRequestCount: 1 }),
      runtimeCandidate("source:shared", { candidateId: "shared::nested::responses", activeRequestCount: 5 }),
      runtimeCandidate("source:legacy", { candidateId: "legacy::responses", memberKey: "", activeRequestCount: 10 }),
    ];
    const original = structuredClone(order);
    const { get, positions } = indexRuntimeCandidates(order);
    const combined = get("source:shared::nested");
    expect(get("account:shared::nested")).toBe(order[0]);
    expect(combined).toMatchObject({ activeRequestCount: 3, inFlight: 2 });
    expect(indexRuntimeCandidates(order).get("source:shared::nested")).toBe(combined);
    expect(positions.get("source:shared::nested")).toBe(2);
    expect(get("source:shared")).toBe(order[4]);
    for (const key of ["source:shared::nested::messages", "account:shared", "source:legacy"]) {
      expect(get(key)).toBeUndefined();
    }
    expect(order).toEqual(original);
  });

  test("indexes are scoped to the supplied snapshot, not a process-global cache", () => {
    const before = runtimeCandidate("account:one");
    const after = { ...before, available: false };
    expect(indexRuntimeCandidates([before]).get("account:one")).toBe(before);
    expect(indexRuntimeCandidates([after]).get("account:one")).toBe(after);
    expect(indexRuntimeCandidates().get("account:one")).toBeUndefined();
  });
});
