import { useCallback, useEffect, useRef, useState } from "react";
import { recordPerformance } from "@/platform/desktop";
import { revealStartupShell, setStartupPhase } from "@/platform/startup";
import { relayCommands } from "../api/commands";
import type { PageId, RelayMode, RuntimeActivitySnapshot, RuntimeSnapshot } from "../api/types";
import type { RuntimeRoutingView } from "../api/types/runtime";
import {
  applyPoolRotation,
  preferNewerPoolRotation,
  preferNewerRuntimeOrder,
  RuntimeActivityOverlay,
  sameRuntimeOrder,
} from "../routingOrder";
import {
  RELAY_STORAGE_KEYS,
  readRelayMode,
  writeRelayPreference,
} from "./relayPreferences";
import { LatestRequestGate } from "./latestRequestGate";
import {
  RUNTIME_EVENT_REFRESH_DEBOUNCE_MS,
  RUNTIME_REFRESH_INTERVAL_MS,
  STARTUP_RUNTIME_RETRY_DELAYS_MS,
  isRuntimeRefreshPage,
  startupSnapshotNeedsRetry,
} from "./refreshPolicy";
import { useRuntimeEvents } from "./useRuntimeEvents";
import { useRuntimeRouting } from "./useRuntimeRouting";
import { loadRuntimeSnapshot } from "./snapshotLoader";
import { rememberRuntimePreview, runtimeDisplayPreview, runtimePreview } from "./runtimePreview";

type RelayRuntimeDependencies = {
  cancelOperations: () => void;
  resetUsage: () => void;
  invalidateUsageCache: () => void;
  reportErrorFeedback: (cause: unknown, key: string, fallbackCode: string) => void;
};

type RuntimeDisplay = { snapshot: RuntimeSnapshot | null; ready: boolean };

/** Own mode navigation, runtime snapshots, event synchronization, and refresh timing. */
export function useRelayRuntime({
  cancelOperations,
  resetUsage,
  invalidateUsageCache,
  reportErrorFeedback,
}: RelayRuntimeDependencies) {
  const [mode, setModeState] = useState<RelayMode>(() => readRelayMode());
  const [page, setPageState] = useState<PageId>("overview");
  const [display, setDisplay] = useState<RuntimeDisplay>({ snapshot: null, ready: false });
  const { snapshot: runtime, ready: runtimeReady } = display;
  const [runtimeRevision, setRuntimeRevision] = useState(0);
  const [activity] = useState(() => new RuntimeActivityOverlay());
  const [lastActivityMemberKey, setLastActivityMemberKey] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [stale, setStale] = useState(false);
  const [initialized, setInitialized] = useState(false);
  const modeRef = useRef(mode);
  const pageRef = useRef(page);
  const stateRevision = useRef(1);
  const refreshedRevision = useRef(0);
  const snapshotRequest = useRef(new LatestRequestGate());
  const backgroundRefreshPending = useRef<symbol | null>(null);
  const backgroundRefreshRetryTimer = useRef<number | undefined>(undefined);
  const watchesRuntime = isRuntimeRefreshPage(page);
  const watchedRuntime = useRef(watchesRuntime);
  const modeSwitchStartedAt = useRef<{ mode: RelayMode; startedAt: number } | null>(null);
  const pageOpenStartedAt = useRef<{ page: PageId; startedAt: number } | null>(null);
  // IPC responses can arrive before React renders the previous update.
  const displayRef = useRef(display);
  const localDisplayPreviewRef = useRef<RuntimeSnapshot | null>(null);
  const runtimeRoutingOrderBase = useRef<RuntimeRoutingView["routingOrder"]>([]);

  const publishRuntime = useCallback((snapshot: RuntimeSnapshot | null, ready = displayRef.current.ready) => {
    const current = displayRef.current;
    if (current.snapshot === snapshot && current.ready === ready) return;
    const next = { snapshot, ready };
    displayRef.current = next;
    setDisplay(next);
  }, []);

  const applyRouting = useCallback((incoming?: Partial<RuntimeRoutingView>, full?: RuntimeSnapshot) => {
    const current = displayRef.current;
    const snapshot = full ?? current.snapshot;
    if (modeRef.current !== "local" || !snapshot) return;

    let rotation = current.snapshot?.gateway.poolRotation;
    if (incoming) {
      if (!full && (!current.ready || !snapshot.gateway.running)) return;
      const base = preferNewerRuntimeOrder(runtimeRoutingOrderBase.current, incoming.routingOrder ?? []);
      runtimeRoutingOrderBase.current = base;
      rotation = preferNewerPoolRotation(rotation, incoming.poolRotation, base === incoming.routingOrder);
      activity.acknowledge(base);
    }

    // Keep the backend order intact so a release can remove an event overlay.
    const base = runtimeRoutingOrderBase.current;
    const gateway = snapshot.gateway;
    const order = gateway.running ? activity.project(base, snapshot) : base;
    setLastActivityMemberKey(activity.lastMemberKey);
    if (full || (rotation !== gateway.poolRotation && JSON.stringify(rotation) !== JSON.stringify(gateway.poolRotation))) {
      publishRuntime(applyPoolRotation(snapshot, rotation, order), true);
    } else if (!sameRuntimeOrder(gateway.routingOrder ?? [], order)) {
      publishRuntime({ ...snapshot, gateway: { ...gateway, routingOrder: order } });
    }
  }, [activity, publishRuntime]);

  const recordRuntimeActivity = useCallback((event: RuntimeActivitySnapshot) => activity.record(event), [activity]);

  const setPage = useCallback((targetPage: PageId) => {
    if (pageRef.current === targetPage) return;
    if (document.visibilityState === "visible" && isRuntimeRefreshPage(targetPage) && !isRuntimeRefreshPage(pageRef.current)) {
      applyRouting();
    }
    pageRef.current = targetPage;
    pageOpenStartedAt.current = { page: targetPage, startedAt: performance.now() };
    setPageState(targetPage);
  }, [applyRouting]);

  const invalidateRefreshes = useCallback(() => {
    snapshotRequest.current.invalidate();
    backgroundRefreshPending.current = null;
    if (backgroundRefreshRetryTimer.current !== undefined) {
      window.clearTimeout(backgroundRefreshRetryTimer.current);
      backgroundRefreshRetryTimer.current = undefined;
    }
  }, []);

  const setMode = useCallback((targetMode: RelayMode) => {
    if (modeRef.current === targetMode) return;
    const previous = displayRef.current.snapshot;
    if (modeRef.current === "local" && previous) localDisplayPreviewRef.current = runtimeDisplayPreview(previous);
    const cached = targetMode === "local" ? localDisplayPreviewRef.current : null;
    if (cached) localDisplayPreviewRef.current = null;
    invalidateRefreshes();
    modeSwitchStartedAt.current = { mode: targetMode, startedAt: performance.now() };
    modeRef.current = targetMode;
    setStale(false);
    stateRevision.current += 1;
    activity.reset();
    runtimeRoutingOrderBase.current = [];
    setLastActivityMemberKey(null);
    writeRelayPreference(RELAY_STORAGE_KEYS.mode, targetMode);
    publishRuntime(cached, false);
    setLoading(cached === null);
    resetUsage();
    setModeState(targetMode);
    setPage("overview");
    cancelOperations();
  }, [activity, cancelOperations, invalidateRefreshes, publishRuntime, resetUsage, setPage]);

  const loadSnapshot = useCallback(async (force: boolean) => {
    const requestedMode = mode;
    if (modeRef.current !== requestedMode) return;
    const requestedRevision = stateRevision.current;
    if (!force && refreshedRevision.current === requestedRevision) return;
    const startedAt = performance.now();
    await snapshotRequest.current.run(
      async () => {
        const loaded = await loadRuntimeSnapshot(requestedMode, relayCommands);
        void recordPerformance("full_snapshot", performance.now() - startedAt, requestedMode);
        return loaded;
      },
      (loaded) => {
        setStale(false);
        if (loaded) {
          rememberRuntimePreview(loaded);
          applyRouting(loaded.gateway, loaded);
        } else {
          publishRuntime(null, true);
        }
        setInitialized(true);
        refreshedRevision.current = requestedRevision;
        setRuntimeRevision((previousRevision) => previousRevision + 1);
      },
    );
  }, [applyRouting, mode, publishRuntime]);

  useEffect(() => {
    if (mode !== "local") return;
    let active = true;
    void runtimePreview.restore().then(() => {
      // Never overwrite a newer native snapshot or leak local data into Hosted.
      if (!active || modeRef.current !== "local" || displayRef.current.snapshot) return;
      const preview = runtimePreview.peek("local");
      if (preview) {
        publishRuntime(runtimeDisplayPreview(preview), false);
        applyRouting();
      }
    });
    return () => { active = false; };
  }, [applyRouting, mode, publishRuntime]);

  const refresh = useCallback(async (force = true) => {
    if (modeRef.current !== mode) return;
    // Explicit refreshes invalidate older background work, including after mutations.
    invalidateRefreshes();
    await loadSnapshot(force);
  }, [invalidateRefreshes, loadSnapshot, mode]);

  const runBackgroundRefresh = useCallback((force = false) => {
    const refreshMode = mode;
    if (
      document.visibilityState !== "visible"
      || !isRuntimeRefreshPage(pageRef.current)
      || backgroundRefreshPending.current !== null
      || backgroundRefreshRetryTimer.current !== undefined
      || modeRef.current !== refreshMode
    ) return;
    const refreshRequestToken = Symbol();
    backgroundRefreshPending.current = refreshRequestToken;
    void (async () => {
      try {
        await loadSnapshot(force);
        // A previous visit to this mode must not schedule retries or release
        // the pending marker belonging to the current visit.
        if (backgroundRefreshPending.current !== refreshRequestToken) return;
        // Coalesce state events arriving during the snapshot into one trailing
        // retry after a short settling window.
        if (
          modeRef.current === refreshMode
          && isRuntimeRefreshPage(pageRef.current)
          && document.visibilityState === "visible"
          && refreshedRevision.current !== stateRevision.current
          && backgroundRefreshRetryTimer.current === undefined
        ) {
          backgroundRefreshRetryTimer.current = window.setTimeout(() => {
            backgroundRefreshRetryTimer.current = undefined;
            if (
              modeRef.current === refreshMode
              && isRuntimeRefreshPage(pageRef.current)
              && document.visibilityState === "visible"
            ) {
              runBackgroundRefresh();
            }
          }, RUNTIME_EVENT_REFRESH_DEBOUNCE_MS);
        }
      } catch {
        if (backgroundRefreshPending.current === refreshRequestToken && modeRef.current === refreshMode)
          setStale(true);
      } finally {
        if (backgroundRefreshPending.current === refreshRequestToken) backgroundRefreshPending.current = null;
      }
    })();
  }, [loadSnapshot, mode]);

  useEffect(() => {
    let active = true;
    let startupRetryTimer: number | undefined;
    let startupRetryIndex = 0;
    const scheduleStartupRetry = () => {
      const { ready, snapshot } = displayRef.current;
      if (!active || mode === "hosted" || modeRef.current !== mode || !ready
        || !startupSnapshotNeedsRetry(snapshot, runtimeRoutingOrderBase.current.length > 0)) return;
      const delay = STARTUP_RUNTIME_RETRY_DELAYS_MS[startupRetryIndex];
      if (delay === undefined) return;
      startupRetryIndex += 1;
      startupRetryTimer = window.setTimeout(() => {
        startupRetryTimer = undefined;
        void refresh(true)
          .then(scheduleStartupRetry)
          .catch(() => {
            // State/focus events and the regular refresh remain the fallback
            // if a retry races a transient native startup error.
            scheduleStartupRetry();
          });
      }, delay);
    };
    if (displayRef.current.snapshot === null) setLoading(true);
    refresh()
      .then(scheduleStartupRetry)
      .catch((error) => {
        if (!active) return;
        reportErrorFeedback(error, "feedback.refreshFailed", "refresh_failed");
        setStartupPhase("error");
      })
      .finally(() => {
        if (!active) return;
        setLoading(false);
      });
    return () => {
      active = false;
      if (startupRetryTimer !== undefined) window.clearTimeout(startupRetryTimer);
    };
  }, [mode, refresh, reportErrorFeedback]);

  useEffect(() => {
    if (!initialized || loading || performance.getEntriesByName("zenith:interactive", "mark").length) return;
    let secondFrame = 0;
    const firstFrame = requestAnimationFrame(() => {
      secondFrame = requestAnimationFrame(() => {
        performance.mark("zenith:interactive");
        const measure = performance.measure("zenith:interactive", "zenith:html-start", "zenith:interactive");
        void recordPerformance("interactive", measure.duration, "startup");
        revealStartupShell();
      });
    });
    return () => {
      cancelAnimationFrame(firstFrame);
      cancelAnimationFrame(secondFrame);
    };
  }, [initialized, loading]);

  const requestRoutingRefresh = useRuntimeRouting({
    mode,
    page,
    gatewayRunning: runtimeReady && runtime?.gateway.running,
    applyRouting,
  });

  useEffect(() => {
    const enteredRuntimeRefreshPage = watchesRuntime && !watchedRuntime.current;
    watchedRuntime.current = watchesRuntime;
    if (mode === "hosted" || !watchesRuntime) return;

    const refreshVisibleRuntime = () => {
      if (document.visibilityState === "visible" && refreshedRevision.current !== stateRevision.current) {
        runBackgroundRefresh(false);
      }
    };
    if (enteredRuntimeRefreshPage) refreshVisibleRuntime();
    // Overview, Pool and Connections share one deadline. Changing between
    // them or briefly hiding the WebView must not postpone the fallback.
    let timer: number | undefined;
    let due = Date.now() + RUNTIME_REFRESH_INTERVAL_MS;
    const schedule = () => {
      window.clearTimeout(timer);
      if (document.visibilityState !== "visible") return;
      const now = Date.now();
      if (now >= due) {
        due = now + RUNTIME_REFRESH_INTERVAL_MS;
        runBackgroundRefresh(true);
      } else refreshVisibleRuntime();
      timer = window.setTimeout(schedule, Math.min(RUNTIME_REFRESH_INTERVAL_MS, due - now));
    };
    if (document.visibilityState === "visible") timer = window.setTimeout(schedule, RUNTIME_REFRESH_INTERVAL_MS);
    window.addEventListener("focus", refreshVisibleRuntime);
    document.addEventListener("visibilitychange", schedule);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("focus", refreshVisibleRuntime);
      document.removeEventListener("visibilitychange", schedule);
    };
  }, [mode, watchesRuntime, runBackgroundRefresh]);

  useEffect(() => invalidateRefreshes, [invalidateRefreshes]);

  const reports = useRuntimeEvents({
    requestRoutingRefresh,
    modeRef,
    pageRef,
    stateRevision,
    recordRuntimeActivity,
    publishActivityRouting: applyRouting,
    invalidateUsageCache,
    runBackgroundRefresh,
  });

  usePaintDuration(
    modeSwitchStartedAt.current,
    mode === "hosted" ? loading : runtime,
    (pending) => (mode === "hosted" ? !loading : Boolean(runtime)) && pending.mode === mode && modeSwitchStartedAt.current === pending,
    () => {
      modeSwitchStartedAt.current = null;
    },
    "mode_switch",
    mode,
  );
  usePaintDuration(
    pageOpenStartedAt.current,
    page,
    (pending) => pending.page === page && pageOpenStartedAt.current === pending,
    () => {
      pageOpenStartedAt.current = null;
    },
    "page_open",
    page,
  );

  return {
    mode,
    setMode,
    page,
    setPage,
    runtime,
    runtimeReady,
    runtimeStale: stale && runtimeReady && isRuntimeRefreshPage(page),
    runtimeRevision,
    reports,
    loading,
    lastActivityMemberKey,
    refresh,
  };
}

// `watch` restarts the two-frame measurement when the screen becomes ready.
// The callbacks read refs, so they stay tied to the pending mark rather than
// to a new function on every render.
function usePaintDuration<T extends { startedAt: number }>(
  pending: T | null,
  watch: unknown,
  accept: (pending: T) => boolean,
  clear: () => void,
  name: string,
  detail: string,
) {
  useEffect(() => {
    if (!pending || !accept(pending)) return;
    let secondFrame = 0;
    const firstFrame = requestAnimationFrame(() => {
      secondFrame = requestAnimationFrame(() => {
        if (!accept(pending)) return;
        clear();
        void recordPerformance(name, performance.now() - pending.startedAt, detail);
      });
    });
    return () => {
      cancelAnimationFrame(firstFrame);
      cancelAnimationFrame(secondFrame);
    };
  }, [pending, watch, name, detail]);
}
