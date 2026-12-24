import { describe, expect, test } from "bun:test";
import type { CandidateRuntimeSnapshot, SourceSummary } from "@/features/relay/api/types";
import { filterAndSortSources, sourceListProtocols, sourceStatus } from "@/features/relay/pages/connections/sourceListModel";

const source = (id: string, overrides: Partial<SourceSummary> = {}): SourceSummary => ({
  id,
  name: id,
  enabled: true,
  inPool: true,
  draining: false,
  operationalStatus: "rotation",
  baseUrl: `https://${id}.example`,
  wireApi: "responses",
  models: ["gpt"],
  allowedModels: [],
  excludedModels: [],
  priority: 1,
  weight: 1,
  recoveryDelaySeconds: 0,
  apiEquivalent: { microUsd: 0, pricedTokens: 0, unpricedTokens: 0 },
  secretAvailable: true,
  lastErrorCode: null,
  ...overrides,
});

describe("source list model", () => {
  test("follows runtime order and uses the name only as a tie-break", () => {
    const sources = [source("b"), source("a"), source("c")];
    const order = new Map([["source:c", 0], ["source:a", 1]]);
    expect(filterAndSortSources(sources, "", "runtime", "asc", order).map((item) => item.id)).toEqual(["c", "a", "b"]);
  });

  test("sorts status by availability and reverses a chosen column", () => {
    const sources = [
      source("ready", { operationalStatus: "rotation", models: ["a"] }),
      source("down", { operationalStatus: "unavailable", models: ["a", "b", "c"] }),
      source("off", { operationalStatus: "disabled", models: ["a", "b"] }),
    ];
    expect(filterAndSortSources(sources, "", "status", "asc", new Map()).map((item) => item.id)).toEqual(["off", "down", "ready"]);
    expect(filterAndSortSources(sources, "", "models", "desc", new Map()).map((item) => item.id)).toEqual(["down", "off", "ready"]);
  });

  test("filters by name, host, and model without changing the source list", () => {
    const sources = [
      source("alpha", { baseUrl: "https://api.example", models: ["claude"] }),
      source("beta", { name: "Backup", models: ["gpt"] }),
    ];
    expect(filterAndSortSources(sources, "  bAcKuP  ", "name", "asc", new Map()).map((item) => item.id)).toEqual(["beta"]);
    expect(filterAndSortSources(sources, "api.example", "name", "asc", new Map()).map((item) => item.id)).toEqual(["alpha"]);
    expect(filterAndSortSources(sources, "claude", "name", "asc", new Map()).map((item) => item.id)).toEqual(["alpha"]);
    expect(sources.map((item) => item.id)).toEqual(["alpha", "beta"]);
  });

  test("sorts by host and port with ascending name and ID ties in either direction", () => {
    const sources = Object.freeze([
      source("raw", { baseUrl: "z.invalid" }),
      source("port", { baseUrl: "https://a.example:9000/v1" }),
      source("c", { name: "Second", baseUrl: "https://a.example/v1" }),
      source("b", { name: "First", baseUrl: "http://a.example/v2" }),
      source("a", { name: "First", baseUrl: "https://a.example/v3" }),
    ]);
    const order = new Map();
    expect(filterAndSortSources(sources, "  ", "server", "asc", order).map(({ id }) => id))
      .toEqual(["a", "b", "c", "port", "raw"]);
    expect(filterAndSortSources(sources, "", "server", "desc", order).map(({ id }) => id))
      .toEqual(["raw", "port", "a", "b", "c"]);
  });

  test("search skips unnecessary route validation and shares resolved capabilities with launch", () => {
    const entry = source("alpha", {
      wireApi: "messages",
      protocolBindings: [{ wireApi: "messages", modelIds: ["gpt"] }],
    });
    const resolved = [{ wireApi: "responses", adapter: "responses_to_messages", modelIds: ["gpt"] }] as const;
    let bindingReads = 0;
    Object.defineProperty(entry, "resolvedProtocolBindings", { get: () => {
      bindingReads += 1;
      return resolved;
    } });
    const search = (query: string) => filterAndSortSources([entry], query, "name", "asc", new Map());
    expect(search("  ")).toEqual([entry]);
    expect(search("gpt")).toEqual([entry]);
    expect(bindingReads).toBe(0);
    expect(search(" ReSpoNses ")).toEqual([entry]);
    const readsAfterSearch = bindingReads;
    expect(readsAfterSearch).toBeGreaterThan(0);
    expect(sourceListProtocols(entry).nativeProtocols.size).toBe(0);
    expect(search("messages")).toEqual([]);
    expect(bindingReads).toBe(readsAfterSearch);

    const refreshed = { ...entry, resolvedProtocolBindings: [{ wireApi: "responses", modelIds: ["gpt"] }] } satisfies SourceSummary;
    expect(sourceListProtocols(refreshed).nativeProtocols.has("responses")).toBe(true);
  });

  test("source readiness does not claim account rotation or depend on pool membership", () => {
    for (const inPool of [true, false]) {
      expect(sourceStatus(source("api", { inPool }), undefined, 100)).toEqual({ key: "ready", tone: "ready" });
    }
  });

  test("source-owned failures and draining take precedence over readiness", () => {
    const cases: Array<[Partial<SourceSummary>, string, string]> = [
      [{ enabled: false, lastErrorCode: "synthetic_error" }, "disabled", "disabled"],
      [{ secretAvailable: false }, "keyMissing", "error"],
      [{ draining: true }, "draining", "warning"],
      [{ lastErrorCode: "synthetic_error" }, "error", "error"],
      [{ operationalStatus: "unavailable" }, "unavailable", "error"],
      [{ operationalStatus: "quotaWait" }, "retryWait", "warning"],
    ];
    for (const [overrides, key, tone] of cases) {
      expect(sourceStatus(source("api", overrides), undefined, 100)).toEqual({ key, tone });
    }
    expect(sourceStatus(source("api"), undefined, 100, false).key).toBe("disabled");
  });

  test("source status retains runtime recovery and bounded retry states", () => {
    const candidate: CandidateRuntimeSnapshot = {
      candidateId: "api", kind: "api_source", available: false, inFlight: 0,
      lastUsedAtMs: null, nextRetryAtMs: 200, halfOpen: false, dispatches: 0,
    };
    expect(sourceStatus(source("api"), candidate, 100)).toEqual({ key: "retryWait", tone: "warning" });
    expect(sourceStatus(source("api"), candidate, 200)).toEqual({ key: "ready", tone: "ready" });
    expect(sourceStatus(source("api"), { ...candidate, halfOpen: true }, 100)).toEqual({ key: "recovering", tone: "info" });
  });

  test("a partial catalog failure warns without overriding actual runtime evidence", () => {
    const catalogIssue = { code: "upstream_insufficient_balance", status: 429, protocol: "messages", partial: true } as const;
    const candidate = { available: false, nextRetryAtMs: null, halfOpen: false };
    for (const lastErrorCode of [null, catalogIssue.code]) {
      const item = source("api", { catalogIssue, lastErrorCode });
      expect(sourceStatus(item)).toEqual({ key: "catalogRefreshFailed", tone: "warning" });
      expect(sourceStatus(item, { ...candidate, balanceWait: true }).key).toBe("paymentRequired");
      expect(sourceStatus(item, { ...candidate, quotaWait: true }).key).toBe("retryWait");
      expect(sourceStatus(item, { ...candidate, halfOpen: true }).key).toBe("recovering");
      expect(sourceStatus({ ...item, operationalStatus: "unavailable" }).key).toBe("unavailable");
      expect(sourceStatus({ ...item, lastErrorCode: "source_runtime_invalid" }).key).toBe("error");
    }
    for (const lastErrorCode of [null, catalogIssue.code]) {
      expect(sourceStatus(source("api", { lastErrorCode,
        catalogIssue: { ...catalogIssue, partial: false } })).key).toBe("paymentRequired");
    }
  });

  test("source status distinguishes occupied capacity and quota waits without retry dates", () => {
    const candidate: CandidateRuntimeSnapshot = {
      candidateId: "api", kind: "api_source", available: false, capacityWait: true, inFlight: 1,
      lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 1,
    };
    expect(sourceStatus(source("api", { operationalStatus: "unavailable" }), candidate, 100))
      .toEqual({ key: "busy", tone: "warning" });
    expect(sourceStatus(source("api"), { ...candidate, capacityWait: false, quotaWait: true }, 100))
      .toEqual({ key: "retryWait", tone: "warning" });
    expect(sourceStatus(source("api", { secretAvailable: false }), candidate, 100).key).toBe("keyMissing");
    expect(sourceStatus(source("api"), { ...candidate, available: true }, 100).key).toBe("ready");
    expect(sourceStatus(source("api"), { ...candidate, balanceWait: true, nextRetryAtMs: 200 }, 100))
      .toEqual({ key: "paymentRequired", tone: "error" });
    expect(sourceStatus(source("api"), { ...candidate, balanceWait: true, available: true }, 100).key).toBe("ready");
    expect(sourceStatus(source("api", { enabled: false }), { ...candidate, balanceWait: true }, 100).key).toBe("disabled");
    expect(sourceStatus(source("api", { secretAvailable: false }), { ...candidate, balanceWait: true }, 100).key).toBe("keyMissing");
  });
});
