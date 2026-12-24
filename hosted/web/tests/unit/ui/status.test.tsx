import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/i18n/LocaleProvider";
import { StatusPage } from "@/features/status/StatusPage";
import { parseModelStatus } from "@/api/models/modelStatus";
import { groupCatalogCompanies } from "@/features/models/catalogOrder";
import { groupSummary, statusRows } from "@/features/status/model";
import { statusSnapshot } from "../../fixtures/modelStatus";

function catalog() {
  return parseModelStatus(statusSnapshot(24, ["fixture-a", "fixture-b"]), 24);
}

describe("Model status presentation", () => {
  test("day and week windows cover the requested UTC period without gaps or future intervals", () => {
    const end = Date.parse("2026-11-01T14:32:00Z");
    for (const [hours, count, duration] of [[24, 48, 86_400_000], [168, 28, 604_800_000]] as const) {
      const { intervals } = parseModelStatus(statusSnapshot(hours, ["fixture"], end), hours).items[0]!;
      expect(intervals).toHaveLength(count);
      expect(intervals[0]!.startMs).toBe(end - duration);
      expect(intervals.at(-1)!.endMs).toBe(end);
      intervals.forEach((interval, index) => {
        expect(interval.endMs - interval.startMs).toBe(duration / count);
        expect(interval.endMs).toBeLessThanOrEqual(end);
        if (index) expect(interval.startMs).toBe(intervals[index - 1]!.endMs);
      });
    }
    expect(() => parseModelStatus(statusSnapshot(24, [], NaN), 24)).toThrow();
    expect(() => parseModelStatus(statusSnapshot(168, [], Infinity), 168)).toThrow();
  });

  test("catalog entries are unknown, not successful probes or zero-traffic evidence", () => {
    const rows = statusRows(catalog().items);
    for (const row of rows) {
      expect(row.metrics).toMatchObject({ state: "unknown", requests: null, completed: null });
      expect(row.intervals.every(i => i.metrics?.state === "unknown")).toBe(true);
    }
  });

  test("period switching belongs to the page heading and uses shared Relay tabs", () => {
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage /></LocaleProvider>);
    const header = html.match(/<header class="page-heading status-heading">([\s\S]*?)<\/header>/)![1]!;
    expect(header).toContain("<h1>Status</h1>");
    expect(header).toContain('class="relay-tabs model-status-period"');
    expect(header.match(/<button /g)).toHaveLength(3);
    expect(header).toContain('class="active" aria-pressed="true"');
    expect(header).toContain('aria-pressed="false"');
    expect(header).toContain('class="model-status-controls"');
    expect(html).not.toContain("period-buttons");
  });

  test("live grouping follows the snapshot order and its publisher metadata", () => {
    const snapshot = statusSnapshot(24, ["demo-claude", "demo-gpt", "demo-gemini"]);
    const { items } = parseModelStatus({ ...snapshot, items: snapshot.items.map((item, i) => ({
      ...item, publisher: ["anthropic", "openai", null][i],
    })) }, 24);
    const rows = statusRows(items);
    expect(rows.map(row => row.id)).toEqual(["demo-claude", "demo-gpt", "demo-gemini"]);
    expect(groupCatalogCompanies(rows).map(group => group.provider)).toEqual(["anthropic", "openai", "other"]);
    expect(rows[0]?.intervals).toBe(items[0]?.intervals);
    expect(groupCatalogCompanies(statusRows([]))).toEqual([]);
  });

  test("group totals use measured time and latency samples, not means of model percentages", () => {
    const { items } = catalog();
    const rows = statusRows(items);
    const left = rows[0]!, right = rows[1]!;
    expect(groupSummary([left])).toBe(left.metrics);
    expect(groupSummary([])).toBeUndefined();
    const snapshot = groupSummary([
      { ...left, metrics: { ...left.metrics!, monitoredMs: 40, operationalMs: 25, requestMs: 40, requests: 90, completed: 6, latencyMs: 100, latencySamples: 3 } },
      { ...right, metrics: { ...right.metrics!, monitoredMs: 100, operationalMs: 80, requestMs: 100, requests: 11, completed: 1, latencyMs: 300, latencySamples: 1 } },
      { ...right, metrics: { ...right.metrics!, monitoredMs: 0, operationalMs: 0, requestMs: 0, requests: null, completed: null, latencyMs: null, latencySamples: 0 } },
    ]);
    expect(snapshot).toMatchObject({ monitoredMs: 140, operationalMs: 105, requests: 101, completed: 7, latencyMs: 150,
      latencySamples: 4, cacheBps: null, cacheSamples: 0 });
  });

  test("a fully monitored degraded model does not turn into an outage in the group", () => {
    const { items } = catalog();
    const rows = statusRows(items).map((row, index) => ({
      ...row, metrics: { ...row.metrics!, monitoredMs: row.metrics!.spanMs, operationalMs: 0,
        state: index === 0 ? "degraded" as const : "unavailable" as const },
    }));
    expect(groupSummary(rows)?.state).toBe("degraded");
  });

  test("one legend sits between the model scope and search, before the pending rows", () => {
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage /></LocaleProvider>);
    expect(html.match(/class="model-status-legend"/g)).toHaveLength(1);
    const heading = html.indexOf('id="status-models-title"');
    const legend = html.indexOf('class="model-status-legend"');
    const search = html.indexOf('class="model-status-search"');
    const table = html.indexOf('class="table-shell workspace-loading-rows"');
    expect(heading).toBeGreaterThanOrEqual(0);
    expect(legend).toBeGreaterThan(heading);
    expect(search).toBeGreaterThan(legend);
    expect(table).toBeGreaterThan(search);
  });

  test("a pending catalog does not manufacture rows or an outage", () => {
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage /></LocaleProvider>);
    expect(html).not.toContain("No models available yet");
    expect(html).not.toContain('class="model-status-row"');
    expect(html).not.toContain('class="model-status-tooltip"');
  });
});
