import { expect, test } from "../../support/bun-playwright";
import type { LocalUsagePage } from "@/features/relay/api/types";
import { installTauriMock } from "../tauri-mock";

const edgeSlots = [0, 1, 22, 23];

for (const width of [320, 390, 1160]) {
  test(`overview selects the whole interval and keeps tooltips in bounds at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 900 });
    await installTauriMock(page, {
      mode: "local", locale: "ru", theme: "dark", populated: true,
      usageSummaryTotals: {
        inputTokens: 800, outputTokens: 160, cachedInputTokens: 400, cachedInputSamples: 1,
        cacheWriteInputTokens: 200, cacheWriteInputSamples: 1,
        cacheRateInputTokens: 800, cacheRateCachedInputTokens: 400,
        generationOutputTokens: 120, generationMs: 2_000,
        speedOutputTokens: 160, speedDurationMs: 4_000,
      },
    });
    await page.addInitScript((slots) => {
      const { __TAURI_INTERNALS__: host } = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args: unknown, options?: unknown) => Promise<unknown> };
      };
      const invoke = host.invoke.bind(host);
      host.invoke = async (command, args, options) => {
        const result = await invoke(command, args, options);
        if (command !== "get_local_usage_page") return result;
        const { fromMs, bucketMs } = (args as { input: { fromMs?: number; bucketMs?: number } }).input;
        if (fromMs == null || bucketMs == null) return result;
        const report = result as LocalUsagePage;
        return { ...report, buckets: slots.map((slot) => ({
          startMs: fromMs + bucketMs * slot,
          totals: { ...report.totals, inputTokens: 800 + slot, requests: slot + 1 },
        })) };
      };
    }, edgeSlots);
    await page.goto("/");
    await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");
    await expect(page.locator(".overview-metrics > div")).toHaveCount(3);
    expect(await page.locator(".overview-metrics span").evaluateAll(labels => labels.every(label =>
      label.scrollWidth <= label.clientWidth && label.clientHeight <= Math.ceil(parseFloat(getComputedStyle(label).lineHeight))))).toBe(true);

    for (const name of ["tokens", "requests", "performance"]) {
      const chart = page.locator(`.overview-chart.${name}`);
      const canvas = chart.locator(".overview-chart-canvas");
      const slots = chart.locator(".overview-chart-points > li");
      const tooltip = chart.getByRole("tooltip");
      await expect(slots).toHaveCount(24);
      await chart.scrollIntoViewIfNeeded();
      if (name === "performance") await expect(chart.locator(".overview-chart-summary")).toHaveText("40 ток/с");
      const active = () => slots.evaluateAll((items) => items.flatMap((item, index) =>
        getComputedStyle(item, "::before").borderInlineStartWidth === "1px" ? [index] : []));
      const { width: plotWidth, height: plotHeight } = (await canvas.boundingBox())!;
      const hover = (index: number, y: number) =>
        canvas.hover({ position: { x: plotWidth * (index + 0.5) / 24, y: plotHeight * y } });
      await hover(11, 0.75);
      expect(await active()).toEqual([11]);
      await expect(tooltip).toContainText("—");

      for (const index of edgeSlots) {
        // Away from every token dot, including the cache rate at 50%.
        await hover(index, 0.25);
        expect(await active()).toEqual([index]);
        await expect(tooltip).toBeVisible();
        if (name === "tokens") {
          await expect(tooltip.locator("dt")).toHaveText(["Вход", "Выход", "Создание кэша", "Чтение кэша", "Попадания в кэш"]);
          await expect(tooltip.locator("dd")).toHaveText([`${800 + index}`, "160", "200", "400", "50%"]);
        } else if (name === "requests") {
          await expect(tooltip.locator("strong")).toHaveText(`${index + 1}`);
        } else {
          await expect(tooltip.locator("dt")).toHaveText(["Средняя скорость", "Скорость вывода"]);
          await expect(tooltip.locator("dd")).toHaveText(["40 ток/с", "60 ток/с"]);
        }
        const bounds = (await tooltip.boundingBox())!;
        const plot = (await canvas.boundingBox())!;
        const limit = plot.width < 170 ? (await chart.locator(".overview-chart-body").boundingBox())! : plot;
        const slot = (await slots.nth(index).boundingBox())!;
        const arrow = await tooltip.evaluate((item) =>
          parseFloat(getComputedStyle(item).borderLeftWidth) + parseFloat(getComputedStyle(item, "::before").left));
        expect(bounds.x).toBeGreaterThanOrEqual(limit.x - 1);
        expect(bounds.x + bounds.width).toBeLessThanOrEqual(limit.x + limit.width + 1);
        if (name === "tokens") expect(await tooltip.locator("dt").evaluateAll(labels =>
          labels.every(label => label.clientHeight <= parseFloat(getComputedStyle(label).lineHeight)))).toBe(true);
        expect(Math.abs(bounds.x + arrow - (slot.x + slot.width / 2))).toBeLessThan(5);
      }
      const lastTooltip = await tooltip.innerText();
      await hover(23, 0.9);
      expect(await active()).toEqual([23]);
      await expect(tooltip).toHaveText(lastTooltip, { useInnerText: true });
      await expect(tooltip).toBeInViewport({ ratio: 0.99 });
      if (name === "performance") {
        await chart.screenshot({ path: testInfo.outputPath("performance-hover.png") });
      }
      if (name === "tokens") {
        await page.screenshot({ path: testInfo.outputPath("overview-hover.png") });
        await canvas.evaluate(node => {
          const scroll = node.closest(".relay-content")!;
          const header = scroll.querySelector(".relay-page-header")!;
          scroll.scrollTop += node.getBoundingClientRect().top - header.getBoundingClientRect().bottom - 8;
        });
        const scrolled = (await canvas.boundingBox())!;
        await page.mouse.move(scrolled.x + plotWidth * 23.5 / 24, scrolled.y + plotHeight * .25);
        await expect(tooltip).toHaveAttribute("data-placement", "bottom");
        await expect(tooltip).toBeInViewport({ ratio: 0.99 });
      }

      await page.mouse.move(0, 0);
      expect(await active()).toEqual([]);
      await expect(tooltip).toHaveCount(0);
      if (name === "performance") await chart.screenshot({ path: testInfo.outputPath("performance.png") });

      await canvas.focus();
      await page.keyboard.press("Home");
      expect(await active()).toEqual([0]);
      await page.keyboard.press("ArrowRight");
      expect(await active()).toEqual([1]);
      await page.keyboard.press("End");
      expect(await active()).toEqual([23]);
      await expect(tooltip).toBeVisible();
      await page.keyboard.press("Escape");
      expect(await active()).toEqual([]);
      await expect(tooltip).toHaveCount(0);
    }
  });
}
