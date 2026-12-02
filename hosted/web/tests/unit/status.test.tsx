import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "../../src/i18n/LocaleProvider";
import { StatusPage } from "../../src/features/status/StatusPage";
import { statusIntervals } from "../../src/features/status/history";
import { groupSummary, statusGroups, statusRows } from "../../src/features/status/model";
import { previewModelStatus } from "../../src/preview/modelStatus";
import { previewSnapshot } from "../../src/preview/snapshot";

describe("Model status presentation", () => {
  test("day and week windows cover the requested UTC period without gaps or future intervals", () => {
    const end = Date.parse("2026-11-01T14:32:00Z");
    for (const [period, count, duration] of [["day", 48, 86_400_000], ["week", 28, 604_800_000]] as const) {
      const intervals = statusIntervals(period, end);
      expect(intervals).toHaveLength(count);
      expect(intervals[0]!.startMs).toBe(end - duration);
      expect(intervals.at(-1)!.endMs).toBe(end);
      intervals.forEach((interval, index) => {
        expect(interval.endMs - interval.startMs).toBe(duration / count);
        expect(interval.endMs).toBeLessThanOrEqual(end);
        if (index) expect(interval.startMs).toBe(intervals[index - 1]!.endMs);
      });
    }
    expect(statusIntervals("day", NaN)).toEqual([]);
    expect(statusIntervals("week", Infinity)).toEqual([]);
  });

  test("catalog entries are unknown, not successful probes or zero-traffic evidence", () => {
    const models = previewSnapshot.models.map(({ id, name }) => ({ id, name }));
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage models={models} asOf={previewSnapshot.asOf} /></LocaleProvider>);
    const rows = html.match(/<tbody>([\s\S]*?)<\/tbody>/)![1]!;
    expect(rows.match(/class="model-status-row"/g)).toHaveLength(previewSnapshot.models.length);
    expect(rows).not.toMatch(/data-state="(?:operational|degraded|unavailable)"/);
    expect(rows).not.toMatch(/\d+%/);
    expect(rows).not.toContain("Primary API");
    expect(rows).not.toContain("Backup API");
    expect(rows.match(/tabindex="0"/g)).toHaveLength(previewSnapshot.models.length);
    expect(html).not.toContain("Awaiting monitoring data");
    expect(html).not.toContain('class="model-status-monitor"');
    expect(rows).not.toContain('class="model-status-state"');
    expect(rows).toContain('class="sr-only">No data</span>');
  });

  test("preview totals match the selected catalog and the interval histories", () => {
    const end = Date.parse(previewSnapshot.asOf);
    const models = [previewSnapshot.models[1]!, previewSnapshot.models[0]!];
    const day = previewModelStatus(models, "day", end);
    const week = previewModelStatus(models, "week", end);
    expect(day.items.map(row => row.model)).toEqual(models.map(model => model.id));
    expect(week.summary.requests!).toBeGreaterThan(day.summary.requests!);
    for (const snapshot of [day, week]) {
      expect(snapshot.summary.requests).toBe(snapshot.items.reduce((total, row) => total + row.metrics.requests!, 0));
      for (const row of snapshot.items) {
        expect(row.intervals.at(-1)?.endMs).toBe(end);
        expect(row.metrics.requests).toBe(row.intervals.reduce((total, slot) => total + (slot.metrics?.requests ?? 0), 0));
      }
    }
    const empty = previewModelStatus([], "day", end);
    expect(empty.items).toEqual([]);
    expect(empty.summary.requests).toBeNull();
  });

  test("period switching belongs to the page heading and uses shared Relay tabs", () => {
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage /></LocaleProvider>);
    const header = html.match(/<header class="page-heading status-heading">([\s\S]*?)<\/header>/)![1]!;
    expect(header).toContain("<h1>Status</h1>");
    expect(header).toContain('class="relay-tabs model-status-period"');
    expect(header.match(/<button /g)).toHaveLength(2);
    expect(header).toContain('class="active" aria-pressed="true"');
    expect(header).toContain('aria-pressed="false"');
    expect(html).not.toContain('class="model-status-controls"');
    expect(html).not.toContain("period-buttons");
  });

  test("live grouping follows the snapshot order and its publisher metadata", () => {
    const { items } = previewModelStatus([
      { id: "demo-claude", name: "Claude", publisher: "Anthropic" },
      { id: "demo-gpt", name: "GPT", publisher: "OpenAI" },
      { id: "demo-gemini", name: "Gemini", publisher: null },
    ], "day", Date.parse(previewSnapshot.asOf));
    const rows = statusRows(items);
    expect(rows.map(row => row.id)).toEqual(["demo-claude", "demo-gpt", "demo-gemini"]);
    expect(statusGroups(rows).map(group => group.provider)).toEqual(["anthropic", "openai", "other"]);
    expect(rows[0]?.intervals).toBe(items[0]?.intervals);
    expect(statusGroups(statusRows([]))).toEqual([]);
  });

  test("group totals use measured time and latency samples, not means of model percentages", () => {
    const { items } = previewModelStatus(previewSnapshot.models.slice(0, 2), "day", Date.parse(previewSnapshot.asOf));
    const rows = statusRows(items);
    const left = rows[0]!, right = rows[1]!;
    expect(groupSummary([left])).toBe(left.metrics);
    expect(groupSummary([])).toBeUndefined();
    const snapshot = groupSummary([
      { ...left, metrics: { ...left.metrics!, monitoredMs: 40, operationalMs: 25, requests: 90, completed: 6, latencyMs: 100, latencySamples: 3 } },
      { ...right, metrics: { ...right.metrics!, monitoredMs: 100, operationalMs: 80, requests: 11, completed: 1, latencyMs: 300, latencySamples: 1 } },
      { ...right, metrics: { ...right.metrics!, monitoredMs: 0, operationalMs: 0, requestMs: 0, requests: null, completed: null, latencyMs: null, latencySamples: 0 } },
    ]);
    expect(snapshot).toMatchObject({ monitoredMs: 140, operationalMs: 105, requests: 101, completed: 7, latencyMs: 150,
      latencySamples: 4, cacheBps: null, cacheSamples: 0 });
  });

  test("a fully monitored degraded model does not turn into an outage in the group", () => {
    const { items } = previewModelStatus(previewSnapshot.models.slice(0, 2), "day", Date.parse(previewSnapshot.asOf));
    const rows = statusRows(items).map((row, index) => ({
      ...row, metrics: { ...row.metrics!, monitoredMs: row.metrics!.spanMs, operationalMs: 0,
        state: index === 0 ? "degraded" as const : "unavailable" as const },
    }));
    expect(groupSummary(rows)?.state).toBe("degraded");
  });

  test("one legend sits between the model scope and search, before the table", () => {
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage models={previewSnapshot.models} /></LocaleProvider>);
    expect(html.match(/class="model-status-legend"/g)).toHaveLength(1);
    const heading = html.indexOf('id="status-models-title"');
    const legend = html.indexOf('class="model-status-legend"');
    const search = html.indexOf('class="model-status-search"');
    const table = html.indexOf('class="table-shell model-status-frame"');
    expect(heading).toBeGreaterThanOrEqual(0);
    expect(legend).toBeGreaterThan(heading);
    expect(search).toBeGreaterThan(legend);
    expect(table).toBeGreaterThan(search);
  });

  test("an absent catalog does not manufacture rows or an outage", () => {
    const html = renderToStaticMarkup(<LocaleProvider><StatusPage /></LocaleProvider>);
    expect(html).toContain("No models available yet");
    expect(html).not.toContain('class="model-status-row"');
    expect(html).not.toContain('class="model-status-tooltip"');
  });
});
