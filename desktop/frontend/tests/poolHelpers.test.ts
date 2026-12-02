import { describe, expect, test } from "bun:test";
import type { AccountSummary, CandidateRuntimeSnapshot, RuntimeSnapshot, SourceSummary } from "../src/features/relay/api/types";
import { toggle } from "../../../shared/frontend/collectionHelpers";
import { orderedPoolMembers } from "../src/features/relay/pages/pool/poolMembersModel";
import {
  currentPoolModelSummaries,
  groupModelSummaries,
  modelSummaries,
} from "../src/features/relay/modelSummaries";
import { activeModelCounts, applyRuntimeActivities, reconcileRuntimeActivityOverlay, routingOrderPositions, sameRuntimeOrder, upcomingModelRetries } from "../src/features/relay/routingOrder";
import { runtimeCandidateForMember } from "../src/features/relay/runtimeCandidateIndex";

function source(overrides: Partial<SourceSummary>): SourceSummary {
  return {
    id: "source",
    name: "Source",
    enabled: true,
    inPool: true,
    draining: false,
    operationalStatus: "rotation",
    baseUrl: "https://example.test/v1",
    wireApi: "responses",
    models: [],
    allowedModels: [],
    excludedModels: [],
    priority: 1,
    weight: 1,
    recoveryDelaySeconds: 0,
    apiEquivalent: { microUsd: 0, unpricedTokens: 0 },
    secretAvailable: true,
    lastErrorCode: null,
    ...overrides,
  };
}

function account(overrides: Partial<AccountSummary>): AccountSummary {
  return {
    id: "account",
    label: "Account",
    identityHint: "Account",
    enabled: true,
    inPool: true,
    draining: false,
    authState: { state: "ready" },
    health: "ready",
    operationalStatus: "rotation",
    models: [],
    allowedModels: [],
    excludedModels: [],
    priority: 1,
    weight: 1,
    apiEquivalent: { microUsd: 0, unpricedTokens: 0 },
    subscription: { planType: null, activeUntilMs: null, status: "active", updatedAtMs: null },
    quota: {},
    quotaRefreshStatus: "updated",
    secretAvailable: true,
    lastErrorCode: null,
    ...overrides,
  };
}

function runtime(overrides: Partial<RuntimeSnapshot>): RuntimeSnapshot {
  return {
    schemaVersion: 1,
    gateway: {
      running: true,
      baseUrl: "http://127.0.0.1:0",
      candidateCount: 0,
      visibleModelIds: [],
      maxRetryCandidates: 3,

      defaultServiceTier: "standard",
    },
    platform: "test",
    capabilities: { features: [] },
    sources: [],
    accounts: [],
    automations: [],
    wakeHistory: [],
    warnings: [],
    ...overrides,
  };
}

describe("pool helpers", () => {
  test("normalizes model metadata and preserves fallback catalog counts", () => {
    const explicit = runtime({
      gateway: {
        running: true,
        baseUrl: "http://127.0.0.1:0",
        candidateCount: 1,
        visibleModelIds: ["unused"],
        maxRetryCandidates: 3,

        defaultServiceTier: "standard",
        models: [{ id: "gpt-test", enabled: false, memberCount: 2, codexVisible: true, codexDisplayName: "", catalogProvider: "openai", catalogFamily: "gpt", inputMicroUsdPerMillion: null, outputMicroUsdPerMillion: null, customPrice: false }],
      },
    });
    expect(modelSummaries(explicit)[0]).toMatchObject({ codexDisplayName: "gpt-test", reasoningLevels: [], reasoningSupportedLevels: [], reasoningAllowedLevels: [], reasoningConfigurable: false });

    const fallback = modelSummaries(runtime({
      gateway: {
        running: true,
        baseUrl: "http://127.0.0.1:0",
        candidateCount: 1,
        visibleModelIds: ["gpt-test"],
        maxRetryCandidates: 3,

        defaultServiceTier: "standard",
      },
      accounts: [account({ models: ["GPT-TEST"] })],
    }));
    expect(fallback[0]).toMatchObject({ id: "gpt-test", memberCount: 1, enabled: true });
    expect(groupModelSummaries(fallback, [account({ models: ["GPT-TEST"] })]).map((group) => group.provider)).toEqual(["openai"]);
  });

  test("enriches a sparse gateway row with later reasoning and pricing data", () => {
    const snapshot = runtime({
      gateway: {
        running: true,
        baseUrl: "http://127.0.0.1:0",
        candidateCount: 1,
        visibleModelIds: [],
        maxRetryCandidates: 3,

        defaultServiceTier: "standard",
        models: [
          { id: "gpt-test", enabled: true, memberCount: 1, codexVisible: true, codexDisplayName: "gpt-test", catalogProvider: null, catalogFamily: null, inputMicroUsdPerMillion: null, outputMicroUsdPerMillion: null, customPrice: false },
          { id: "GPT-TEST", enabled: true, memberCount: 2, codexVisible: true, codexDisplayName: "GPT Test", catalogProvider: "openai", catalogFamily: "gpt", inputMicroUsdPerMillion: 10, outputMicroUsdPerMillion: 20, customPrice: true, reasoningLevels: ["low", "high"], reasoningSupportedLevels: ["low", "high"], reasoningConfigurable: true },
        ],
      },
    });

    expect(modelSummaries(snapshot)[0]).toMatchObject({
      id: "gpt-test",
      memberCount: 2,
      catalogProvider: "openai",
      inputMicroUsdPerMillion: 10,
      outputMicroUsdPerMillion: 20,
      reasoningLevels: ["low", "high"],
      reasoningConfigurable: true,
    });
  });

  test("catalog merging preserves explicit zero and false values without mutating source routes", () => {
    const snapshot = runtime({});
    snapshot.gateway.models = [
      {
        id: "gpt-test", enabled: true, memberCount: 1, codexVisible: true,
        codexDisplayName: "Local Model", customPrice: false,
        catalogName: "", catalogToolCall: false, catalogContextLimit: 0,
        inputMicroUsdPerMillion: 0, outputMicroUsdPerMillion: null,
        protocolRoutes: [{ clientWireApi: "responses", upstreamWireApi: "responses", features: { text: "confirmed" }, reasoningEfforts: ["low"] }],
      },
      {
        id: "GPT-TEST", enabled: true, memberCount: 2, codexVisible: true,
        codexDisplayName: "Discovered Model", customPrice: false,
        catalogName: "Discovered", catalogToolCall: true, catalogContextLimit: 128000,
        inputMicroUsdPerMillion: 100, outputMicroUsdPerMillion: 200,
        protocolRoutes: [{ clientWireApi: "responses", upstreamWireApi: "responses", features: { function_tools: "confirmed" }, reasoningEfforts: ["high", "low"] }],
      },
    ];
    const before = structuredClone(snapshot.gateway.models);
    expect(modelSummaries(snapshot)[0]).toMatchObject({
      codexDisplayName: "Local Model", catalogName: "Discovered",
      catalogToolCall: false, catalogContextLimit: 0,
      inputMicroUsdPerMillion: 0, outputMicroUsdPerMillion: 200,
      protocolRoutes: [{
        clientWireApi: "responses", upstreamWireApi: "responses",
        features: { text: "confirmed", function_tools: "confirmed" }, reasoningEfforts: ["low", "high"],
      }],
    });
    expect(snapshot.gateway.models).toEqual(before);
  });

  test("preserves scoped protocol token limits while filling sparse catalog data", () => {
    for (const initial of [null, { context: 1000, input: null }]) {
      const snapshot = runtime({});
      const model = {
        id: "gpt-test", enabled: true, memberCount: 1, codexVisible: true,
        codexDisplayName: "Synthetic", customPrice: false,
        inputMicroUsdPerMillion: null, outputMicroUsdPerMillion: null,
      };
      snapshot.gateway.models = [
        { ...model, protocolRoutes: [{
          clientWireApi: "responses", upstreamWireApi: "responses",
          features: {}, reasoningEfforts: [],
          ...(initial ? { tokenLimits: initial } : {}),
        }] },
        { ...model, id: "GPT-TEST", protocolRoutes: [{
          clientWireApi: "responses", upstreamWireApi: "responses",
          features: {}, reasoningEfforts: [],
          tokenLimits: { context: 2000, input: 1800, output: 200 },
        }, {
          clientWireApi: "messages", upstreamWireApi: "responses",
          features: {}, reasoningEfforts: [],
          tokenLimits: { context: 64000, input: 60000, output: 4000 },
        }] },
      ];
      const before = structuredClone(snapshot.gateway.models);
      const result = modelSummaries(snapshot)[0];
      expect(result.protocolRoutes).toMatchObject([{
        clientWireApi: "responses", upstreamWireApi: "responses",
        tokenLimits: { context: initial?.context ?? 2000, input: 1800, output: 200 },
      }, {
        clientWireApi: "messages", upstreamWireApi: "responses",
        tokenLimits: { context: 64000, input: 60000, output: 4000 },
      }]);
      const limits = result.protocolRoutes?.[0].tokenLimits;
      if (!limits) throw new Error("Expected scoped limits in the merged fixture");
      limits.context = 7;
      expect(snapshot.gateway.models).toEqual(before);
    }
  });

  test("merges protocol routes, reasoning levels, and both Claude cache write prices", () => {
    const snapshot = runtime({
      gateway: {
        running: true,
        baseUrl: "http://127.0.0.1:0",
        candidateCount: 1,
        visibleModelIds: [],
        maxRetryCandidates: 3,

        defaultServiceTier: "standard",
        models: [
          {
            id: "claude-test",
            enabled: true,
            memberCount: 1,
            codexVisible: true,
            codexDisplayName: "claude-test",
            inputMicroUsdPerMillion: 100,
            outputMicroUsdPerMillion: 300,
            customPrice: false,
            reasoningLevels: ["low"],
            reasoningSupportedLevels: ["low"],
            reasoningAllowedLevels: ["low"],
            protocolRoutes: [{
              clientWireApi: "responses",
              upstreamWireApi: "messages",
              features: { text: "confirmed" },
              reasoningEfforts: ["low"],
            }],
          },
          {
            id: "CLAUDE-TEST",
            enabled: true,
            memberCount: 1,
            codexVisible: true,
            codexDisplayName: "Claude Test",
            inputMicroUsdPerMillion: null,
            outputMicroUsdPerMillion: null,
            customPrice: false,
            cacheWrite5mMicroUsdPerMillion: 125,
            cacheWrite1hMicroUsdPerMillion: 110,
            reasoningLevels: ["high", "medium"],
            reasoningSupportedLevels: ["high", "medium"],
            reasoningAllowedLevels: ["high", "medium"],
            protocolRoutes: [{
              clientWireApi: "messages",
              upstreamWireApi: "messages",
              features: { function_tools: "confirmed" },
              reasoningEfforts: ["high", "medium"],
            }],
          },
        ],
      },
    });

    expect(modelSummaries(snapshot)[0]).toMatchObject({
      reasoningLevels: ["low", "medium", "high"],
      reasoningSupportedLevels: ["low", "medium", "high"],
      reasoningAllowedLevels: ["low", "medium", "high"],
      cacheWrite5mMicroUsdPerMillion: 125,
      cacheWrite1hMicroUsdPerMillion: 110,
      protocolRoutes: [
        { clientWireApi: "responses", upstreamWireApi: "messages" },
        { clientWireApi: "messages", upstreamWireApi: "messages" },
      ],
    });
  });

  test("counts physical pool members once and preserves complete backend metadata", () => {
    const snapshot = runtime({
      sources: [
        source({ id: "offline", enabled: false, secretAvailable: false, models: ["future"],
          protocolBindings: [{ wireApi: "messages", modelIds: ["FUTURE"] }] }),
        source({ id: "outside", inPool: false, models: ["future"] }),
      ],
      accounts: [account({ models: ["FUTURE"], secretAvailable: false })],
    });
    snapshot.gateway.models = [{ id: "future", enabled: false, memberCount: 2,
      catalogName: "Future Model", catalogProvider: "synthetic", codexDisplayName: "Future Model",
      inputMicroUsdPerMillion: 12, outputMicroUsdPerMillion: 34, customPrice: false,
      reasoningSupportedLevels: ["low", "high"], reasoningAllowedLevels: ["high"],
      reasoningLevels: ["high"], reasoningConfigurable: true, protocolRoutes: [],
    }];
    expect(currentPoolModelSummaries(snapshot)).toHaveLength(1);
    expect(currentPoolModelSummaries(snapshot)[0]).toMatchObject({
      id: "future", enabled: false, memberCount: 2, catalogName: "Future Model",
      inputMicroUsdPerMillion: 12, outputMicroUsdPerMillion: 34,
      reasoningSupportedLevels: ["low", "high"], reasoningLevels: ["high"], reasoningConfigurable: true,
    });
  });

  test("keeps binding-only models in pool order and counts each member once", () => {
    const snapshot = runtime({
      sources: [
        source({ id: "pooled", protocolBindings: [
          { wireApi: "responses", adapter: "native", modelIds: ["Binding-only", " binding-only "] },
          { wireApi: "messages", adapter: "native", modelIds: ["BINDING-ONLY"] },
        ] }),
        source({ id: "outside", inPool: false, models: ["outside-only"] }),
      ],
    });

    expect(currentPoolModelSummaries(snapshot)).toMatchObject([{ id: "Binding-only", memberCount: 1 }]);
    expect(modelSummaries(snapshot)).toMatchObject([
      { id: "Binding-only", memberCount: 0 },
      { id: "outside-only", memberCount: 1 },
    ]);
  });

  test("keeps every pooled provider model and its catalog group when the gateway rows lag", () => {
    const snapshot = runtime({
      gateway: {
        running: true,
        baseUrl: "http://127.0.0.1:0",
        candidateCount: 1,
        visibleModelIds: ["gpt-live"],
        maxRetryCandidates: 3,

        defaultServiceTier: "standard",
        // The derived rows currently contain only the native account model.
        models: [{ id: "gpt-live", enabled: true, memberCount: 1, codexVisible: true, codexDisplayName: "GPT Live", catalogProvider: "openai", catalogFamily: "gpt", inputMicroUsdPerMillion: null, outputMicroUsdPerMillion: null, customPrice: false }],
        modelCatalog: {
          "gpt-live": { catalogProvider: "openai", catalogFamily: "gpt" },
          "claude-live": { catalogProvider: "anthropic", catalogFamily: "claude" },
          "grok-live": { catalogProvider: "xai", catalogFamily: "grok" },
        },
      },
      sources: [source({
        id: "provider",
        models: ["claude-live", "grok-live"],
        protocolBindings: [{ wireApi: "messages", adapter: "native", modelIds: ["claude-live"] }],
      })],
      accounts: [account({ id: "account-a", models: ["gpt-live"] })],
    });

    const models = currentPoolModelSummaries(snapshot);
    expect(models.map((model) => model.id)).toEqual(["gpt-live", "claude-live", "grok-live"]);
    expect(groupModelSummaries(models, snapshot.accounts).map((group) => [group.provider, group.models.map((model) => model.id)])).toEqual([
      ["openai", ["gpt-live"]],
      ["anthropic", ["claude-live"]],
      ["xai", ["grok-live"]],
    ]);
  });

  test("keeps selection and numeric policy inputs bounded", () => {
    expect(toggle(["a"], "a")).toEqual([]);
    expect(toggle(["a"], "b")).toEqual(["a", "b"]);
  });

  test("shows the backend readiness order without deriving it from card status", () => {
    const healthy = { ...account({ id: "healthy", label: "Z" }), kind: "account" as const };
    const unavailable = { ...account({ id: "unavailable", label: "A", operationalStatus: "unavailable" }), kind: "account" as const };
    expect(orderedPoolMembers([unavailable, healthy], ["account:healthy", "account:unavailable"])
      .map((member) => member.id)).toEqual(["healthy", "unavailable"]);
  });

  test("sorts a multi-protocol source by its first protocol candidate", () => {
    const candidates: CandidateRuntimeSnapshot[] = [
      { candidateId: "zenith-api::responses", kind: "api_source", available: true, inFlight: 0, lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "zenith-api::messages", kind: "api_source", available: true, inFlight: 0, lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "gpt-pro", kind: "api_source", available: true, inFlight: 0, lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
    ];

    const order = routingOrderPositions(candidates);
    expect(order.get("zenith-api")).toBe(0);
    expect(orderedPoolMembers([
      { ...source({ id: "zenith-api", name: "Zenith API" }), kind: "source" },
      { ...source({ id: "gpt-pro", name: "GPT PRO" }), kind: "source" },
    ], ["source:zenith-api", "source:gpt-pro"]).map((member) => member.id)).toEqual(["zenith-api", "gpt-pro"]);
  });

  test("aggregates runtime state for a multi-protocol source card", () => {
    const state = runtimeCandidateForMember("zenith-api", "api_source", [
      { candidateId: "zenith-api::responses", kind: "api_source", available: false, inFlight: 1, activeRequestCount: 1, activeModels: [{ model: "gpt-test", requestCount: 1 }], modelRetries: [{ model: "gpt-test", retryAtMs: 500 }], lastUsedAtMs: 10, nextRetryAtMs: 500, halfOpen: false, dispatches: 2 },
      { candidateId: "zenith-api::messages", kind: "api_source", available: true, inFlight: 2, activeRequestCount: 2, activeModels: [{ model: "gpt-test", requestCount: 2 }], modelRetries: [{ model: "gpt-test", retryAtMs: 900 }, { model: "gpt-other", retryAtMs: 700 }], lastUsedAtMs: 20, nextRetryAtMs: 900, halfOpen: true, dispatches: 3 },
    ]);

    expect(state).toMatchObject({ candidateId: "zenith-api", available: true, inFlight: 3, activeRequestCount: 3, lastUsedAtMs: 20, nextRetryAtMs: 500, halfOpen: true, dispatches: 5 });
    expect(state?.activeModels).toEqual([{ model: "gpt-test", requestCount: 3 }]);
    expect(state?.modelRetries).toEqual([{ model: "gpt-test", retryAtMs: 500 }, { model: "gpt-other", retryAtMs: 700 }]);
  });

  test("keeps only future model retries in runtime display order", () => {
    const candidate = {
      candidateId: "account-a",
      kind: "oauth_account" as const,
      available: true,
      inFlight: 0,
      modelRetries: [
        { model: "later", retryAtMs: 900 },
        { model: "expired", retryAtMs: 100 },
        { model: "first", retryAtMs: 500 },
        { model: "second", retryAtMs: 500 },
      ],
      lastUsedAtMs: null,
      nextRetryAtMs: 500,
      halfOpen: false,
      dispatches: 0,
    };

    expect(upcomingModelRetries(candidate, 499)).toEqual([
      { model: "first", retryAtMs: 500 },
      { model: "second", retryAtMs: 500 },
      { model: "later", retryAtMs: 900 },
    ]);
  });

  test("applies an activity snapshot without mutating the previous order", () => {
    const order = [
      { candidateId: "account-a", kind: "oauth_account" as const, available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "source-b::messages", kind: "api_source" as const, available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
    ];
    const next = applyRuntimeActivities(order, [{
      revision: 1,
      candidateId: "source-b::messages",
      inFlight: 2,
      activeRequestCount: 2,
      activeModels: [{ model: "claude-opus", requestCount: 2 }],
    }]);

    expect(next).not.toBe(order);
    expect(next[0]).toMatchObject({ candidateId: "source-b::messages", inFlight: 2, activeRequestCount: 2, activeModels: [{ model: "claude-opus", requestCount: 2 }] });
    expect(next[1]).toMatchObject({ candidateId: "account-a", inFlight: 0, activeRequestCount: 0, activeModels: [] });
    expect(order[1]).toMatchObject({ inFlight: 0, activeRequestCount: 0, activeModels: [] });
    expect(applyRuntimeActivities(order, [{ revision: 2, candidateId: "missing", inFlight: 1, activeRequestCount: 1, activeModels: [] }])).toBe(order);
  });

  test("applies a burst once and keeps the last update per candidate", () => {
    const order = [
      { candidateId: "account-a", kind: "oauth_account" as const, available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "source-b", kind: "api_source" as const, available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
    ];
    const next = applyRuntimeActivities(order, [
      { revision: 1, candidateId: "source-b", inFlight: 1, activeRequestCount: 1, activeModels: [] },
      { revision: 2, candidateId: "source-b", inFlight: 0, activeRequestCount: 0, activeModels: [] },
      { revision: 3, candidateId: "account-a", inFlight: 2, activeRequestCount: 2, activeModels: [] },
    ]);

    expect(next.map((candidate) => candidate.candidateId)).toEqual(["account-a", "source-b"]);
    expect(next[0]).toMatchObject({ inFlight: 2, activeRequestCount: 2 });
    expect(next[1]).toMatchObject({ inFlight: 0, activeRequestCount: 0 });
    expect(order[0]).toMatchObject({ inFlight: 0, activeRequestCount: 0 });
  });

  test("activity ordering preserves ties, candidate identities, and the original snapshot", () => {
    const order: CandidateRuntimeSnapshot[] = ["idle-a", "active-b", "idle-c", "active-d", "idle-e"].map((candidateId) => ({
      candidateId, kind: "oauth_account", available: true,
      inFlight: candidateId.startsWith("active") ? 1 : 0,
      activeRequestCount: candidateId.startsWith("active") ? 1 : 0,
      lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0,
    }));
    const updated = applyRuntimeActivities(order, [{
      candidateId: "idle-e", revision: 1, inFlight: 2, activeRequestCount: 2, activeModels: [],
    }]);
    expect(updated.map((candidate) => candidate.candidateId)).toEqual(["active-b", "active-d", "idle-e", "idle-a", "idle-c"]);
    expect(updated[0]).toBe(order[1]);
    expect(updated[1]).toBe(order[3]);
    expect(order.map((candidate) => candidate.candidateId)).toEqual(["idle-a", "active-b", "idle-c", "active-d", "idle-e"]);
    expect(order[4]?.activeRequestCount).toBe(0);
  });

  test("active models aggregate sparse activity records without mutating their counters", () => {
    const activities = [
      { activeModels: [{ model: "GPT-test", requestCount: 2 }, { model: "", requestCount: 9 }, { model: "idle", requestCount: 0 }] },
      { activeModels: [{ model: "gpt-test", requestCount: 1 }, { model: "claude-test", requestCount: 1 }] },
      {},
    ];
    expect(activeModelCounts(activities)).toEqual([
      { model: "GPT-test", requestCount: 3 },
      { model: "claude-test", requestCount: 1 },
    ]);
    expect(activities[0]?.activeModels?.[0]?.requestCount).toBe(2);
  });

  test("drops a stale release tombstone when a fresh snapshot reports activity", () => {
    const overlay = new Map([
      ["account-a", { revision: 2, candidateId: "account-a", inFlight: 0, activeRequestCount: 0, activeModels: [] }],
    ]);
    reconcileRuntimeActivityOverlay([
      { candidateId: "account-a", kind: "oauth_account", available: true, inFlight: 1, activeRequestCount: 1, activeModels: [{ model: "gpt-5.4", requestCount: 1 }], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 1 },
    ], overlay);
    expect(overlay.size).toBe(0);
  });

  test("positions a multi-protocol source by its active binding", () => {
    const order = routingOrderPositions([
      { candidateId: "source-a::responses", kind: "api_source", available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "source-b", kind: "api_source", available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "source-a::messages", kind: "api_source", available: true, inFlight: 1, activeRequestCount: 1, activeModels: [{ model: "claude-opus", requestCount: 1 }], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 1 },
    ]);

    expect(order.get("source-a")).toBe(2);
  });

  test("applies a release event to a stale base order", () => {
    const base = [
      { candidateId: "account-a", kind: "oauth_account" as const, available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
      { candidateId: "source-b", kind: "api_source" as const, available: true, inFlight: 0, activeRequestCount: 0, activeModels: [], lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 0 },
    ];
    const active = applyRuntimeActivities(base, [{
      revision: 1,
      candidateId: "source-b",
      inFlight: 1,
      activeRequestCount: 1,
      activeModels: [{ model: "claude-opus", requestCount: 1 }],
    }]);
    expect(active[0].candidateId).toBe("source-b");

    // The base order can still contain the in-flight state when the release
    // event wins the race with the lightweight runtime poll. Replaying the
    // tombstone against the raw base must clear both the count and the move.
    const released = applyRuntimeActivities(base, [{
      revision: 2,
      candidateId: "source-b",
      inFlight: 0,
      activeRequestCount: 0,
      activeModels: [],
    }]);
    expect(released.map((candidate) => candidate.candidateId)).toEqual(["account-a", "source-b"]);
    expect(released[1]).toMatchObject({ inFlight: 0, activeRequestCount: 0, activeModels: [] });
  });

  test("uses only the Responses route for a pooled source", () => {
    const state = runtimeCandidateForMember("zenith-api", "api_source", [
      { candidateId: "zenith-api::messages", kind: "api_source", available: true, inFlight: 0, lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 1 },
      { candidateId: "zenith-api::responses", kind: "api_source", available: false, inFlight: 0, lastUsedAtMs: null, nextRetryAtMs: 2_000, halfOpen: false, dispatches: 1 },
    ], "responses", "messages");

    expect(state).toMatchObject({ available: false, nextRetryAtMs: 2_000 });
  });

  test("treats an unchanged live routing poll as the same order", () => {
    const order = [
      { candidateId: "account-a", kind: "oauth_account" as const, available: true, inFlight: 0, activeRequestCount: 1, activeModels: [{ model: "gpt-5.6-sol", requestCount: 1 }], modelRetries: [{ model: "gpt-5.6-luna", retryAtMs: 20 }], lastUsedAtMs: 5, nextRetryAtMs: 20, halfOpen: false, dispatches: 1 },
    ];
    expect(sameRuntimeOrder(order, order.map((item) => ({ ...item, activeModels: item.activeModels.map((model) => ({ ...model })), modelRetries: item.modelRetries.map((retry) => ({ ...retry })) })))).toBe(true);
    expect(sameRuntimeOrder(order, [{ ...order[0], available: false }])).toBe(false);
    expect(sameRuntimeOrder(order, [{ ...order[0], activeModels: [{ model: "gpt-5.6-sol", requestCount: 2 }] }])).toBe(false);
  });

  test("does not treat a legacy Messages source candidate as a pooled Responses route", () => {
    const state = runtimeCandidateForMember("messages-source", "api_source", [
      { candidateId: "messages-source", kind: "api_source", available: true, inFlight: 0, lastUsedAtMs: null, nextRetryAtMs: null, halfOpen: false, dispatches: 1 },
    ], "responses", "messages");

    expect(state).toBeUndefined();
  });
});
