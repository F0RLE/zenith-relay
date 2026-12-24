import type { PageId, RuntimeSnapshot } from "../api/types";

export const RUNTIME_REFRESH_INTERVAL_MS = 60_000;
// Activity updates immediately; scheduler preferences refresh after coalesced
// events. This is the fallback when activity notifications are missed.
export const ROUTING_REFRESH_INTERVAL_MS = 5_000;
export const RUNTIME_EVENT_REFRESH_DEBOUNCE_MS = 500;
// Auto-start happens after the WebView is created. A first snapshot can
// legitimately arrive before the local listener is ready, so give the native
// startup a few bounded chances to publish its live scheduler order.
export const STARTUP_RUNTIME_RETRY_DELAYS_MS = [250, 750, 1_500, 3_000] as const;
// Coalesce usage notifications into one report refresh. General runtime
// state notifications invalidate cached pages without reloading this view.
export const USAGE_EVENT_REFRESH_DEBOUNCE_MS = 500;
// Overview charts are intentionally less eager than the request table. A
// burst of completed requests should settle before the aggregate query runs.
export const OVERVIEW_USAGE_EVENT_REFRESH_DEBOUNCE_MS = 2_000;

export function isRuntimeRefreshPage(page: PageId) {
  return page === "overview" || page === "pool" || page === "connections";
}

export function usageRefreshDebounceMs(page: PageId) {
  if (page === "overview") return OVERVIEW_USAGE_EVENT_REFRESH_DEBOUNCE_MS;
  if (page === "usage") return USAGE_EVENT_REFRESH_DEBOUNCE_MS;
  return undefined;
}

export function startupSnapshotNeedsRetry(snapshot: RuntimeSnapshot | null, hasNativeOrder: boolean) {
  if (!snapshot) return false;
  const lifecycle = snapshot.gateway.lifecycle;
  if (lifecycle) {
    if (lifecycle.state !== "running") return lifecycle.state === "starting";
  } else if (snapshot.warnings.includes("gateway_configured_but_not_running")) {
    // Older snapshots cannot distinguish a pending launch from a bind failure.
    return true;
  }
  return snapshot.gateway.running
    && snapshot.gateway.candidateCount > 0
    && !hasNativeOrder;
}
