import { describe, expect, test } from "bun:test";
import type { RuntimeSnapshot } from "@/features/relay/api/types";
import { isRuntimeRefreshPage, startupSnapshotNeedsRetry, usageRefreshDebounceMs, USAGE_EVENT_REFRESH_DEBOUNCE_MS, OVERVIEW_USAGE_EVENT_REFRESH_DEBOUNCE_MS } from "@/features/relay/state/refreshPolicy";

function snapshot(overrides: Partial<RuntimeSnapshot["gateway"]> = {}, warnings: string[] = []) {
  return {
    gateway: { running: false, candidateCount: 0, routingOrder: [], ...overrides },
    warnings,
  } as RuntimeSnapshot;
}

describe("refresh policy", () => {
  test("limits usage refreshes to pages that render usage data", () => {
    expect(usageRefreshDebounceMs("overview")).toBeDefined();
    expect(usageRefreshDebounceMs("usage")).toBeDefined();
    expect(usageRefreshDebounceMs("connections")).toBeUndefined();
    expect(usageRefreshDebounceMs("settings")).toBeUndefined();
  });

  test("lets runtime pages keep their independent refresh policy", () => {
    expect(isRuntimeRefreshPage("overview")).toBe(true);
    expect(isRuntimeRefreshPage("pool")).toBe(true);
    expect(isRuntimeRefreshPage("connections")).toBe(true);
    expect(isRuntimeRefreshPage("usage")).toBe(false);
  });

  test("groups overview usage events longer than the live usage table", () => {
    expect(usageRefreshDebounceMs("usage")).toBe(USAGE_EVENT_REFRESH_DEBOUNCE_MS);
    expect(usageRefreshDebounceMs("overview")).toBe(OVERVIEW_USAGE_EVENT_REFRESH_DEBOUNCE_MS);
    expect(OVERVIEW_USAGE_EVENT_REFRESH_DEBOUNCE_MS).toBeGreaterThan(USAGE_EVENT_REFRESH_DEBOUNCE_MS);
  });

  test("retries snapshots that race local gateway auto-start", () => {
    expect(startupSnapshotNeedsRetry(snapshot({}, ["gateway_configured_but_not_running"]), false)).toBe(true);
    expect(startupSnapshotNeedsRetry(snapshot({ running: true, candidateCount: 3 }), false)).toBe(true);
    expect(startupSnapshotNeedsRetry(snapshot({ running: true, candidateCount: 3 }), true)).toBe(false);
    expect(startupSnapshotNeedsRetry(snapshot({ candidateCount: 3 }), false)).toBe(false);
    expect(startupSnapshotNeedsRetry(null, false)).toBe(false);
  });

  test("retries pending startup but not a known failure or intentional stop", () => {
    const legacyWarning = ["gateway_configured_but_not_running"];
    expect(startupSnapshotNeedsRetry(snapshot({ lifecycle: { state: "starting" } }), false)).toBe(true);
    expect(startupSnapshotNeedsRetry(snapshot({ lifecycle: { state: "failed", reason: "portInUse" } }, legacyWarning), false)).toBe(false);
    expect(startupSnapshotNeedsRetry(snapshot({ lifecycle: { state: "stopped" } }, legacyWarning), false)).toBe(false);
    const live = { running: true, candidateCount: 2 };
    expect(startupSnapshotNeedsRetry(snapshot({ ...live, lifecycle: { state: "degraded", reason: "accountSync" } }), false)).toBe(false);
    expect(startupSnapshotNeedsRetry(snapshot({ ...live, lifecycle: { state: "running" } }), false)).toBe(true);
  });
});
