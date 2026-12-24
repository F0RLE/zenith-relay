import { control } from "../control";

export type LandingActivity = "idle" | "low" | "medium" | "high";

const REFRESH = 15_000;
const DEADLINE = 4_000;

export function observeLandingActivity(updated: (level: LandingActivity) => void) {
  const observation = new AbortController();
  let timer = 0;
  const refresh = async () => {
    let level: LandingActivity = "idle";
    try {
      const data = await control("public/activity", {
        credentials: "omit",
        signal: AbortSignal.any([observation.signal, AbortSignal.timeout(DEADLINE)]),
      });
      const value = data.level;
      if (value === "idle" || value === "low" || value === "medium" || value === "high") level = value;
    } catch {
      // No fresh sample: keep the linework without moving strokes.
    }
    if (observation.signal.aborted) return;
    updated(level);
    timer = window.setTimeout(refresh, REFRESH);
  };
  void refresh();
  return () => {
    observation.abort();
    window.clearTimeout(timer);
  };
}
