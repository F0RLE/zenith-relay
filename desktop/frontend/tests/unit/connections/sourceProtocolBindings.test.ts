import { describe, expect, test } from "bun:test";
import {
  applyGroupProtocolEdits,
  sourceModelsWithCacheWritePricing,
  sourceProtocolCapabilities,
  type ProtocolBindingSource,
} from "@shared/sources/sourceProtocolBindings";
import type { SourceSummary } from "@/features/relay/api/types";

const nativeProtocols = (source: ProtocolBindingSource) => sourceProtocolCapabilities(source).nativeProtocols;

describe("source protocol bindings", () => {
  test("group edits preserve unedited choices and reset to automatic without mutating the snapshot", () => {
    const saved = Object.freeze({ openai: "responses", google: "gemini", anthropic: "messages" } as const);
    const changed = applyGroupProtocolEdits(saved, { openai: "chat_completions", google: null });
    expect(changed).toEqual({ openai: "chat_completions", anthropic: "messages" });
    expect(applyGroupProtocolEdits(changed, { openai: undefined })).toEqual({ anthropic: "messages" });
    expect(saved).toEqual({ openai: "responses", google: "gemini", anthropic: "messages" });
    expect(applyGroupProtocolEdits(undefined, { anthropic: "messages" })).toEqual({ anthropic: "messages" });
  });

  test("an explicit native Interactions route does not expose additional protocols", () => {
    const source = { wireApi:"gemini_interactions", models:["synthetic"], protocolBindings:[{wireApi:"gemini_interactions",adapter:"native",modelIds:["synthetic"]}] } satisfies Pick<SourceSummary,"wireApi"|"models"|"protocolBindings">;
    expect(sourceProtocolCapabilities(source)).toEqual({
      protocols: ["gemini_interactions"], nativeProtocols: new Set(["gemini_interactions"]),
    });
    expect(sourceModelsWithCacheWritePricing(source)).toEqual([]);
  });
  test("cache-write pricing follows Messages upstream routes", () => {
    const source = {
      wireApi: "responses",
      models: ["gpt-native", " Claude-Bridge ", "claude-native", "CLAUDE-BRIDGE", " "],
      protocolBindings: [
        { wireApi: "responses", adapter: "native", modelIds: ["gpt-native"] },
        { wireApi: "responses", adapter: "responses_to_messages", modelIds: ["claude-bridge", " CLAUDE-BRIDGE "] },
        { wireApi: "messages", adapter: "native", modelIds: ["claude-native", "claude-bridge"] },
      ],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceModelsWithCacheWritePricing(source)).toEqual([
      "Claude-Bridge",
      "claude-native",
    ]);
  });

  test("an implicit legacy native route inherits the indexed catalog in its saved order", () => {
    const source = { wireApi: "messages", models: [" Z ", "a", "z", " "] } satisfies ProtocolBindingSource;
    expect(sourceModelsWithCacheWritePricing(source)).toEqual(["Z", "a"]);
    expect(nativeProtocols(source)).toEqual(new Set(["messages"]));
  });

  test("preserves two Responses connector routes for one source", () => {
    const source = {
      wireApi: "responses",
      models: ["gpt-native", "claude-bridge"],
      protocolBindings: [
        {
          wireApi: "responses",
          adapter: "native",
          reasoningMode: "disabled",
          modelIds: ["gpt-native"],
        },
        {
          wireApi: "responses",
          adapter: "responses_to_messages",
          reasoningMode: "adaptive",
          modelIds: ["claude-bridge"],
        },
      ],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(nativeProtocols(source).has("responses")).toBe(true);
    expect(sourceModelsWithCacheWritePricing(source)).toEqual(["claude-bridge"]);
  });

  test("does not treat a bridge-only source as a direct Responses endpoint", () => {
    const source = {
      wireApi: "responses",
      models: ["claude-bridge"],
      protocolBindings: [{
        wireApi: "responses",
        adapter: "responses_to_messages",
        reasoningMode: "disabled",
        modelIds: ["claude-bridge"],
      }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(nativeProtocols(source).size).toBe(0);
  });

  test("keeps an explicit Gemini bridge available only through Responses", () => {
    const source = {
      wireApi: "responses",
      models: ["gemini-3-pro"],
      protocolBindings: [{
        wireApi: "responses",
        adapter: "responses_to_gemini",
        reasoningMode: "disabled",
        modelIds: ["gemini-3-pro"],
      }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceProtocolCapabilities(source)).toEqual({
      protocols: ["responses"], nativeProtocols: new Set(),
    });
  });

  test("does not add cache-write pricing for models absent from a Messages bridge", () => {
    const source = {
      wireApi: "responses",
      models: ["claude-bridge"],
      protocolBindings: [{
        wireApi: "responses",
        adapter: "responses_to_messages",
        reasoningMode: "disabled",
        modelIds: [],
      }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceProtocolCapabilities(source).protocols).toEqual(["responses"]);
    expect(sourceModelsWithCacheWritePricing(source)).toEqual([]);
  });

  test("keeps native Messages separate from the Responses route", () => {
    const source = {
      wireApi: "responses",
      models: ["gpt-native", "claude-messages"],
      protocolBindings: [
        {
          wireApi: "responses",
          adapter: "native",
          reasoningMode: "disabled",
          modelIds: ["gpt-native"],
        },
        {
          wireApi: "messages",
          adapter: "native",
          reasoningMode: "disabled",
          cacheWriteTtl: "1h",
          modelIds: ["claude-messages"],
        },
      ],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(nativeProtocols(source)).toEqual(new Set(["responses", "messages"]));
    expect(sourceModelsWithCacheWritePricing(source)).toEqual(["claude-messages"]);
  });

  test("uses the source catalog for a sole legacy-compatible empty binding", () => {
    const source = {
      wireApi: "messages",
      models: [" GPT-Legacy ", "gpt-legacy"],
      protocolBindings: [{
        wireApi: "messages",
        adapter: "native",
        reasoningMode: "disabled",
        modelIds: [],
      }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceModelsWithCacheWritePricing(source)).toEqual(["GPT-Legacy"]);
    expect(nativeProtocols(source).has("messages")).toBe(true);
  });

  test("does not expand an empty binding in a multi-route source", () => {
    const source = {
      wireApi: "responses",
      models: ["gpt-native", "claude-messages"],
      protocolBindings: [
        {
          wireApi: "responses",
          adapter: "native",
          reasoningMode: "disabled",
          modelIds: [],
        },
        {
          wireApi: "messages",
          adapter: "native",
          reasoningMode: "disabled",
          modelIds: ["claude-messages"],
        },
      ],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(nativeProtocols(source)).toEqual(new Set(["messages"]));
    expect(sourceModelsWithCacheWritePricing(source)).toEqual(["claude-messages"]);
  });

  for (const [wireApi, modelIds] of [
    ["responses", ["retired-model"]],
    ["messages", ["retired-model"]],
    ["responses", ["current-model", "retired-model"]],
  ] as const) {
    test(`does not expose ${wireApi} when a binding references unavailable models: ${modelIds.join(",")}`, () => {
      const source = {
        wireApi,
        models: ["current-model"],
        protocolBindings: [{ wireApi, adapter: "native", modelIds: [...modelIds] }],
      } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

      expect(nativeProtocols(source).size).toBe(0);
      expect(sourceModelsWithCacheWritePricing(source)).toEqual([]);
    });
  }

  for (const resolvedProtocolBindings of [[], [{ wireApi: "responses", adapter: "native", modelIds: [] }]] as const) {
    test(`does not expand the backend's empty resolved routes (${resolvedProtocolBindings.length} bindings)`, () => {
      const source = {
        wireApi: "responses",
        models: ["current-model"],
        protocolBindings: [{ wireApi: "responses", adapter: "native", modelIds: [] }],
        resolvedProtocolBindings: resolvedProtocolBindings.map(binding => ({ ...binding, modelIds: [...binding.modelIds] })),
      } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings" | "resolvedProtocolBindings">;

      expect(nativeProtocols(source).has("responses")).toBe(false);
      expect(sourceModelsWithCacheWritePricing(source)).toEqual([]);
    });
  }

  test("does not turn an adapter for another client protocol into a native route", () => {
    const source = {
      wireApi: "responses",
      models: ["current-model"],
      protocolBindings: [{ wireApi: "responses", adapter: "messages_to_responses", modelIds: ["current-model"] }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceProtocolCapabilities(source)).toEqual({ protocols: [], nativeProtocols: new Set() });
  });

  test("does not expose duplicate routes rejected by the backend", () => {
    const source = {
      wireApi: "responses",
      models: ["current-model"],
      protocolBindings: [
        { wireApi: "responses", adapter: "native", modelIds: ["current-model"] },
        { wireApi: "responses", adapter: "native", modelIds: ["current-model"] },
      ],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceProtocolCapabilities(source)).toEqual({ protocols: [], nativeProtocols: new Set() });
  });

  test("does not expose Messages cache TTL on a native Responses route", () => {
    const source = {
      wireApi: "responses",
      models: ["current-model"],
      protocolBindings: [{ wireApi: "responses", adapter: "native", cacheWriteTtl: "1h", modelIds: ["current-model"] }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceProtocolCapabilities(source)).toEqual({ protocols: [], nativeProtocols: new Set() });
  });

  test("keeps explicit manual models when the source catalog is not yet known", () => {
    const source = {
      wireApi: "messages",
      models: [],
      protocolBindings: [{ wireApi: "messages", adapter: "native", modelIds: [" Manual-Model ", "manual-model"] }],
    } satisfies Pick<SourceSummary, "wireApi" | "models" | "protocolBindings">;

    expect(sourceModelsWithCacheWritePricing(source)).toEqual(["Manual-Model"]);
    expect(nativeProtocols(source).has("messages")).toBe(true);
  });
});
