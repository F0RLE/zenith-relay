import { describe, expect, test } from "bun:test";
import { parseModelStatus } from "@/api/models/modelStatus";
import { parsePublicStatus } from "@/api/public/publicStatus";
import { publicStatusSnapshot } from "../../fixtures/modelStatus";

const step = 1_800_000;
const from = Date.parse("2024-03-01T12:34:56.789Z");
const cell = {
  state: "unknown", span_ms: step, monitored_ms: 0, operational_ms: 0,
  request_ms: 0, requests: null as number | null, completed: null as number | null,
  cache_samples: 0, cache_bps: null as number | null, latency_ms: null as number | null, latency_samples: 0,
};

function response() {
  const last = { ...cell, request_ms: 80000, requests: 0, completed: 0 };
  const total = { ...last, span_ms: step * 48 };
  return {
    hours: 24, as_of_ms: from + step * 48,
    intervals: Array.from({ length: 48 }, (_, i) => ({ from_ms: from + i * step, to_ms: from + (i + 1) * step })),
    summary: total,
    items: [{
      model: "vendor/new:model", publisher: "openai" as string | null, metrics: total,
      history: Array.from({ length: 48 }, (_, i) => i === 47 ? last : { ...cell }),
    }],
  };
}

describe("public model status", () => {
  const at = Date.UTC(2026, 11, 8, 10);
  test("uses the complete ordered price catalog bound and rejects duplicate or private rows", () => {
    const data = publicStatusSnapshot(24, Array.from({ length: 128 }, (_, n) => ({
      model: `model-${128 - n}`, state: "unknown", observed_until_ms: null,
    })));
    const { items } = data;
    expect(parsePublicStatus(data, 24).items.map(row => row.model)).toEqual(items.map(row => row.model));
    expect(() => parsePublicStatus({ ...data, items: [...items, { ...items[0], model: "extra" }] }, 24)).toThrow();
    expect(() => parsePublicStatus({ ...data, items: [items[0], items[0]] }, 24)).toThrow();
    expect(() => parsePublicStatus({ ...data, items: [{ ...items[0], source: "private" }] }, 24)).toThrow();
    expect(() => parsePublicStatus({ ...data, summary: { requests: 0 } }, 24)).toThrow();
    Object.assign(items[0]!.history[0]!, { requests: 0 });
    expect(() => parsePublicStatus(data, 24)).toThrow();
  });

  test("weekly windows preserve unknown intervals and only aggregate measured time", () => {
    const data = publicStatusSnapshot(168, [{
      model: "fixture", state: "paused", observed_until_ms: null, observation: i => i === 0 ? "unknown" : "operational",
    }]);
    const row = parsePublicStatus(data, 168).items[0]!;
    expect(row.intervals).toHaveLength(28);
    expect(row.current.state).toBe("paused");
    expect(row.metrics.operationalMs).toBe(27 * 21_600_000);
    expect(row.metrics).not.toHaveProperty("requests");
    expect(() => parsePublicStatus(data, 24)).toThrow();
    data.items[0]!.metrics.operational_ms--;
    expect(() => parsePublicStatus(data, 168)).toThrow();
  });

  test("a route outage needs no fabricated monitor time; positive health still requires evidence", () => {
    const read = (state: Parameters<typeof publicStatusSnapshot>[1][number]["state"], observed_until_ms: number | null) =>
      parsePublicStatus(publicStatusSnapshot(24, [{ model: "fixture", state, observed_until_ms }], at), 24).items[0]!.current;
    expect(read("unavailable", null)).toMatchObject({ state: "unavailable", observedUntilMs: null });
    expect(read("unavailable", at).observedUntilMs).toBe(at);
    for (const state of ["operational", "degraded"] as const) {
      expect(read(state, at).state).toBe(state);
      expect(() => read(state, null)).toThrow();
      expect(() => read(state, at - step)).toThrow();
      expect(() => read(state, at + step)).toThrow();
    }
    for (const state of ["unknown", "paused"] as const) expect(() => read(state, at)).toThrow();
  });
});

describe("server model status", () => {
  test("server UTC bounds and unknown/zero are kept distinct", () => {
    const parsed = parseModelStatus(response(), 24);
    const history = parsed.items[0]!.intervals;
    expect(history[0]).toMatchObject({ startMs: from, metrics: { state: "unknown", requests: null, completed: null } });
    expect(history[47]).toMatchObject({ endMs: from + step * 48, metrics: { state: "unknown", requests: 0, completed: 0 } });
    expect(parsed.summary).toMatchObject({ requests: 0, latencyMs: null, cacheBps: null });
  });

  test("preserves exact nonalphabetical catalog order while rejecting duplicates", () => {
    const data = response();
    const first = data.items[0]!;
    data.items.push({ ...first, model: "another-model", publisher: null });
    data.summary = { ...data.summary, span_ms: step * 96, request_ms: data.summary.request_ms * 2 };
    const parsed = parseModelStatus(data, 24);
    expect(parsed.items.map(({ model, publisher }) => [model, publisher])).toEqual([
      ["vendor/new:model", "openai"], ["another-model", null],
    ]);
    data.items[1]!.publisher = "Not a publisher ID";
    expect(() => parseModelStatus(data, 24)).toThrow();
    data.items[1]!.publisher = null;
    data.items[1]!.model = first.model;
    expect(() => parseModelStatus(data, 24)).toThrow();
  });

  test("rejects malformed windows, unobserved health and incomplete sample claims", () => {
    const bad = response();
    bad.intervals[4]!.from_ms++;
    expect(() => parseModelStatus(bad, 24)).toThrow();
    expect(() => parseModelStatus(response(), 168)).toThrow();
    const partial = response();
    Object.assign(partial.items[0]!.history[4]!, { state: "operational", monitored_ms: step / 2, operational_ms: step / 2 });
    expect(() => parseModelStatus(partial, 24)).toThrow();
    const inconsistent = response();
    Object.assign(inconsistent.items[0]!.history[4]!, { cache_samples: 1, cache_bps: 9000 });
    expect(() => parseModelStatus(inconsistent, 24)).toThrow();
    Object.assign(inconsistent.items[0]!.history[4]!, {
      request_ms: 80000, requests: 1, completed: 1, latency_ms: 90001, latency_samples: 1,
      cache_samples: 0, cache_bps: null,
    });
    expect(() => parseModelStatus(inconsistent, 24)).toThrow();
  });

  test("completed is independent of latency but bounded by recorded requests", () => {
    const data = response();
    const counts = { requests: 3, completed: 2, latency_ms: 121, latency_samples: 1 };
    Object.assign(data.items[0]!.history[47]!, counts);
    Object.assign(data.items[0]!.metrics, counts);
    Object.assign(data.summary, counts);
    expect(parseModelStatus(data, 24).summary).toMatchObject({ requests: 3, completed: 2, latencySamples: 1 });
    data.summary.completed = 4;
    expect(() => parseModelStatus(data, 24)).toThrow();
    data.summary.completed = 0;
    expect(() => parseModelStatus(data, 24)).toThrow();
    data.summary.completed = null;
    expect(() => parseModelStatus(data, 24)).toThrow();
  });
});
