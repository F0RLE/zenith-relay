import { useEffect, useState } from "react";
import { sameSnapshot } from "@shared/collections/sameSnapshot";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readPoolActivity } from "@/api/pool/poolActivity";
import type { PoolActivityView } from "./livePool";

const interval = 2_000;

function orderOnly(view: PoolActivityView | undefined) {
  return view && "items" in view ? { strategy: view.strategy, member_order: view.member_order } : view;
}

export function usePoolActivity(refresh: number, active: boolean) {
  const [view, setView] = useState<PoolActivityView>();
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    if (!active) {
      setView(undefined);
      setSettled(false);
      return;
    }
    let pending: AbortController | undefined;
    let timer: number | undefined;
    let due = 0;
    const stop = () => {
      window.clearTimeout(timer);
      const request = pending;
      pending = undefined;
      request?.abort();
    };
    const refresh = async () => {
      if (document.hidden || pending) return;
      const request = new AbortController();
      pending = request;
      let watch = true;
      try {
        const next = await readPoolActivity(AbortSignal.any([request.signal, AbortSignal.timeout(4000)]));
        if (request === pending) setView(previous => sameSnapshot(previous, next) ? previous : next);
      } catch (error) {
        if (request !== pending) return;
        setView(orderOnly);
        watch = !redirectOnOwnerUnauthorized(error);
      } finally {
        if (request === pending) {
          pending = undefined;
          setSettled(true);
          due = Date.now() + interval;
          if (watch && !document.hidden) timer = window.setTimeout(refresh, interval);
        }
      }
    };
    const visibility = () => {
      if (document.hidden) { stop(); return; }
      if (pending) return;
      window.clearTimeout(timer);
      // A brief tab switch must not clear a still-current rotation or start
      // another poll. Never present missed live activity as current.
      const remaining = due - Date.now();
      if (remaining > 0) timer = window.setTimeout(refresh, Math.min(interval, remaining));
      else {
        setView(orderOnly);
        void refresh();
      }
    };
    document.addEventListener("visibilitychange", visibility);
    void refresh();
    return () => {
      document.removeEventListener("visibilitychange", visibility);
      stop();
    };
  }, [refresh, active]);
  return { view, pending: active && !settled && !document.hidden };
}
