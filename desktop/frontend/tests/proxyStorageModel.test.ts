import { describe, expect, test } from "bun:test";
import type { ProxyCheckResult, ProxyPoolEntry } from "../src/features/relay/api/types";
import { buildProxyBindings, filterProxyRows, latestProxyCheck, proxyStorageRows, proxyTimezone } from "../src/features/relay/pages/connections/proxyStorageModel";

describe("proxy storage bindings", () => {
  test("new background observations replace an older manual check", () => {
    const manual = { proxyId: "synthetic", checkedAtMs: 1, elapsedMs: 1, ip: "203.0.113.9", countryCode: "NL", errorCode: null };
    const saved = { ...manual, checkedAtMs: 2, timezone: "Asia/Tokyo" };
    expect(latestProxyCheck({ lastCheck: saved }, manual)).toBe(saved);
    expect(latestProxyCheck({ lastCheck: manual }, saved)).toBe(saved);
    expect(latestProxyCheck({ lastCheck: saved }, { ...saved })).toBe(saved);
  });
  test("fresh timezone results replace or clear storage without losing old-host compatibility", () => {
    const entry = { timezone: "Europe/Amsterdam" };
    const check = { proxyId: "synthetic", checkedAtMs: 1, elapsedMs: 1, ip: "203.0.113.9", countryCode: "NL", errorCode: null };
    expect(proxyTimezone(entry)).toBe("Europe/Amsterdam");
    expect(proxyTimezone(entry, check)).toBe("Europe/Amsterdam");
    expect(proxyTimezone(entry, { ...check, timezone: "Asia/Tokyo" })).toBe("Asia/Tokyo");
    expect(proxyTimezone(entry, { ...check, timezone: null })).toBeNull();
  });
  test("merges explicit and common accounts once while preserving their order", () => {
    const bindings = buildProxyBindings({
      entries: [{ id: "proxy-a", assignedAccountIds: ["a", "missing", "a"] }],
      accounts: [
        { id: "a", label: "Account A", proxyMode: "common" },
        { id: "b", label: "Account B", proxyMode: "common" },
        { id: "c", label: "Account C", proxyMode: "direct" },
      ],
      sources: [], commonProxyId: "proxy-a", unknownAccountLabel: "Unknown",
    });
    expect(bindings.get("proxy-a")).toEqual({
      accountNames: ["Account A", "Unknown", "Account B"], sourceNames: [], isCommon: true,
    });
  });

  test("keeps source bindings scoped and ordered without inventing account bindings", () => {
    const bindings = buildProxyBindings({
      entries: [
        { id: "proxy-a", assignedAccountIds: [] },
        { id: "proxy-b", assignedAccountIds: [] },
      ],
      accounts: [{ id: "a", label: "Account A", proxyMode: "common" }],
      sources: [
        { proxyId: "proxy-b", name: "First" }, { proxyId: null, name: "Direct" },
        { proxyId: "proxy-a", name: "Other" }, { proxyId: "proxy-b", name: "Second" },
      ],
      commonProxyId: null, unknownAccountLabel: "Unknown",
    });
    expect(bindings.get("proxy-a")).toEqual({ accountNames: [], sourceNames: ["Other"], isCommon: false });
    expect(bindings.get("proxy-b")).toEqual({ accountNames: [], sourceNames: ["First", "Second"], isCommon: false });
  });

  test("search shares the newest projected check with display and retains binding and declared metadata", () => {
    const saved: ProxyCheckResult = {
      proxyId: "proxy-a", checkedAtMs: 1, elapsedMs: 1, ip: "203.0.113.9",
      countryCode: "NL", errorCode: null, city: "Amsterdam",
    };
    const manual: ProxyCheckResult = {
      ...saved, checkedAtMs: 2, ip: "203.0.113.10", countryCode: "JP",
      city: "Tokyo", region: "Kanto", timezone: null,
    };
    let savedReads = 0;
    const entries: ProxyPoolEntry[] = [{
      id: "proxy-a", label: "East exit", endpoint: "east.example:443", assignedAccountIds: ["a"],
      countryCode: "FR", region: "Île-de-France", createdAtMs: 1, timezone: "Europe/Amsterdam",
      get lastCheck() { savedReads += 1; return saved; },
    }, {
      id: "proxy-b", endpoint: "west.example:443", assignedAccountIds: [],
      countryCode: null, region: null, createdAtMs: 2, timezone: "Europe/Amsterdam",
    }];
    const bindings = buildProxyBindings({
      entries, accounts: [{ id: "a", label: "Example account" }],
      sources: [{ proxyId: "proxy-a", name: "Example source" }],
      commonProxyId: null, unknownAccountLabel: "Unknown",
    });
    const rows = proxyStorageRows(entries, bindings, { "proxy-a": { pending: true, result: manual } });
    expect(rows[0]?.lastCheck).toBe(manual);
    expect(rows[0]?.pending).toBe(true);
    expect(filterProxyRows(rows, " ")).toBe(rows);
    for (const query of [" tokYO ", "203.0.113.10", "Kanto", "East exit", "east.example", "France", "example account", "example source"]) {
      expect(filterProxyRows(rows, query).map(({ entry }) => entry.id)).toEqual(["proxy-a"]);
    }
    expect(filterProxyRows(rows, "203.0.113.9")).toEqual([]);
    expect(filterProxyRows(rows, "Europe/Amsterdam").map(({ entry }) => entry.id)).toEqual(["proxy-b"]);
    expect(savedReads).toBe(1);
  });
});
