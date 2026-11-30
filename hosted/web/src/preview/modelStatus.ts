import type { StatusMetrics } from "../api/modelStatus";
import { previewGroups } from "../features/landing/previewPrices";
import { statusIntervals } from "../features/status/history";
import type { StatusModel } from "../features/status/model";
import type { StatusPreview } from "../features/status/StatusPage";

type Profile = { traffic: number; latencyMs: number; cacheBps: number; incidents: Record<number, number | null> };

// Synthetic half-hour observations. Incident keys count back from the latest slot;
// values give downtime in minutes, or null when no monitoring was available.
const profiles = new Map<string, Profile>([
  ["demo-gpt", { traffic: 9, latencyMs: 1380, cacheBps: 6350, incidents: { 13: 4, 78: 8, 147: 3 } }],
  ["demo-claude", { traffic: 6, latencyMs: 2180, cacheBps: 7480, incidents: { 23: 9, 24: 30, 25: 30, 26: 6, 108: 11 } }],
  ["demo-gemini", { traffic: 4, latencyMs: 940, cacheBps: 4720, incidents: { 7: 5, 38: null, 39: null, 57: 30, 58: 12, 219: null } }],
]);

export const sampleStatusModels: readonly StatusModel[] = previewGroups.text.flatMap(({ provider, rows }) =>
  rows.map(({ model }) => ({ id: model, name: model, publisher: provider })));

sampleStatusModels.forEach(({ id }, index) => {
  const incidents: Profile["incidents"] = { [4 + (index * 11) % 37]: 3 + index % 13, [62 + index * 7]: 15 };
  if (index === 1) incidents[25] = 30;
  if (index % 4 === 2) incidents[38] = null;
  profiles.set(id, { traffic: 6 + (index * 7) % 31, latencyMs: 700 + (index * 283) % 2400,
    cacheBps: 3900 + (index * 521) % 4500, incidents });
});

const halfHourMs = 30 * 60_000;

function sample(profile: Profile | undefined, age: number): StatusMetrics {
  const downtime = profile?.incidents[age];
  const observed = !!profile && downtime !== null;
  const operationalMs = observed ? halfHourMs - (downtime ?? 0) * 60_000 : 0;
  const requests = observed ? profile.traffic + (age % 7) - 3 : null;
  const samples = Math.round((requests ?? 0) * operationalMs / halfHourMs);
  return {
    state: !observed ? "unknown" : operationalMs === halfHourMs ? "operational" : operationalMs ? "degraded" : "unavailable",
    spanMs: halfHourMs, monitoredMs: observed ? halfHourMs : 0, operationalMs,
    requestMs: observed ? halfHourMs : 0, requests, completed: observed ? samples : null,
    latencyMs: profile && samples ? profile.latencyMs + (age % 9) * 29 + (downtime ?? 0) * 64 : null, latencySamples: samples,
    cacheBps: profile && samples ? profile.cacheBps + (age % 11 - 5) * 94 : null, cacheSamples: samples,
  };
}

function summarize(buckets: readonly StatusMetrics[]): StatusMetrics {
  const sum = (key: keyof Omit<StatusMetrics, "state">) => buckets.reduce((total, row) => total + (row[key] ?? 0), 0);
  const mean = (key: "latencyMs" | "cacheBps", weight: "latencySamples" | "cacheSamples", n: number) =>
    n ? Math.round(buckets.reduce((total, row) => total + (row[key] ?? 0) * row[weight], 0) / n) : null;
  const spanMs = sum("spanMs"), monitoredMs = sum("monitoredMs"), operationalMs = sum("operationalMs");
  const requestMs = sum("requestMs"), latencySamples = sum("latencySamples"), cacheSamples = sum("cacheSamples");
  return {
    state: !monitoredMs || monitoredMs < spanMs ? "unknown" : operationalMs === spanMs ? "operational" : operationalMs ? "degraded" : "unavailable",
    spanMs, monitoredMs, operationalMs, requestMs, requests: requestMs ? sum("requests") : null,
    completed: requestMs ? sum("completed") : null,
    latencyMs: mean("latencyMs", "latencySamples", latencySamples), latencySamples,
    cacheBps: mean("cacheBps", "cacheSamples", cacheSamples), cacheSamples,
  };
}

export const previewModelStatus: StatusPreview = (models, period, endMs) => {
  const windows = statusIntervals(period, endMs);
  const slotsPerWindow = period === "day" ? 1 : 12;
  const count = windows.length * slotsPerWindow;
  const samples = models.map(({ id }) => {
    const profile = profiles.get(id);
    return Array.from({ length: count }, (_, index) => sample(profile, count - index - 1));
  });
  return {
    summary: summarize(samples.flat()),
    items: models.map(({ id, publisher }, index) => {
      const buckets = samples[index]!;
      return {
        model: id, publisher: publisher ?? null, metrics: summarize(buckets),
        intervals: windows.map((window, slot) => ({ ...window, metrics: slotsPerWindow === 1
          ? buckets[slot]! : summarize(buckets.slice(slot * slotsPerWindow, (slot + 1) * slotsPerWindow)) })),
      };
    }),
  };
};
