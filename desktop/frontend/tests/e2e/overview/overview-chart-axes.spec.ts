import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { checkOverviewCharts, overviewPalette } from "@shared/test-fixtures/overviewPalette";

test("token legend toggles lines, tooltip rows and scales without changing period totals", async ({ page }, info) => {
  await page.setViewportSize({ width: 390, height: 900 });
  await installTauriMock(page, {
    mode: "local", locale: "ru", theme: "dark", populated: true,
    usageSummaryTotals: {
      inputTokens: 800, outputTokens: 160, totalTokens: 960,
      cachedInputTokens: 400, cachedInputSamples: 1, cacheRateInputTokens: 800, cacheRateCachedInputTokens: 400,
      cacheWriteInputTokens: 200, cacheWriteInputSamples: 1,
    },
  });
  await page.goto("/");
  const chart = page.locator(".overview-chart.tokens");
  const legend = chart.getByRole("group", { name: "Тренд использования токенов" });
  const input = legend.getByRole("button", { name: "Вход", exact: true });
  const hitRate = legend.getByRole("button", { name: "Попадания в кэш", exact: true });
  const plot = chart.locator(".overview-chart-canvas");
  const tooltip = chart.getByRole("tooltip");
  const tokenScale = chart.locator(".overview-chart-y-axis span");
  const rateScale = chart.locator(".overview-chart-rate-axis span");

  await expect(legend.getByRole("button", { pressed: true })).toHaveCount(5);
  await expect(tokenScale).toHaveText(["1 тыс.", "500", "0"]);
  await input.click();
  await expect(input).toHaveAttribute("aria-pressed", "false");
  await expect(input).toHaveCSS("text-decoration-line", "line-through");
  await expect(plot.locator(".is-input")).toHaveCount(0);
  await expect(tokenScale).toHaveText(["400", "200", "0"]);
  await hitRate.press("Space");
  await expect(hitRate).toHaveAttribute("aria-pressed", "false");
  await expect(rateScale).toHaveCount(0);
  await expect(plot.locator(".is-cache-rate")).toHaveCount(0);
  await legend.getByRole("button", { name: "Создание кэша", exact: true }).click();
  await plot.press("End");
  await expect(tooltip.locator("dt")).toHaveText(["Выход", "Чтение кэша"]);
  await expect(tooltip.locator(".is-cache-read")).toHaveCSS("border-top-width", "1px");
  await chart.screenshot({ path: info.outputPath("token-legend-filtered.png") });

  for (const name of ["Выход", "Чтение кэша"]) {
    await legend.getByRole("button", { name, exact: true }).click();
  }
  await expect(plot).toContainText("Выберите показатель");
  await expect(plot).not.toHaveAttribute("tabindex");
  await expect(plot.locator(".overview-chart-line, .overview-chart-dot")).toHaveCount(0);
  await expect(tokenScale).toHaveCount(0);

  await hitRate.press("Space");
  await expect(hitRate).toHaveAttribute("aria-pressed", "true");
  await expect(tokenScale).toHaveCount(0);
  await expect(rateScale).toHaveText(["100%", "50%", "0%"]);
  await expect(plot.locator("path.is-cache-rate")).toHaveCount(1);
  await expect(plot.locator(".overview-chart-dot.is-cache-rate")).toHaveCount(1);
  await plot.press("End");
  await expect(tooltip.locator("dt")).toHaveText(["Попадания в кэш"]);
  await expect(tooltip.locator("dd")).toHaveText(["50%"]);
  await input.click();
  await expect(input).toHaveAttribute("aria-pressed", "true");
  await expect(tokenScale).toHaveText(["1 тыс.", "500", "0"]);
  await expect(chart.locator(".overview-chart-total strong")).toHaveText("960");
  await expect(chart.locator(".overview-chart-total small")).toHaveText("Попадания в кэш: 50 %");
});

for (const theme of ["light", "dark"] as const) {
  test(`${theme} overview uses the shared palette for plots and legend`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", theme, populated: true });
    await page.goto("/");
    await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");

    await checkOverviewCharts(page, theme, expect);
    const isolated = page.locator(".tokens .overview-chart-dot.is-input[data-isolated]");
    await expect(isolated).toHaveCSS("opacity", "1");
    await expect(isolated).toHaveCSS("border-top-color", overviewPalette.input[theme]);
  });
}

test("stacked overview aligns plot edges and the last interval across periods", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "ru", theme: "dark", populated: true,
    usageSummaryTotals: {
      apiEquivalent: { microUsd: 123_456_789_000, pricedTokens: 28, unpricedTokens: 0 },
    },
  });
  await page.goto("/");
  const overview = page.locator(".overview-analytics");
  const periods = page.getByRole("tablist", { name: "Период статистики" });
  const shell = page.locator(".relay-shell");
  const charts = overview.locator(".overview-chart-stack > .overview-chart");
  await expect(charts).toHaveCount(5);

  for (const [label, slots] of [["24 часа", 24], ["7 дней", 7], ["30 дней", 30]] as const) {
    await periods.getByRole("tab", { name: label, exact: true }).click();
    await expect(overview).toHaveAttribute("aria-busy", "false");
    await expect(charts.first().locator(".overview-chart-x-axis > span")).toHaveCount(slots);
    for (const width of [1160, 840, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(shell).toHaveClass(width < 1024 ? /sidebar-collapsed/ : /^relay-shell\s*$/);
      const plots = await charts.evaluateAll((items) => items.map((chart) => {
        const bounds = chart.getBoundingClientRect();
        const plot = chart.querySelector(".overview-chart-plot")!.getBoundingClientRect();
        const tick = chart.querySelector(".overview-chart-x-axis > span:last-child")!.getBoundingClientRect();
        const mark = chart.querySelector("ol > li:last-child > span")?.getBoundingClientRect();
        const scales = chart.querySelectorAll(".overview-chart-rate-axis > span");
        return {
          left: plot.left, right: plot.right,
          tick: tick.left + tick.width / 2, mark: mark ? mark.left + mark.width / 2 : null,
          scalesFit: Array.from(scales).every((label) => {
            const rect = label.getBoundingClientRect();
            return rect.left >= plot.right && rect.right <= bounds.right;
          }),
        };
      }));
      for (const [index, plot] of plots.entries()) {
        expect(plot.left).toBeCloseTo(plots[0].left, 0);
        expect(plot.right).toBeCloseTo(plots[0].right, 0);
        expect(plot.tick).toBeCloseTo(plots[0].tick, 0);
        if (index < 4) expect(plot.mark).toBeCloseTo(plot.tick, 0);
        expect(plot.scalesFit).toBe(true);
      }
    }
  }
});

for (const locale of ["en", "ru"] as const) {
  for (const theme of ["light", "dark"] as const) {
    test(`${locale} ${theme} overview pairs related charts and uses the right axis only for percentages`, async ({ page }) => {
      await installTauriMock(page, {
        mode: "local", locale, theme, populated: true,
        usageSummaryTotals: { generationOutputTokens: 1_000, generationMs: 1_000 },
      });
      await page.goto("/");
      await expect(page.locator(".overview-analytics")).toHaveClass(/has-data/);
      await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");

      const tones = ["performance", "cost", "requests", "weekly-capacity"];
      const shell = page.locator(".relay-shell");
      const stack = page.locator(".overview-chart-stack");
      await expect(stack.locator(":scope > .overview-chart:not(.tokens)")).toHaveCount(tones.length);
      for (const viewport of [{ width: 1600, height: 1000 }, { width: 1160, height: 900 }, { width: 390, height: 844 }]) {
        await page.setViewportSize(viewport);
        if (viewport.width === 390) await expect(shell).toHaveClass(/sidebar-collapsed/);
        const layout = await stack.evaluate((node) => {
          const bounds = node.getBoundingClientRect();
          return {
            left: bounds.left,
            width: bounds.width,
            charts: Array.from(node.children, (chart) => {
              const rect = chart.getBoundingClientRect();
              return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width };
            }),
          };
        });
        expect(layout.charts).toHaveLength(5);
        expect(layout.charts[0].left).toBeCloseTo(layout.left, 0);
        expect(layout.charts[0].width).toBeCloseTo(layout.width, 0);
        if (viewport.width === 1600) {
          for (const index of [1, 3]) {
            const left = layout.charts[index], right = layout.charts[index + 1];
            expect(left.top).toBeCloseTo(right.top, 0);
            expect(left.width).toBeCloseTo(right.width, 0);
            expect(right.left - left.right).toBeCloseTo(12, 0);
            expect(left.top - layout.charts[index - 1].bottom).toBeCloseTo(12, 0);
          }
        } else {
          for (const [index, chart] of layout.charts.entries()) {
            expect(Math.abs(chart.left - layout.left)).toBeLessThan(1);
            expect(Math.abs(chart.width - layout.width)).toBeLessThan(1);
            if (index > 0) expect(layout.charts[index - 1].bottom).toBeLessThanOrEqual(chart.top);
          }
        }
        await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
        const performanceHeader = stack.locator(".performance > header");
        await expect.poll(() => performanceHeader.evaluate((header) => {
          const title = header.querySelector(".overview-chart-title")!;
          const summary = header.querySelector(".overview-chart-summary")!;
          const label = title.getBoundingClientRect();
          const number = summary.getBoundingClientRect();
          return title.scrollWidth <= title.clientWidth + 1 && (label.right <= number.left || label.bottom <= number.top);
        })).toBe(true);
        for (const tone of tones) {
          const chart = page.locator(`.overview-chart.${tone}`);
          await expect(chart.locator(".overview-chart-y-axis")).toHaveCount(tone === "weekly-capacity" ? 0 : 1);
          await expect(chart.locator(".overview-chart-rate-axis, .overview-chart-y-axis-right")).toHaveCount(0);
          await expect.poll(() => chart.locator(".overview-chart-body").evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
          const ticks = chart.locator(".overview-chart-y-axis span");
          if (tone !== "weekly-capacity") await expect(ticks).toHaveCount(3);
          await chart.screenshot({ path: `output/playwright/overview-axis-${tone}-${locale}-${theme}-${viewport.width}.png` });
        }

        const tokens = stack.locator(".tokens");
        await expect(tokens.locator(".overview-chart-y-axis span")).toHaveCount(3);
        await expect(tokens.locator(".overview-chart-rate-axis span")).toHaveText(["100%", "50%", "0%"]);
        expect(await tokens.locator(".overview-chart-body").evaluate(node => {
          const plot = node.querySelector(".overview-chart-canvas")!.getBoundingClientRect();
          const left = node.querySelectorAll(".overview-chart-y-axis span");
          const right = node.querySelectorAll(".overview-chart-rate-axis span");
          return node.scrollWidth <= node.clientWidth && [...left].every((tick, i) => {
            const a = tick.getBoundingClientRect(), b = right[i]!.getBoundingClientRect();
            return a.right < plot.left && b.left > plot.right && Math.abs(a.top - b.top) < 1 &&
              Math.abs(a.top - (plot.top + plot.height * i / 2)) < 1;
          });
        })).toBe(true);
        await tokens.screenshot({ path: `output/playwright/overview-axis-tokens-${locale}-${theme}-${viewport.width}.png` });
        await stack.screenshot({ path: `output/playwright/overview-layout-${locale}-${theme}-${viewport.width}.png` });
      }
    });
  }
}
