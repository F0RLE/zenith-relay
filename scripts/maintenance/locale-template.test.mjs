import { expect, test } from "bun:test";
import shared from "../../shared/frontend/i18n/en.json" with { type: "json" };
import { localeTemplate } from "./locale-template.mjs";

test("starters include shared English messages only when the target needs local translations", () => {
  const standalone = localeTemplate("en-x-starter");
  expect(standalone.automations).toMatchObject(shared.automations);
  expect(standalone.errors).toMatchObject(shared.moveErrors);
  const linked = localeTemplate("ru");
  expect(linked.automations).not.toHaveProperty("add");
  expect(linked.errors).not.toHaveProperty("account_move_busy");
  expect(linked.errors.account_move_unavailable).toBe(standalone.errors.account_move_unavailable);
});

test("translation starters preserve parameters and use the target's plural forms", () => {
  const source = { title: "Example", values: ["{{value}}"], count_one: "{{count}} item", count_other: "{{count}} items" };
  const template = localeTemplate("ar", source);
  for (const category of ["zero", "one", "two", "few", "many", "other"]) expect(template[`count_${category}`]).toContain("{{count}}");
  expect(localeTemplate("ja", source)).toEqual({ title: "Example", values: ["{{value}}"], count_other: "{{count}} items" });
  expect(source).toEqual({ title: "Example", values: ["{{value}}"], count_one: "{{count}} item", count_other: "{{count}} items" });
});

test("translation starters reject malformed locale tags", () => {
  expect(() => localeTemplate("../invalid")).toThrow();
});
