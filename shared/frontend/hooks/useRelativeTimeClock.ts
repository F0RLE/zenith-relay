import { useMemo, useSyncExternalStore } from "react";

const URGENT_WINDOW_MS = 60 * 60_000;

type Deadlines = readonly (number | null | undefined)[];
type Watch = { due: number; tick: (now: number) => void };
const watches = new Set<Watch>();
let timer: number | undefined;
let wakeAt = Infinity;

function schedule(at: number) {
  if (document.visibilityState !== "visible" || at >= wakeAt) return;
  window.clearTimeout(timer);
  wakeAt = at;
  timer = window.setTimeout(tick, Math.min(2_147_483_647, Math.max(0, at - Date.now())));
}

function tick(resume = false) {
  window.clearTimeout(timer);
  wakeAt = Infinity;
  if (document.visibilityState !== "visible") return;
  const now = Date.now();
  let next = Infinity;
  for (const watch of watches) {
    if (resume || watch.due <= now) watch.tick(now);
    next = Math.min(next, watch.due);
  }
  schedule(next);
}

const visibility = () => tick(true);

/** One page timer. Only visible countdowns need ticks; freshness changes once at its boundary. */
export function useRelativeTimeClock(countdowns: Deadlines, boundaries: Deadlines = []) {
  const key = `${countdowns.join(":")}|${boundaries.join(":")}`;
  const clock = useMemo(() => {
    let now = Date.now();
    const read = () => now;
    const next = () => {
      const delay = relativeTimeRefreshDelay(countdowns, now);
      // Align cards mounted a few milliseconds apart to one batch, but keep
      // eligibility and freshness boundaries at their exact instants.
      let due = delay === null ? Infinity : now - now % delay + delay;
      for (const time of countdowns) if (time != null && time > now) due = Math.min(due, time);
      for (const time of boundaries) if (time != null && time > now) due = Math.min(due, time);
      return due;
    };
    function subscribe(notify: () => void) {
      const watch: Watch = {
        due: next(),
        tick(time) {
          // A visibility event is not a change to every future deadline.
          if (time >= now && time < watch.due) return;
          now = time;
          watch.due = next();
          notify();
        },
      };
      if (watch.due === Infinity) return () => {};
      if (!watches.size) document.addEventListener("visibilitychange", visibility);
      watches.add(watch);
      schedule(watch.due);
      return () => {
        watches.delete(watch);
        if (watches.size) return;
        window.clearTimeout(timer);
        wakeAt = Infinity;
        document.removeEventListener("visibilitychange", visibility);
      };
    }
    return { read, subscribe };
  }, [key]);
  return useSyncExternalStore(clock.subscribe, clock.read, clock.read);
}

export function relativeTimeRefreshDelay(timestamps: Deadlines, nowMs: number) {
  let delay: number | null = null;
  for (const timestamp of timestamps) {
    if (timestamp == null || !(timestamp > nowMs)) continue;
    if (timestamp - nowMs < URGENT_WINDOW_MS) return 1_000;
    delay = 60_000;
  }
  return delay;
}

export function secondsUntil(deadlineMs: number, nowMs: number) {
  return Math.max(0, Math.ceil((deadlineMs - nowMs) / 1_000));
}
