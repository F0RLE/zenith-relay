export function statusSnapshot(hours: 24 | 168, models: string[], stamp = Date.UTC(2026, 10, 20, 10)) {
  const span = hours * 3600000, count = hours === 24 ? 48 : 28, step = span / count;
  const metrics = (length: number) => ({
    state: "unknown", span_ms: length, monitored_ms: 0, operational_ms: 0, request_ms: 0,
    requests: null, completed: null, latency_ms: null, latency_samples: 0, cache_bps: null, cache_samples: 0,
  });
  return {
    hours, as_of_ms: stamp, summary: metrics(span * models.length),
    intervals: Array.from({ length: count }, (_, i) => ({ from_ms: stamp - span + i * step, to_ms: stamp - span + (i + 1) * step })),
    items: models.map(model => ({ model, publisher: null, current: { state: "unknown", observed_until_ms: null },
      metrics: metrics(span), history: Array.from({ length: count }, () => metrics(step)) })),
  };
}

type Observation = "operational" | "degraded" | "unavailable" | "unknown";

export function publicStatusSnapshot(hours: 24 | 168, models: {
  model: string; publisher?: string; state: Observation | "paused"; observed_until_ms: number | null;
  observation?: (index: number, count: number) => Observation;
}[], stamp = Date.UTC(2026, 11, 8, 10)) {
  const { intervals } = statusSnapshot(hours, [], stamp);
  return {
    hours, as_of_ms: stamp, intervals,
    items: models.map(({ model, publisher = null, state, observed_until_ms, observation }) => {
      const history = intervals.map(({ from_ms, to_ms }, i) => {
        const span_ms = to_ms - from_ms;
        const slot = observation?.(i, intervals.length) ?? (observed_until_ms === null || state === "paused" ? "unknown" : state);
        return { state: slot, span_ms, monitored_ms: slot === "unknown" ? 0 : span_ms,
          operational_ms: slot === "operational" ? span_ms : 0 };
      });
      const monitored_ms = history.reduce((sum, m) => sum + m.monitored_ms, 0);
      const operational_ms = history.reduce((sum, m) => sum + m.operational_ms, 0);
      const span_ms = hours * 3_600_000;
      const metrics = { span_ms, monitored_ms, operational_ms,
        state: monitored_ms < span_ms ? "unknown" : operational_ms === span_ms ? "operational"
          : history.every(m => m.state === "unavailable") ? "unavailable" : "degraded" };
      return { model, publisher, state, observed_until_ms, history, metrics };
    }),
  };
}
