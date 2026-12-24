import { useCallback, useEffect, useRef } from "react";
import { relayCommands } from "../api/commands";
import type { PageId, RelayMode } from "../api/types";
import type { RuntimeRoutingView } from "../api/types/runtime";
import { ROUTING_REFRESH_INTERVAL_MS, RUNTIME_EVENT_REFRESH_DEBOUNCE_MS } from "./refreshPolicy";

/** Refresh scheduler preferences after activity, with polling as a fallback. */
export function useRuntimeRouting({
  mode,
  page,
  gatewayRunning,
  applyRouting,
}: {
  mode: RelayMode;
  page: PageId;
  gatewayRunning: boolean | undefined;
  applyRouting: (routing: RuntimeRoutingView) => void;
}) {
  const scheduleRefreshRef = useRef<() => void>(() => {});
  const requestRoutingRefresh = useCallback(() => scheduleRefreshRef.current(), []);
  // Share the pending scheduler read and fallback deadline across both pages.
  const observing = mode === "local" && (page === "pool" || page === "connections") && Boolean(gatewayRunning);
  useEffect(() => {
    if (!observing) return;
    let active = true;
    let pending = false;
    let refreshQueued = false;
    let refreshTimer: number | undefined;
    let fallbackTimer: number | undefined;
    const clearTimers = () => {
      window.clearTimeout(refreshTimer);
      window.clearTimeout(fallbackTimer);
      refreshTimer = undefined;
      fallbackTimer = undefined;
    };
    const scheduleRefresh = () => {
      if (!active || document.visibilityState !== "visible") return;
      if (pending) {
        // Queue a follow-up read when a new runtime event arrives.
        refreshQueued = true;
        return;
      }
      if (refreshTimer !== undefined) return;
      refreshTimer = window.setTimeout(() => {
        refreshTimer = undefined;
        void refreshRouting();
      }, RUNTIME_EVENT_REFRESH_DEBOUNCE_MS);
    };
    const refreshRouting = async () => {
      if (!active || pending || document.visibilityState !== "visible") return;
      clearTimers();
      refreshQueued = false;
      pending = true;
      try {
        const result = await relayCommands.localRuntimeOrder();
        if (active && result != null) applyRouting(result);
      } catch {
        // The full refresh keeps the last known order if the lightweight probe fails.
      } finally {
        pending = false;
        if (active && document.visibilityState === "visible") {
          if (refreshQueued) {
            refreshQueued = false;
            scheduleRefresh();
          } else {
            // Preserve recovery/cooldown polling without racing a fresh event read
            // or piling up work behind a slow native response.
            fallbackTimer = window.setTimeout(() => void refreshRouting(), ROUTING_REFRESH_INTERVAL_MS);
          }
        }
      }
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") scheduleRefresh();
      else clearTimers();
    };
    scheduleRefreshRef.current = scheduleRefresh;
    void refreshRouting();
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      active = false;
      scheduleRefreshRef.current = () => {};
      clearTimers();
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [applyRouting, observing]);
  return requestRoutingRefresh;
}
