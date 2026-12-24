import { describe, expect, test } from "bun:test";
import type { ComponentProps } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Activity } from "@/components/Icons";
import { Chart } from "@/features/overview/OverviewChart";
import { OverviewScreen } from "@/features/overview/OverviewScreen";
import { chartCeiling, chartLinePath, chartScale } from "@shared/usage/chartScale";
import { LocaleProvider } from "@/i18n/LocaleProvider";

describe("Hosted chart presentation", () => {
  test("readable ceilings cover the data without modifying source values", () => {
    const values = Object.freeze([null, 15780, 100, 0]);
    expect(chartCeiling(values, "tokens")).toBe(20000);
    expect(values).toEqual([null, 15780, 100, 0]);
    expect(chartCeiling([76.88], "tok/s")).toBe(100);
    expect(chartCeiling([5], "requests")).toBe(6);
  });
  test("money axes keep distinct microUSD ticks, including tiny and empty ranges", () => {
    expect(chartCeiling([.008388], "USD")).toBe(.01);
    expect(chartCeiling([.004197], "USD")).toBe(.005);
    expect(chartCeiling([.000001], "USD")).toBe(.000002);
    for (const amount of [0, .000001, .000009, .000012, .004197, .008388, 1.5]) {
      const ceiling = chartCeiling([amount], "USD");
      expect(ceiling).toBeGreaterThanOrEqual(amount);
      expect(new Set([0, ceiling / 2, ceiling].map(value => value.toFixed(6))).size).toBe(3);
    }
  });
  test("missing intervals break paths while known zero observations remain", () => {
    expect(chartLinePath([2, null, 0, 4], 4)).toBe("M12.50 50.00 M62.50 100.00 L87.50 0.00");
    expect(chartLinePath([null, null], 1)).toBe("");
    expect(chartLinePath([], 1)).toBe("");
  });
  test("signed amounts share a baseline with margin and hidden series do not create axes", () => {
    const cost = { values: [-.25, .9, 0] };
    const margin = { values: [null, -250, 80], percentage: true };
    expect(chartScale([cost, margin], "USD")).toEqual({
      primary: true, rate: true, ceiling: 1, percentMax: 300, ticks: [1, .5, 0, -.5, -1],
    });
    expect(chartScale([cost], "USD")).toMatchObject({ rate: false, ticks: [1, .5, 0, -.5] });
    expect(chartScale([margin], "USD")).toMatchObject({ primary: false, rate: true });
    expect(chartScale([{ values: [null] }], "USD")).toMatchObject({ primary: false, rate: false });
  });
  test("known zero is not presented as missing measurement", () => {
    const buckets = [{ startMs: 0, endMs: 1, interval: "00:00 — 00:01 UTC", rows: [] }];
    const render = (value: number | null) => renderToStaticMarkup(<LocaleProvider><Chart buckets={buckets} measure={() => value} icon={Activity} label="Requests" total="0" unit="requests" tone="requests" /></LocaleProvider>);
    expect(render(0)).not.toContain("No measurements");
    expect(render(0)).toContain('data-value="0"');
    expect(render(null)).toContain("No measurements");
    expect(render(null)).not.toContain('data-value="0"');
  });
  test("empty, loading and failed reports have distinct chart states", () => {
    const empty = { requests: 0n, samples: 0n, partial: 0n, unsettled: 0n, tokens: 0n, spend: 0n, activity: null };
    const data = { totals: empty, buckets: [{ ...empty, from: 0, to: 3600000 }] };
    const render = (state: Pick<ComponentProps<typeof OverviewScreen>, "data" | "error">, model = "") =>
      renderToStaticMarkup(<LocaleProvider><OverviewScreen id="test-overview" model={model} models={[]} onModelChange={() => {}}
        periods={{ hours: 24, onChange: () => {} }} {...state} /></LocaleProvider>);
    const ready = render({ data });
    expect(ready.match(/role="img"/g)).toHaveLength(4);
    expect(ready).not.toContain("No requests found");
    expect(ready).not.toContain("Reset filters");
    expect(render({ data }, "test-model")).toContain("Reset filters");
    expect(ready).toContain("No measurements");
    expect(ready).toContain('class="overview-chart-summary">—</strong>');
    expect(ready).not.toContain('role="link"');
    const loading = render({});
    expect(loading).toContain('class="overview-chart-stack" aria-hidden="true"');
    expect(loading.match(/class="overview-loading-plot"/g)).toHaveLength(4);
    expect(loading).not.toContain('role="img"');
    expect(loading).not.toContain("No measurements");
    const failed = render({ error: "report_network" });
    expect(failed).toContain('role="alert"');
    expect(failed).not.toContain("overview-chart-stack");
  });
});
