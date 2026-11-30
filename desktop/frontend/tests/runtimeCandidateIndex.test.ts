import { describe, expect, test } from "bun:test";
import type { CandidateRuntimeSnapshot, RuntimeActivitySnapshot } from "../src/features/relay/api/types";
import { activeRuntimeCandidateIds, createRuntimeCandidateLookup, indexCandidatesByMember, runtimeCandidateForMember } from "../src/features/relay/runtimeCandidateIndex";

function candidate(candidateId: string, kind: CandidateRuntimeSnapshot["kind"], active = false): CandidateRuntimeSnapshot {
  return {
    candidateId, kind, available: true, inFlight: Number(active), activeRequestCount: Number(active),
    activeModels: active ? [{ model: "synthetic-model", requestCount: 1 }] : [],
    dispatches: 1, lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false,
  };
}

describe("runtime candidate index", () => {
  test("account route locks share one activity scan and release on the next snapshot", () => {
    const order = Array.from({ length: 600 }, (_, index) => candidate(`account-${index}`, "oauth_account"));
    const exact = "account-599";
    order.push({ ...candidate(exact, "oauth_account"), inFlight: 1 });
    order.push({ ...candidate("reported", "oauth_account"), activeRequestCount: 1 });
    let visits = 0;
    const snapshot = new Proxy(order, {
      get(target, key, receiver) {
        if (typeof key === "string" && /^\d+$/.test(key)) visits += 1;
        return Reflect.get(target, key, receiver);
      },
    });
    for (let index = 0; index < 600; index += 1) {
      expect(activeRuntimeCandidateIds(snapshot).has(`account-${index}`)).toBe(index === 599);
    }
    expect(activeRuntimeCandidateIds(snapshot).has("reported")).toBe(true);
    expect(visits).toBe(order.length);
    expect(activeRuntimeCandidateIds(order.slice(0, 600)).size).toBe(0);
  });

  test("preserves aggregation, protocol filters and exact kind across overlapping IDs", () => {
    const order = [
      candidate("shared", "oauth_account"), candidate("shared::messages", "api_source", true),
      candidate("shared::responses", "api_source"), candidate("shared", "api_source"),
      candidate("shared-extra::responses", "api_source", true),
      candidate("shared::nested::responses", "api_source", true),
      candidate("shared::messages", "oauth_account"),
    ];
    const original = structuredClone(order);
    const lookup = createRuntimeCandidateLookup(order);
    for (const id of ["shared", "shared-extra", "shared::nested", "shared::messages", "missing"]) {
      for (const kind of ["oauth_account", "api_source"] as const) {
        for (const protocol of ["all", "responses"] as const) {
          for (const wire of ["messages", "responses", undefined] as const) {
            expect(lookup(id, kind, protocol, wire)).toEqual(runtimeCandidateForMember(id, kind, order, protocol, wire));
          }
        }
      }
    }
    expect(lookup("shared", "oauth_account")).toBe(order[0]);
    expect(order).toEqual(original);
  });

  test("indexes kindless activity by exact account ID and all source prefixes", () => {
    const activity = (candidateId: string): RuntimeActivitySnapshot => ({
      candidateId, runtimeId: 1, revision: 1, inFlight: 1, activeRequestCount: 1, activeModels: [],
    });
    const activities = [activity("one::responses"), activity("one::nested::messages"), activity("one"), activity("one-more")];
    const lookup = indexCandidatesByMember(activities);
    expect(lookup("one", "oauth_account")).toEqual([activities[2]]);
    expect(lookup("one", "api_source")).toEqual(activities.slice(0, 3));
    expect(lookup("one::nested", "api_source")).toEqual([activities[1]]);
    expect(lookup("missing", "api_source")).toEqual([]);
  });

  test("indexes are scoped to the supplied snapshot, not a process-global cache", () => {
    const before = candidate("one", "oauth_account");
    const after = { ...before, available: false };
    expect(createRuntimeCandidateLookup([before])("one", "oauth_account")).toBe(before);
    expect(createRuntimeCandidateLookup([after])("one", "oauth_account")).toBe(after);
    expect(createRuntimeCandidateLookup([])("one", "oauth_account")).toBeUndefined();
  });
});
