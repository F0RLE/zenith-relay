import { describe, expect, test } from "bun:test";
import { toggleReasoningLevel } from "@/features/relay/pages/pool/modelReasoningPolicy";
import { normalizeReasoningSelection } from "@/features/relay/pages/pool/modelRulesModel";
import { normalizeReasoningEffort, sortReasoningEfforts } from "@/features/relay/poolFormatting";

describe("model reasoning policy", () => {
  test("keeps custom controls in discovery order after known efforts", () => {
    expect(sortReasoningEfforts(["z-new", "Max", "low", "a-new", "max", "very high"]))
      .toEqual(["low", "xhigh", "max", "z-new", "a-new"]);
  });

  test("normalizes detected levels but preserves an explicit empty policy", () => {
    expect(normalizeReasoningSelection(["low", "high"], ["HIGH", "low"])).toEqual(["low", "high"]);
    expect(normalizeReasoningSelection(["medium"], [])).toEqual([]);
    expect(normalizeReasoningSelection(["high", "low"], ["low", "high"])).toEqual(["high", "low"]);
  });

  test("toggles normalized levels immutably", () => {
    const current = ["low"];
    expect(toggleReasoningLevel(["low", "high"], current, "high")).toEqual(["low", "high"]);
    expect(toggleReasoningLevel(["low", "high"], current, "low")).toEqual([]);
    expect(toggleReasoningLevel(["low", "medium", "max"], ["low", "max"], "medium"))
      .toEqual(["low", "medium", "max"]);
    expect(normalizeReasoningEffort("  X_HIGH ")).toBe("xhigh");
  });

});
