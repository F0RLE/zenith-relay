import { useEffect, useState, type MutableRefObject } from "react";
import { relayCommands } from "../api/commands";
import { subscribeToEvent } from "../api/eventSubscription";
import type { PageId, RelayMode, RuntimeActivitySnapshot } from "../api/types";
import {
  RUNTIME_EVENT_REFRESH_DEBOUNCE_MS,
  isRuntimeRefreshPage,
  usageRefreshDebounceMs,
} from "./refreshPolicy";

// A report may already be reading behind the previous screen during navigation.
// Track its lifetime, not the selected sidebar item.
function reportUpdates(page: "overview" | "usage") {
  const listeners = new Set<() => void>();
  let revision = 0;
  let latest = 0;
  let timer: number | undefined;
  const resume = () => {
    if (revision === latest || timer !== undefined || document.visibilityState !== "visible") return;
    timer = window.setTimeout(() => {
      timer = undefined;
      if (document.visibilityState !== "visible") return;
      revision = latest;
      listeners.forEach(notify => notify());
    }, usageRefreshDebounceMs(page));
  };
  return {
    snapshot: () => revision,
    subscribe(notify: () => void) {
      listeners.add(notify);
      return () => {
        listeners.delete(notify);
        if (listeners.size) return;
        // Cancel the read, not the invalidation. Re-entry can still have a
        // warm preview or an unfinished read from the previous revision.
        revision = latest;
        window.clearTimeout(timer);
        timer = undefined;
      };
    },
    record() {
      latest++;
      if (listeners.size) resume();
      else revision = latest;
    },
    resume,
  };
}

export function useRuntimeEvents({
  requestRoutingRefresh,
  modeRef,
  pageRef,
  stateRevision,
  recordRuntimeActivity,
  publishActivityRouting,
  invalidateUsageCache,
  runBackgroundRefresh,
}: {
  requestRoutingRefresh: () => void;
  modeRef: MutableRefObject<RelayMode>;
  pageRef: MutableRefObject<PageId>;
  stateRevision: MutableRefObject<number>;
  recordRuntimeActivity: (activity: RuntimeActivitySnapshot) => boolean;
  publishActivityRouting: () => void;
  invalidateUsageCache: () => void;
  runBackgroundRefresh: (force?: boolean) => void;
}) {
  const [reports] = useState(() => ({ overview: reportUpdates("overview"), usage: reportUpdates("usage") }));
  useEffect(() => {
    let active = true;
    let runtimeRefreshTimer: number | undefined;
    let runtimeActivityFrame: number | undefined;
    let activityDirty = false;
    const flushRuntimeActivity = () => {
      runtimeActivityFrame = undefined;
      if (!active || modeRef.current !== "local"
        || document.visibilityState !== "visible" || !isRuntimeRefreshPage(pageRef.current)) return;
      activityDirty = false;
      publishActivityRouting();
    };
    const scheduleRuntimeActivityFlush = () => {
      if (!activityDirty || runtimeActivityFrame !== undefined || document.visibilityState !== "visible"
        || !isRuntimeRefreshPage(pageRef.current)) return;
      runtimeActivityFrame = window.requestAnimationFrame(flushRuntimeActivity);
    };
    const handleActivityVisibilityChange = () => {
      if (document.visibilityState !== "visible") {
        if (runtimeActivityFrame !== undefined) window.cancelAnimationFrame(runtimeActivityFrame);
        runtimeActivityFrame = undefined;
        return;
      }
      scheduleRuntimeActivityFlush();
      reports.overview.resume();
      reports.usage.resume();
    };
    document.addEventListener("visibilitychange", handleActivityVisibilityChange);
    const stopState = subscribeToEvent(relayCommands.onStateChanged, () => {
      stateRevision.current += 1;
      // Settings can change labels/pricing on the next visit, but quota,
      // discovery and account health events are not history writes. Only a
      // usage notification should reload an already displayed report.
      invalidateUsageCache();
      if (document.visibilityState !== "visible") return;
      if (runtimeRefreshTimer !== undefined || !isRuntimeRefreshPage(pageRef.current)) return;
      runtimeRefreshTimer = window.setTimeout(() => {
        runtimeRefreshTimer = undefined;
        if (active) runBackgroundRefresh();
      }, RUNTIME_EVENT_REFRESH_DEBOUNCE_MS);
    });
    const stopActivity = subscribeToEvent(relayCommands.onRuntimeActivity, (activity) => {
      if (modeRef.current !== "local" || !recordRuntimeActivity(activity)) return;
      activityDirty = true;
      scheduleRuntimeActivityFlush();
      requestRoutingRefresh();
    });
    const stopUsage = subscribeToEvent(relayCommands.onUsageRecorded, () => {
      if (modeRef.current !== "local") return;
      invalidateUsageCache();
      reports.usage.record();
      reports.overview.record();
    });
    return () => {
      active = false;
      stopState();
      stopActivity();
      stopUsage();
      if (runtimeRefreshTimer !== undefined) window.clearTimeout(runtimeRefreshTimer);
      if (runtimeActivityFrame !== undefined) window.cancelAnimationFrame(runtimeActivityFrame);
      document.removeEventListener("visibilitychange", handleActivityVisibilityChange);
    };
  }, [requestRoutingRefresh, runBackgroundRefresh, invalidateUsageCache, recordRuntimeActivity, publishActivityRouting, reports]);
  return reports;
}
