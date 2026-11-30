import { describe, expect, test } from "bun:test";
import { accountPlanOption, compareAccountPlans } from "../../../shared/frontend/accountPlans";

describe("account plan badges", () => {
  test("shows the current OpenAI Pro tiers and still recognizes the old labels", () => {
    const label = (planType: string) => accountPlanOption(planType, "Unknown").label;
    expect(label("prolite")).toBe("Pro 100");
    expect(label("Pro 5x")).toBe("Pro 100");
    expect(label("pro-100")).toBe("Pro 100");
    expect(label("pro")).toBe("Pro 200");
    expect(label("pro-20x")).toBe("Pro 200");
    expect(label("promax")).toBe("Pro 500");
    expect(label("PRO-500")).toBe("Pro 500");
    expect(label("plus")).toBe("Plus");
    expect(label("team")).toBe("Business");
  });

  test("missing plans keep the same key across languages and provider placeholders", () => {
    for (const label of ["Unknown", "Тариф не передан", "Unbekannt"]) {
      for (const plan of [null, " ", " UnKnOwN "]) {
        expect(accountPlanOption(plan, label)).toEqual({ id: "unknown", label });
      }
    }
  });

  test("orders Pro 100, 200, and 500 and keeps the Pro badge color", () => {
    const plans = ["promax", "pro", "prolite", "plus"].map((planType) => accountPlanOption(planType, "Unknown"));
    expect(plans.map((plan) => plan.id)).toEqual(["pro-500", "pro-200", "pro-100", "plus"]);
    expect(plans.slice(0, 3).every((plan) => plan.id.startsWith("pro"))).toBe(true);
    expect([...plans].sort(compareAccountPlans).map((plan) => plan.label)).toEqual(["Plus", "Pro 100", "Pro 200", "Pro 500"]);
  });
});
