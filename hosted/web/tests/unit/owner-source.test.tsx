import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "../../src/i18n/LocaleProvider";
import { OwnerSourceBody } from "../../src/features/owner/OwnerSourceBody";
import { sourceEndpoint, sourceModelIds, validSourceConfiguration, validSourceEndpoint } from "../../src/features/owner/sourcePresentation";
import type { OwnerSourceConfiguration } from "../../src/features/owner/sourcePresentation";
import { updateConnections } from "../../src/features/owner/model";
import { previewSnapshot } from "../../src/preview/snapshot";
import type { SourceStats } from "../../../../shared/frontend/sourceStats";

const source = previewSnapshot.owner.connections.find(item => item.kind === "api")!;
const configuration: OwnerSourceConfiguration = { name: source.name, baseUrl: source.source!.baseUrl, wireApi: source.source!.wireApi };
const renderStats = (stats?: SourceStats | null) => renderToStaticMarkup(<LocaleProvider><OwnerSourceBody source={{ ...source.source!, providerStats: stats ?? null }} valuesVisible /></LocaleProvider>);

describe("Hosted API source presentation and local configuration", () => {
  test("provider amounts reuse Desktop currency semantics without invented balances or spend", () => {
    expect(renderStats(null)).toContain("—");
    expect(renderStats(null)).not.toContain("$0.00");
    const stats = { ...source.source!.providerStats!, balanceMicroUsd: 0, spentMicroUsd: 1250000 };
    expect(renderStats(stats)).toContain("$0.00");
    expect(renderStats(stats)).toContain("$1.25");
    expect(renderStats({ ...stats, status: "unauthorized" })).not.toContain("$1.25");
    expect(renderStats({ ...stats, stale: true })).toContain('data-stale="true"');
    expect(renderStats({ ...stats, amounts: [{ currency: "CNY", balanceMicros: 3000000, spentMicros: null }, { currency: "CREDITS", balanceMicros: 2500000, spentMicros: 0 }] })).toContain("credits");
    expect(renderStats({ ...stats, balanceUnlimited: true, balanceKind: "key_quota" })).toContain("Unlimited");
    expect(renderStats({ ...stats, balanceUnlimited: true, balanceKind: "key_quota" })).toContain("Key allowance");
  });

  test("the editor includes discovered and configured IDs without duplicates", () => {
    expect(sourceModelIds(source.source, ["demo-gpt", "demo-legacy"])).toEqual([
      "demo-claude", "demo-gemini", "demo-gpt", "demo-legacy",
    ]);
  });

  test("endpoint display strips credentials while forms reject them", () => {
    expect(sourceEndpoint("https://user:password@example.com/v1?token=example#private")).toBe("https://example.com/v1");
    for (const endpoint of ["not a url", "javascript:alert(1)", "file:///private", "https://user:password@example.com", "https://example.com?key=example", "https://example.com#private"]) {
      expect(validSourceEndpoint(endpoint)).toBe(false);
      expect(validSourceConfiguration({ ...configuration, baseUrl: endpoint })).toBe(false);
    }
    expect(validSourceEndpoint("http://localhost:8080/v1")).toBe(true);
  });

  test("a connection can be saved without any model IDs", () => {
    expect(validSourceConfiguration(configuration)).toBe(true);
    const current = [source];
    expect(updateConnections(current, { type: "saveSource", id: source.id, configuration: { ...configuration, name: " " } })).toBe(current);
  });

  test("rename preserves observations and membership, target edits invalidate old evidence", () => {
    const renamed = updateConnections([source], { type: "saveSource", id: source.id, configuration: { ...configuration, name: "Renamed" } })[0]!;
    expect(renamed.name).toBe("Renamed");
    expect(renamed.inPool).toBe(source.inPool);
    expect(renamed.source!.providerStats).toEqual(source.source!.providerStats);
    expect(renamed.source!.resolvedProtocolBindings).toEqual(source.source!.resolvedProtocolBindings);
    expect(renamed.source!.observedCatalog).toEqual(source.source!.observedCatalog);
    expect(renamed.models).toEqual(source.models);
    const edited = updateConnections([source], { type: "saveSource", id: source.id, configuration: { ...configuration, baseUrl: "https://new.example.com/v1" } })[0]!;
    expect(edited.source!.providerStats).toBeNull();
    expect(edited.source!.resolvedProtocolBindings).toEqual([]);
    expect(edited.source!.observedCatalog).toBeUndefined();
    expect(edited.models).toEqual([]);
    const added = updateConnections([], { type: "saveSource", id: "new", configuration })[0]!;
    expect(added.inPool).toBe(false);
    expect(added.source!.resolvedProtocolBindings).toEqual([]);
    expect(added.source!.providerStats).toBeNull();
    expect(added.source!.observedCatalog).toBeUndefined();
    expect(updateConnections([added], { type: "saveSource", id: "new", configuration })).toHaveLength(1);
  });

  test("source edits cannot overwrite accounts or restore trash", () => {
    const account = previewSnapshot.owner.connections[0]!;
    const current = [account, { ...source, trashed: true }];
    for (const item of current) expect(updateConnections(current, { type: "saveSource", id: item.id, configuration })).toBe(current);
  });
});
