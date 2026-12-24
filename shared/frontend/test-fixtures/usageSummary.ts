import type { Locator, Page, expect as playwrightExpect } from "@playwright/test";

/** Count work in the existing request cells, including renders that would
 * reconcile to identical DOM text. Both tables use one short date per row. */
export async function trackDateFormatting(page: Page) {
  await page.addInitScript(() => {
    const counts = { all: 0, short: 0 };
    Object.assign(window, { __REQUEST_DATE_FORMATS__: counts });
    const descriptor = Object.getOwnPropertyDescriptor(Intl.DateTimeFormat.prototype, "format")!;
    Object.defineProperty(Intl.DateTimeFormat.prototype, "format", {
      ...descriptor,
      get(this: Intl.DateTimeFormat) {
        const format = descriptor.get!.call(this) as Intl.DateTimeFormat["format"];
        return (value?: Date | number) => {
          counts.all++;
          if (this.resolvedOptions().dateStyle === "short") counts.short++;
          return format(value);
        };
      },
    });
  });
}

export const dateFormats = (page: Page, kind: "all" | "short" = "all") => page.evaluate(key =>
  (window as unknown as { __REQUEST_DATE_FORMATS__: Record<typeof key, number> }).__REQUEST_DATE_FORMATS__[key], kind);

export async function checkUsageSummary(panel: Locator, expect: typeof playwrightExpect) {
  await expect(panel).toHaveCSS("border-radius", "12px");
  await panel.page().evaluate(() => document.fonts.ready);
  const totals = panel.locator(".usage-metrics > .usage-metric");
  await expect(totals).toHaveCount(4);
  const columns = await panel.evaluate(node => node.clientWidth < 560 ? 2 : 4);
  expect(await totals.evaluateAll(cells => new Set(cells.map(cell => cell.getBoundingClientRect().top)).size)).toBe(4 / columns);
  expect(await panel.locator(".usage-metric").evaluateAll(cells => cells.every(cell =>
    getComputedStyle(cell).borderTopLeftRadius === "0px" && cell.scrollWidth <= cell.clientWidth + 1))).toBe(true);
  const speeds = panel.locator(".usage-secondary-metrics > .usage-metric");
  await expect(speeds).toHaveCount(2);
  const [first, second] = await speeds.evaluateAll(cells => cells.map(cell => ({
    width: cell.getBoundingClientRect().width, valueTop: cell.querySelector("strong")!.getBoundingClientRect().top,
  })));
  expect(Math.abs(first!.width - second!.width)).toBeLessThan(1);
  expect(first!.valueTop).toBe(second!.valueTop);
}

export async function checkMetricWheelDismissal(metric: Locator, expect: typeof playwrightExpect) {
  const page = metric.page();
  const hint = page.getByRole("tooltip");
  await metric.hover();
  await expect(hint).toHaveCSS("opacity", "1");
  await page.mouse.wheel(0, 200);
  await expect(hint).toHaveCount(0);
}
