import { useEffect, useEffectEvent, useRef, useState } from "react";
import { ownerLoginHref } from "@/api/owner/ownerNavigation";

type Scope = "owner" | "customer";

// A different tab can have opened a rolling snapshot immediately before a commit.
const SNAPSHOT_REUSE_MS = 250;
const BATCH_MS = SNAPSHOT_REUSE_MS + 50;
const ROW_INTERVAL = 500;
const RETRIES = 3;

function refreshGap(count: number | bigint | undefined | "rows") {
  if (count === "rows") return ROW_INTERVAL;
  const volume = Number(count ?? 0);
  return volume >= 1_000_000 ? 120_000 : volume >= 100_000 ? 30_000 : volume >= 10_000 ? 10_000 : 2_000;
}

export function useUsageUpdates(scope: Scope, active: boolean, deferred: boolean, count: number | bigint | undefined | "rows",
  refresh: () => void, retryable = false) {
  const [since, setSince] = useState<number>();
  const latest = useRef(-Infinity);
  const last = useRef(-Infinity);
  const retries = useRef(0);
  const reload = useEffectEvent((retry: boolean) => {
    if (!active || deferred || document.hidden || !navigator.onLine) return;
    if (retry) retries.current++;
    last.current = performance.now();
    // Do not move the deadline on every event. If the last change may still
    // be hidden by snapshot reuse, keep one trailing read, not one per signal.
    setSince(scope === "customer" && last.current - latest.current < SNAPSHOT_REUSE_MS
      ? latest.current : undefined);
    refresh();
  });
  useEffect(() => {
    if (!active) {
      setSince(undefined);
      last.current = latest.current = -Infinity;
      retries.current = 0;
      return;
    }
    const path = scope === "owner" ? "/admin/usage/updates" : "/usage/updates";
    let stream: EventSource | undefined;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let backoff = 5000;
    let suspended = false;
    const dirty = () => {
      // Keep the first signal's deadline during a burst or a slow read.
      const at = performance.now();
      latest.current = at;
      setSince(first => first ?? at);
    };
    function stop() {
      clearTimeout(retry);
      stream?.close();
      stream = undefined;
    }
    function connect() {
      if (document.hidden || !navigator.onLine) {
        suspended = true;
        stop();
        return;
      }
      if (stream) return;
      // A full event stream pool must not block the first read on return.
      if (suspended) {
        suspended = false;
        last.current = -Infinity;
        // The old timer may already have fired (and declined to read) while hidden.
        latest.current = performance.now();
        setSince(latest.current);
      }
      clearTimeout(retry);
      const source = new EventSource(`/api/hosted/v1${path}`);
      stream = source;
      source.onopen = () => {
        if (stream !== source) return;
        backoff = 5000;
        // Cover cached first reads and changes between any read and subscription.
        dirty();
      };
      source.addEventListener("usage", () => { if (stream === source) dirty(); });
      source.addEventListener("signed-out", () => {
        if (stream !== source) return;
        stop();
        location.replace(scope === "owner" ? ownerLoginHref(new URL(location.href)) : "/login");
      });
      source.onerror = () => {
        if (source !== stream || source.readyState !== EventSource.CLOSED) return;
        stop();
        retry = setTimeout(connect, backoff);
        backoff = Math.min(backoff * 2, 60_000);
      };
    }
    connect();
    document.addEventListener("visibilitychange", connect);
    window.addEventListener("online", connect);
    window.addEventListener("offline", connect);
    return () => {
      document.removeEventListener("visibilitychange", connect);
      window.removeEventListener("online", connect);
      window.removeEventListener("offline", connect);
      stop();
    };
  }, [active, scope]);

  const delay = refreshGap(count);
  useEffect(() => {
    if (!active || deferred || document.hidden || !navigator.onLine) return;
    if (!retryable) retries.current = 0;
    const retry = since === undefined;
    if (retry && (!retryable || retries.current >= RETRIES)) return;
    const now = performance.now();
    const gap = retryable ? Math.max(delay, 2000 * 2 ** Math.min(retries.current, RETRIES)) : delay;
    const due = Math.max((since ?? now) + BATCH_MS, last.current + gap, retry ? now + gap : 0);
    const timer = setTimeout(() => reload(retryable), Math.max(due - now, 0));
    return () => clearTimeout(timer);
  }, [active, deferred, since, delay, retryable]);
}
