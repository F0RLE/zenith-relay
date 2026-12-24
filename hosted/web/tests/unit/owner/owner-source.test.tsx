import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/i18n/LocaleProvider";
import { OwnerSourceBody } from "@/features/owner/sources/OwnerSourceBody";
import { validSourceConfiguration, validSourceEndpoint, type OwnerSourceConfiguration } from "@/features/owner/sources/sourcePresentation";
import type { SourceStats } from "@shared/sources/sourceStats";

const configuration: OwnerSourceConfiguration = { name: "API", baseUrl: "https://api.example.com/v1", wireApi: "responses" };
const renderStats = (stats?: SourceStats | null) => renderToStaticMarkup(<LocaleProvider>
  <OwnerSourceBody source={{ ...configuration, resolvedProtocolBindings: [], providerStats: stats ?? null }} valuesVisible />
</LocaleProvider>);

describe("Hosted API source presentation and local configuration", () => {
  test("provider amounts reuse Desktop currency semantics without invented balances or spend", () => {
    expect(renderStats(null)).toContain("—");
    expect(renderStats(null)).not.toContain("$0.00");
    const stats: SourceStats = { provider: "billing", status: "available", balanceMicroUsd: 0, spentMicroUsd: 1250000,
      requests: null, totalTokens: null, asOfMs: Date.parse("2026-10-20T14:32:00Z") };
    expect(renderStats(stats)).toContain("$0.00");
    expect(renderStats(stats)).toContain("$1.25");
    expect(renderStats({ ...stats, status: "unauthorized" })).not.toContain("$1.25");
    expect(renderStats({ ...stats, stale: true })).toContain('data-stale="true"');
    expect(renderStats({ ...stats, amounts: [{ currency: "CNY", balanceMicros: 3000000, spentMicros: null }, { currency: "CREDITS", balanceMicros: 2500000, spentMicros: 0 }] })).toContain("credits");
    expect(renderStats({ ...stats, balanceUnlimited: true, balanceKind: "key_quota" })).toContain("Unlimited");
    expect(renderStats({ ...stats, balanceUnlimited: true, balanceKind: "key_quota" })).toContain("Key allowance");
  });

  test("source forms reject invalid addresses and embedded credentials", () => {
    for (const endpoint of ["not a url", "javascript:alert(1)", "file:///private", "https://user:password@example.com", "https://example.com?key=example", "https://example.com#private"]) {
      expect(validSourceEndpoint(endpoint)).toBe(false);
      expect(validSourceConfiguration({ ...configuration, baseUrl: endpoint })).toBe(false);
    }
    expect(validSourceEndpoint("http://localhost:8080/v1")).toBe(true);
  });

  test("a connection can be saved without any model IDs", () => {
    expect(validSourceConfiguration(configuration)).toBe(true);
  });
});
