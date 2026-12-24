import { describe, expect, test } from "bun:test";
import { modelIdKey, orderByModelIds } from "@shared/models/modelCatalog";
import { catalogCompanyLabel, groupCatalogCompanies, moveCatalogBlock } from "@/features/models/catalogOrder";
import type { CustomerModel } from "@/features/models/model";
import { loadLocale, translate } from "@/i18n/catalog";

const model = (id: string, publisher?: string): CustomerModel => ({ id, name: id, ...(publisher ? { publisher } : {}), protocols: [], rates: { input: "0.00001" } });
const catalog = [model("a1", "OpenAI"), model("b1", "Anthropic"), model("a2", "OpenAI"), model("b2", "Anthropic"), model("g1", "Google")];
const ids = (models: readonly CustomerModel[]) => models.map(model => model.id);
const orderedGroups = (models: readonly CustomerModel[], order: readonly string[]) =>
  groupCatalogCompanies(orderByModelIds(models, order.map(modelIdKey), model => modelIdKey(model.id)));

describe("company catalog order", () => {
  test("uses catalog identity, not model names or connection kinds", () => {
    const groups = groupCatalogCompanies([
      { ...model("claude-code", "Wrong label"), catalogProvider: " OPENAI " },
      model("gpt-other-company", "Anthropic"), model("gpt-unknown"),
      model("x1", "x-ai"), model("x2", "x_ai"), model("new", "New Company"),
    ]);
    expect(groups.map(group => group.provider)).toEqual(["openai", "anthropic", "other", "xai", "new company"]);
    expect(groups.map(group => group.label)).toEqual(["OpenAI", "Anthropic", "Other", "xAI", "New company"]);
    expect(ids(groups[3]!.models)).toEqual(["x1", "x2"]);
  });

  test("preserves incoming provider and model order without a second sort", () => {
    expect(groupCatalogCompanies(catalog).map(group => ids(group.models))).toEqual([["a1", "a2"], ["b1", "b2"], ["g1"]]);
    expect(ids(catalog)).toEqual(["a1", "b1", "a2", "b2", "g1"]);
  });

  test("localizes only the fallback company label, without changing catalog identity", async () => {
    const groups = groupCatalogCompanies([model("known", "OpenAI"), model("unknown")]);
    const groupIds = groups.map(group => group.id);
    for (const [locale, fallback] of [["en", "Other"], ["ru", "Другие"], ["zh-CN", "其他"]] as const) {
      await loadLocale(locale);
      expect(groups.map(group => catalogCompanyLabel(group, key => translate(locale, key)))).toEqual(["OpenAI", fallback]);
      expect(groups.map(group => group.id)).toEqual(groupIds);
    }
  });

  test("moving a company moves its entire block, without changing rates", () => {
    const order = moveCatalogBlock(groupCatalogCompanies(catalog), { kind: "group", source: "catalog-openai", target: "catalog-google" });
    expect(order).toEqual(["b1", "b2", "g1", "a1", "a2"]);
    expect(orderedGroups(catalog, order!).flatMap(group => ids(group.models))).toEqual(order!);
    expect(catalog[2]!.rates.input).toBe("0.00001");
  });

  test("reorders models only inside the original company", () => {
    const groups = groupCatalogCompanies(catalog);
    const order = moveCatalogBlock(groups, { kind: "model", source: "a1", target: "a2" });
    expect(order).toEqual(["a2", "a1", "b1", "b2", "g1"]);
    expect(moveCatalogBlock(orderedGroups(catalog, order!), { kind: "model", source: "a1", target: "b1" })).toBeNull();
    expect(moveCatalogBlock(groups, { kind: "model", source: "a1", target: "a1" })).toBeNull();
    expect(moveCatalogBlock(groups, { kind: "group", source: "missing", target: "catalog-openai" })).toBeNull();
  });

  test("new entries append within their company; stale IDs never manufacture models", () => {
    const order = ["missing", " B2 ", "b1", "a2", "a1", "A1"];
    const next = [...catalog, model("a3", "OpenAI"), model("new1", "New Company"), model("A1", "OpenAI")];
    expect(orderedGroups(next, order).map(group => ids(group.models))).toEqual([["b2", "b1"], ["a2", "a1", "a3"], ["g1"], ["new1"]]);
    expect(orderedGroups([], order)).toEqual([]);
  });
});
