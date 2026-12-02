import { expect, test } from "../bun-playwright";
import { installTauriMock } from "./tauri-mock";
import { overviewPalette } from "../../../../shared/frontend/test-fixtures/overviewPalette";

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
  const chart = page.locator(".overview-token-trend");
  const legend = chart.getByRole("group", { name: "Тренд использования токенов" });
  const input = legend.getByRole("button", { name: "Вход", exact: true });
  const hitRate = legend.getByRole("button", { name: "Попадания в кэш", exact: true });
  const plot = chart.locator(".overview-token-trend-canvas");
  const tooltip = chart.getByRole("tooltip");
  const tokenScale = chart.locator(".overview-token-trend-axis span");
  const rateScale = chart.locator(".overview-token-trend-rate-axis span");

  await expect(legend.getByRole("button", { pressed: true })).toHaveCount(5);
  await expect(tokenScale).toHaveText(["800", "400", "0"]);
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
  await expect(plot.locator(".overview-token-trend-line, .overview-token-trend-dot")).toHaveCount(0);
  await expect(tokenScale).toHaveCount(0);

  await hitRate.press("Space");
  await expect(hitRate).toHaveAttribute("aria-pressed", "true");
  await expect(tokenScale).toHaveCount(0);
  await expect(rateScale).toHaveText(["100%", "50%", "0%"]);
  await expect(plot.locator("path.is-cache-rate")).toHaveCount(1);
  await expect(plot.locator(".overview-token-trend-dot.is-cache-rate")).toHaveCount(1);
  await plot.press("End");
  await expect(tooltip.locator("dt")).toHaveText(["Попадания в кэш"]);
  await expect(tooltip.locator("dd")).toHaveText(["50%"]);
  await input.click();
  await expect(input).toHaveAttribute("aria-pressed", "true");
  await expect(tokenScale).toHaveText(["800", "400", "0"]);
  await expect(chart.locator(".overview-token-trend-summary strong")).toHaveText("960");
  await expect(chart.locator(".overview-token-trend-summary small")).toHaveText("50% попадания");
});

for (const theme of ["light", "dark"] as const) {
  test(`${theme} overview uses the shared palette for plots and legend`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", theme, populated: true });
    await page.goto("/");
    await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");

    const tokens = page.locator(".overview-token-trend");
    for (const tone of ["input", "output", "cache-write", "cache-read", "cache-rate"] as const) {
      const color = overviewPalette[tone][theme];
      await expect(tokens.locator(`.overview-token-trend-legend .is-${tone} i`)).toHaveCSS("border-top-color", color);
      await expect(tokens.locator(`.overview-token-trend-line.is-${tone}`).first()).toHaveCSS("stroke", color);
      await expect(tokens.locator(`.overview-token-trend-dot.is-${tone}`).first()).toHaveCSS("border-top-color", color);
    }
    await expect(tokens.locator(".overview-token-trend-legend .is-cache-rate i")).toHaveCSS("border-top-style", "dashed");

    const performance = page.locator(".overview-chart.performance");
    for (const tone of ["speed", "e2e-speed"] as const) {
      const color = overviewPalette[tone][theme];
      await expect(performance.locator(`.overview-chart-legend .is-${tone} i`)).toHaveCSS("border-top-color", color);
      await expect(performance.locator(`.overview-chart-line.is-${tone}`).first()).toHaveCSS("stroke", color);
      await expect(performance.locator(`.overview-chart-dot.is-${tone}`).first()).toHaveCSS("border-top-color", color);
    }
    for (const tone of ["cost", "requests"] as const) {
      const chart = page.locator(`.overview-chart.${tone}`);
      await chart.locator(".overview-chart-canvas").press("End");
      await expect(chart.locator("[data-active] > .overview-chart-bar")).toHaveCSS("background-color", overviewPalette[tone][theme]);
    }
  });
}

for (const locale of ["en", "ru"] as const) {
  for (const theme of ["light", "dark"] as const) {
    test(`${locale} ${theme} overview aligns token scales and mirrors numeric axes`, async ({ page }) => {
      await installTauriMock(page, {
        mode: "local", locale, theme, populated: true,
        usageSummaryTotals: { generationOutputTokens: 1_000, generationMs: 1_000 },
      });
      await page.goto("/");
      await expect(page.locator(".overview-analytics")).toHaveClass(/has-data/);
      await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");

      const tones = ["performance", "cost", "requests", "weekly-capacity"];
      const stack = page.locator(".overview-chart-stack");
      await expect(stack.locator(":scope > .overview-chart:not(.tokens)")).toHaveCount(tones.length);
      for (const viewport of [{ width: 1600, height: 1000 }, { width: 1160, height: 900 }, { width: 390, height: 844 }]) {
        await page.setViewportSize(viewport);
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
        for (const chart of [layout.charts[0], layout.charts[1], layout.charts[4]]) {
          expect(Math.abs(chart.left - layout.left)).toBeLessThan(1);
          expect(Math.abs(chart.width - layout.width)).toBeLessThan(1);
        }
        if (viewport.width === 1600) {
          const [, , left, right] = layout.charts;
          expect(Math.abs(left.top - right.top)).toBeLessThan(1);
          expect(Math.abs(left.width - right.width)).toBeLessThan(1);
          expect(left.right).toBeLessThanOrEqual(right.left);
          expect(layout.charts[0].bottom).toBeLessThanOrEqual(layout.charts[1].top);
          expect(layout.charts[1].bottom).toBeLessThanOrEqual(left.top);
          expect(right.bottom).toBeLessThanOrEqual(layout.charts[4].top);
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
          const left = chart.locator(".overview-chart-y-axis:not(.overview-chart-y-axis-right)");
          const right = chart.locator(".overview-chart-y-axis-right");
          await expect(right).toHaveAttribute("aria-hidden", "true");
          await expect(right.locator("span")).toHaveText(await left.locator("span").allTextContents());
          await expect(right.locator("span")).toHaveCount(3);
          await expect.poll(() => chart.locator(".overview-chart-body").evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
          const geometry = await chart.locator(".overview-chart-body").evaluate((node) => {
            const left = node.querySelector(".overview-chart-y-axis:not(.overview-chart-y-axis-right)")!;
            const right = node.querySelector(".overview-chart-y-axis-right")!;
            const plot = node.querySelector(".overview-chart-plot")!.getBoundingClientRect();
            return {
              leftEdge: left.getBoundingClientRect().right,
              rightEdge: right.getBoundingClientRect().left,
              plotLeft: plot.left,
              plotRight: plot.right,
              leftTicks: Array.from(left.children, (tick) => tick.getBoundingClientRect().top),
              rightTicks: Array.from(right.children, (tick) => tick.getBoundingClientRect().top),
            };
          });
          expect(geometry.leftEdge).toBeLessThanOrEqual(geometry.plotLeft);
          expect(geometry.rightEdge).toBeGreaterThanOrEqual(geometry.plotRight);
          for (let index = 0; index < 3; index += 1) {
            expect(Math.abs(geometry.leftTicks[index] - geometry.rightTicks[index])).toBeLessThan(1);
          }
          await chart.screenshot({ path: `output/playwright/overview-axis-${tone}-${locale}-${theme}-${viewport.width}.png` });
        }

        const tokens = page.locator(".overview-token-trend");
        await expect(tokens.locator(".overview-chart-y-axis-right")).toHaveCount(0);
        await expect(tokens.locator(".overview-token-trend-axis span")).toHaveCount(3);
        await expect(tokens.locator(".overview-token-trend-rate-axis span")).toHaveText(["100%", "50%", "0%"]);
        await expect.poll(() => tokens.locator(".overview-token-trend-body").evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
        await expect.poll(() => page.locator(".overview-chart-stack").evaluate((node) => {
          const tokenPlot = node.querySelector(".overview-token-trend-plot")!.getBoundingClientRect();
          const referencePlot = node.querySelector(".overview-chart.cost .overview-chart-plot")!.getBoundingClientRect();
          const leftTicks = node.querySelectorAll(".overview-token-trend-axis > span");
          const rightTicks = node.querySelectorAll(".overview-token-trend-rate-axis > span");
          const referenceLeft = node.querySelector(".overview-chart.cost .overview-chart-y-axis > span")!.getBoundingClientRect();
          const referenceRight = node.querySelector(".overview-chart.cost .overview-chart-y-axis-right > span")!.getBoundingClientRect();
          const leftGap = referencePlot.left - referenceLeft.right;
          const rightGap = referenceRight.left - referencePlot.right;
          return Math.max(
            ...Array.from(leftTicks, (tick) => Math.abs(tokenPlot.left - tick.getBoundingClientRect().right - leftGap)),
            ...Array.from(rightTicks, (tick) => Math.abs(tick.getBoundingClientRect().left - tokenPlot.right - rightGap)),
          );
        })).toBeLessThan(1);
        await tokens.screenshot({ path: `output/playwright/overview-axis-tokens-${locale}-${theme}-${viewport.width}.png` });
        await stack.screenshot({ path: `output/playwright/overview-layout-${locale}-${theme}-${viewport.width}.png` });
      }
    });
  }
}
