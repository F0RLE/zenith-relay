import { describe, expect, test } from "bun:test";
import { applyOwnerModelRule, modelRateInput, parseModelRate, setOwnerModelRate } from "../../src/features/owner/modelRules";
import type { OwnerModelRules } from "../../src/features/owner/modelRules";
import { previewModels } from "../../src/preview/models";
import retailRates from "../../../server/tests/fixtures/retail-rates.json";

const model = previewModels[0]!;

describe("pool-wide model rules", () => {
  test("seller edits round-trip the server rate precision and distinguish zero from unpublished", () => {
    expect(parseModelRate("0")).toBe("0.000000000000");
    expect(parseModelRate(" ")).toBeNull();
    expect(parseModelRate("0,123456789012")).toBe("0.123456789012");
    expect(parseModelRate("1000000")).toBe("1000000.000000000000");
    expect(parseModelRate("1.")).toBe("1.000000000000");
    for (const value of ["-1", "1e3", "1.0000000000001", "1,2.3", "Infinity", "9".repeat(19), "9".repeat(64)]) expect(parseModelRate(value)).toBeUndefined();
    for (const { wire } of retailRates.valid) expect(parseModelRate(modelRateInput(wire))).toBe(wire);
    expect(modelRateInput(null)).toBe("");
  });

  test("price edits retain enablement, other components, variants and original inventory", () => {
    const original = structuredClone(model);
    let rules: OwnerModelRules = { [model.id]: { enabled: false }, untouched: { enabled: false } };
    rules = setOwnerModelRate(rules, model, "standard-short", "input", "0.123456");
    rules = setOwnerModelRate(rules, model, "flex-short", "output", "0");
    const result = applyOwnerModelRule(model, rules[model.id]);
    expect(result.rates.input).toBe("0.123456000000");
    expect(result.rates.output).toBe(model.rates.output);
    expect(result.pricingVariants?.find(variant => variant.id === "standard-short")?.rates.input).toBe("0.123456000000");
    expect(result.pricingVariants?.find(variant => variant.id === "flex-short")?.rates.output).toBe("0.000000000000");
    expect(result.pricingVariants?.find(variant => variant.id === "standard-long")).toBe(model.pricingVariants?.find(variant => variant.id === "standard-long"));
    expect(result.comparison).toBeUndefined();
    expect(result.pricingVariants?.find(variant => variant.id === "standard-short")?.comparison).toBeUndefined();
    expect(rules[model.id]?.enabled).toBe(false);
    expect(rules.untouched).toEqual({ enabled: false });
    expect(model).toEqual(original);
  });

  test("server-supplied defaults apply to the featured offer without discarding other prices", () => {
    const result = applyOwnerModelRule(model, { rates: { input: null, output: "0" } });
    expect(result.rates.input).toBeNull();
    expect(result.pricingVariants?.[0]?.rates.input).toBeNull();
    expect(result.pricingVariants?.[0]?.rates.output).toBe("0");
    expect(result.pricingVariants?.[1]).toBe(model.pricingVariants?.[1]);
    expect(applyOwnerModelRule(model, { enabled: false })).toBe(model);
    const rules = {};
    expect(setOwnerModelRate(rules, model, "unknown", "input", "1")).toBe(rules);
    expect(setOwnerModelRate(rules, model, undefined, "input", "-1")).toBe(rules);
    expect(setOwnerModelRate(rules, model, undefined, "input", "9999999999999999999")).toBe(rules);
  });

});
