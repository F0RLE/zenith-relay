import { useEffect, useState, useSyncExternalStore } from "react";
import { relayCommands } from "@/features/relay/api/commands";
import type { ProxyPoolEntry, ProxySpeedTestResult as Sample } from "@/features/relay/api/types";

type Job = { runId: string; limit: number; progress?: Sample; stopping?: boolean };
type Reading = { job?: Job; result?: Sample; cancelled?: boolean; cancelFailed?: boolean };
type Snapshot = { readings: Map<string, Reading>; history: Sample[]; historyFailed: boolean };

function prepend(history: Sample[], result: Sample) {
  let kept = 0;
  return [result, ...history.filter(row => row.proxyId !== result.proxyId ||
    (row.measuredAtMs !== result.measuredAtMs && ++kept < 6))].slice(0, 256);
}

// The workspace owns the queue. Search, card remounts and closing the dialog
// do not interrupt a measurement or subscribe the whole inventory to its ticks.
export class ProxyMeasurements {
  private snapshot: Snapshot = { readings: new Map(), history: [], historyFailed: false };
  private readonly listeners = new Set<() => void>();
  readonly subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    return () => this.listeners.delete(notify);
  };
  readonly read = () => this.snapshot;
  private publish(next: Partial<Snapshot>) {
    this.snapshot = { ...this.snapshot, ...next };
    this.listeners.forEach(notify => notify());
  }
  private update(id: string, value: Reading, history = this.snapshot.history) {
    this.publish({ readings: new Map(this.snapshot.readings).set(id, value), history });
  }
  readonly restore = () => {
    let active = true;
    void relayCommands.proxySpeedHistory().then(saved => {
      if (!active) return;
      const { readings, history } = this.snapshot;
      const merged = new Map(readings);
      for (const result of saved) {
        if (!merged.has(result.proxyId)) merged.set(result.proxyId, { result });
      }
      this.publish({ readings: merged, history: history.reduceRight(prepend, saved) });
    }).catch(() => { if (active) this.publish({ historyFailed: true }); });
    return () => {
      active = false;
      for (const [id, { job }] of this.snapshot.readings) {
        if (job) void this.stop(id);
      }
    };
  };
  retain(entries: readonly ProxyPoolEntry[]) {
    const ids = new Set(entries.map(entry => entry.id));
    const readings = new Map(this.snapshot.readings);
    for (const [id, { job }] of readings) {
      if (ids.has(id)) continue;
      if (job) void this.stop(id);
      readings.delete(id);
    }
    if (readings.size !== this.snapshot.readings.size) {
      this.publish({ readings, history: this.snapshot.history.filter(row => ids.has(row.proxyId)) });
    }
  }
  async start(id: string, limit: number) {
    if (this.snapshot.readings.get(id)?.job) return;
    const runId = crypto.randomUUID();
    const current = () => this.snapshot.readings.get(id)?.job;
    this.update(id, { job: { runId, limit } });
    let result: Sample | null;
    try {
      result = await relayCommands.testStoredProxySpeed(id, runId, limit, progress => {
        const job = current();
        if (job?.runId !== runId || progress.proxyId !== id || job.stopping) return;
        this.update(id, { job: { ...job, progress } });
      });
      if (result && result.proxyId !== id) throw new Error();
    } catch {
      result = {
        proxyId: id, measuredAtMs: Date.now(), elapsedMs: 0, downloadedBytes: 0,
        downloadMbps: null, peakMbps: null, idleMs: null, loadedMs: null,
        rates: [], latencies: [], errorCode: "proxy_check_unavailable", historyUnavailable: false,
      };
    }
    if (current()?.runId !== runId) return;
    const { history } = this.snapshot;
    if (!result) {
      const previous = history.find(item => item.proxyId === id);
      this.update(id, { cancelled: true, ...(previous && { result: previous }) });
    } else if (result.errorCode || result.downloadMbps == null) {
      this.update(id, { result });
    } else {
      this.update(id, { result }, prepend(history, result));
    }
  }
  async stop(id: string) {
    const job = this.snapshot.readings.get(id)?.job;
    if (!job || job.stopping) return;
    this.update(id, { job: { ...job, stopping: true } });
    const stopped = await relayCommands.cancelProxySpeed(id, job.runId).catch(() => false);
    if (!stopped && this.snapshot.readings.get(id)?.job?.runId === job.runId) {
      this.update(id, { job, cancelFailed: true });
    }
  }
}

export function useProxyMeasurements(entries: readonly ProxyPoolEntry[]) {
  const [store] = useState(() => new ProxyMeasurements());
  useEffect(store.restore, [store]);
  useEffect(() => store.retain(entries), [store, entries]);
  return store;
}

export function useMeasurement(store: ProxyMeasurements, id: string) {
  return useSyncExternalStore(store.subscribe, () => store.read().readings.get(id));
}

export function utcOffset(zone: string | null | undefined, at: number) {
  if (!zone) return null;
  try {
    return new Intl.DateTimeFormat("en", { timeZone: zone, timeZoneName: "longOffset" })
      .formatToParts(at).find(part => part.type === "timeZoneName")?.value.replace("GMT", "UTC") ?? null;
  } catch { return null; }
}
