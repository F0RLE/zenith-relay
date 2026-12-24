import { describe, expect, test } from "bun:test";
import { groupModels, uniqueModelIds } from "@shared/models/modelCatalog";
import { orderModelIdsBySnapshot } from "@/features/relay/modelCatalogSnapshot";
import {
  formatEditableModelPrice,
  formatModelPricePlaceholder,
  parseEditableModelPrice,
} from "@/features/relay/modelPricing";
import type { ModelSummary } from "@/features/relay/api/types";

function metadata(
  id: string,
  catalogProvider: string | null,
  catalogFamily: string | null,
): Pick<ModelSummary, "id" | "catalogProvider" | "catalogFamily"> {
  return { id, catalogProvider, catalogFamily };
}

describe("model metadata presentation", () => {
  test("keeps company groups and model order independently of catalog family", () => {
    const models = [
      metadata("new", "openai", "gpt-astra"),
      metadata("sol", "openai", "gpt-sol"),
      metadata("claude", "anthropic", "claude-opus"),
      metadata("terra", "openai", "gpt-terra"),
      metadata("newer-sol", "openai", "gpt-sol"),
      metadata("mini", "openai", "gpt-mini"),
      metadata("unclassified", "openai", null),
    ];
    const groups = groupModels(models, { metadata: (model) => model });
    expect(groups.map((group) => [group.id, group.label, group.models.map((item) => item.id)]))
      .toEqual([
        ["catalog-openai", "OpenAI", ["new", "sol", "terra", "newer-sol", "mini", "unclassified"]],
        ["catalog-anthropic", "Anthropic", ["claude"]],
      ]);
    const changedFamily = models.map((model) => ({ ...model, catalogFamily: "renamed" }));
    expect(groupModels(changedFamily, { metadata: (model) => model }).map((group) => group.id))
      .toEqual(groups.map((group) => group.id));
  });

  test("groups by backend metadata without parsing model IDs", () => {
    const models = [
      metadata("anything-1", "google", "gemini-flash"),
      metadata("private", null, null),
      metadata("anything-2", " GOOGLE ", "gemini-pro"),
      metadata("future", "new-lab", "new-family"),
    ];

    expect(groupModels(models, { metadata: (model) => model })
      .map((group) => [group.label, group.models.map((model) => model.id)]))
      .toEqual([
        ["Google", ["anything-1", "anything-2"]],
        ["Other", ["private"]],
        ["New Lab", ["future"]],
      ]);
  });

  test("formats catalog identity without changing its grouping key", () => {
    const models = [
      metadata("gpt", "openai", "gpt"),
      metadata("grok", "xai", "grok"),
      metadata("glm", "zai", "glm"),
    ];

    expect(groupModels(models, { metadata: (model) => model }).map((group) => group.label))
      .toEqual(["OpenAI", "xAI", "Z.ai"]);
  });

  test("merges native ChatGPT and catalog OpenAI models visually", () => {
    const models = [
      { ...metadata("native-new", null, null), nativeChatGpt: true },
      { ...metadata("api-model", "openai", "gpt-sol"), nativeChatGpt: false },
    ];

    expect(groupModels(models, {
      metadata: (model) => model,
      isNativeChatGpt: (model) => model.nativeChatGpt,
    }).map((group) => [group.provider, group.models.map((model) => model.id)]))
      .toEqual([["openai", ["native-new", "api-model"]]]);
  });

  test("keeps backend order and appends history-only models", () => {
    const summaries = [
      metadata("new", "openai", "gpt"),
      metadata("old", "openai", "gpt"),
    ] as ModelSummary[];
    expect(orderModelIdsBySnapshot(
      ["history", "old", "NEW", "history", "removed"],
      summaries,
    )).toEqual(["NEW", "old", "history", "removed"]);
    expect(uniqueModelIds([" First ", "first", "Second"])).toEqual([" First ", "Second"]);
    expect(orderModelIdsBySnapshot([" New "], summaries)).toEqual([" New "]);
  });

  test("keeps source order for models outside the current snapshot and deduplicates snapshot rows", () => {
    const summaries = [
      metadata("new", "openai", "gpt"),
      metadata("old", "openai", "gpt"),
      metadata("NEW", "openai", "gpt"),
    ] as ModelSummary[];
    expect(orderModelIdsBySnapshot(
      ["unknown-z", "old", "unknown-a", "new"],
      summaries,
    )).toEqual(["new", "old", "unknown-z", "unknown-a"]);
  });
});

describe("model pricing", () => {
  test("converts editable USD prices to integer micro-USD", () => {
    expect(parseEditableModelPrice("1.4")).toBe(1_400_000);
    expect(parseEditableModelPrice("1,4")).toBe(1_400_000);
    expect(formatEditableModelPrice(4_200_000)).toBe("4.2");
    expect(parseEditableModelPrice(" 0000000001,000001 ")).toBe(1_000_001);
    expect(parseEditableModelPrice("1.")).toBe(1_000_000);
    expect(parseEditableModelPrice("1000000,")).toBe(1_000_000_000_000);
    for (const input of ["", "1.0000001", "1000000.000001", "1000001", "-1", "1e3", ".1", "1,2.3"]) {
      expect(parseEditableModelPrice(input)).toBeNull();
    }
  });

  test("preserves the smallest rate, zero, and missing values", () => {
    expect(formatEditableModelPrice(1)).toBe("0.000001");
    expect(formatEditableModelPrice(999_999_999_999)).toBe("999999.999999");
    expect(formatModelPricePlaceholder(0)).toBe("0");
    expect(formatEditableModelPrice(null)).toBe("");
    expect(formatModelPricePlaceholder(undefined)).toBe("—");
  });
});
