import type { Page, expect as playwrightExpect } from "@playwright/test";

export async function trackOverviewRefresh(page: Page, expect: typeof playwrightExpect) {
  const stack = page.locator(".overview-chart-stack");
  const input = stack.locator(".tokens button.is-input");
  await input.click();
  await expect(input).toHaveAttribute("aria-pressed", "false");
  await page.evaluate(() => document.fonts.ready);
  // The optional Desktop weekly capacity panel is account-only, never part of a provider report.
  const cards = stack.locator(":scope > :is(.tokens, .performance, .requests, .cost, .profit)");
  const geometry = () => cards.evaluateAll(cards =>
    cards.map(card => {
      const { top, height } = card.getBoundingClientRect();
      return [top - card.parentElement!.getBoundingClientRect().top, height];
    }));
  const original = await geometry();
  expect(original).toHaveLength(4);
  return {
    async pending() {
      await expect(cards).toHaveCount(4);
      await expect(cards.locator(".overview-chart-summary")).toHaveCount(0);
      expect(await geometry()).toEqual(original);
    },
    async ready() {
      await expect(input).toHaveAttribute("aria-pressed", "false");
      await expect(stack.locator(".tokens .overview-chart-line.is-input")).toHaveCount(0);
      expect(await geometry()).toEqual(original);
    },
  };
}

export const overviewPalette = {
  input: { light: "rgb(48, 111, 198)", dark: "rgb(99, 159, 235)" },
  output: { light: "rgb(14, 126, 102)", dark: "rgb(56, 191, 156)" },
  "cache-write": { light: "rgb(152, 105, 25)", dark: "rgb(212, 162, 60)" },
  "cache-read": { light: "rgb(19, 125, 150)", dark: "rgb(40, 173, 198)" },
  "cache-rate": { light: "rgb(118, 80, 177)", dark: "rgb(170, 131, 217)" },
  speed: { light: "rgb(145, 96, 19)", dark: "rgb(226, 170, 82)" },
  "e2e-speed": { light: "rgb(118, 80, 177)", dark: "rgb(170, 131, 217)" },
  cost: { light: "rgb(173, 79, 130)", dark: "rgb(208, 113, 164)" },
  requests: { light: "rgb(36, 109, 168)", dark: "rgb(103, 183, 238)" },
};

export async function checkOverviewCharts(page: Page, theme: "light" | "dark", expect: typeof playwrightExpect) {
  const stack = page.locator(".overview-chart-stack");
  const charts = stack.locator(":scope > .overview-chart");
  await expect(charts.first()).toHaveCSS("border-radius", "12px");
  await expect(stack).toHaveCSS("row-gap", "12px");
  await expect(page.locator(".overview-period .relay-tabs button.active")).toHaveCSS("border-radius", "8px");
  const compact = (await stack.boundingBox())!.width < 540;
  const title = charts.first().locator(".overview-chart-title");
  await expect(title).toHaveCSS("font-size", compact ? "13px" : "14px");
  await expect(title).toHaveCSS("font-weight", "550");
  if (compact) await expect(title.locator("svg")).toBeHidden();
  else await expect(title.locator("svg")).toHaveCSS("width", "16px");
  await expect(charts.nth(0)).toHaveClass(/\btokens\b/);
  await expect(charts.nth(1)).toHaveClass(/\bperformance\b/);
  await expect(charts.nth(2)).toHaveClass(/\brequests\b/);
  await expect(charts.nth(3)).toHaveClass(/\bcost\b/);
  for (const tone of ["input", "output", "cache-write", "cache-read", "cache-rate", "speed", "e2e-speed"] as const) {
    const color = overviewPalette[tone][theme];
    await expect(stack.locator(`.overview-chart-line.is-${tone}`)).toHaveCSS("stroke", color);
    await expect(stack.locator(`.overview-chart-legend .is-${tone} i`)).toHaveCSS("border-top-color", color);
    await expect(stack.locator(`.overview-chart-dot.is-${tone}`).last()).toHaveCSS("border-top-color", color);
  }
  const rate = stack.locator(".overview-chart-legend .is-cache-rate");
  await expect(rate).toHaveCSS("border-radius", "6px");
  await expect(rate.locator("i")).toHaveCSS("border-top-style", "dashed");
  await expect(stack.locator(".overview-chart-rate-axis")).toHaveCount(1);
  await rate.press("Space");
  await expect(stack.locator(".overview-chart-rate-axis")).toHaveCount(0);
  await rate.press("Space");
  await expect(stack.locator(".overview-chart-rate-axis")).toHaveCount(1);
  for (const tone of ["cost", "requests"] as const) {
    const chart = stack.locator(`.overview-chart.${tone}`);
    const plot = chart.locator(".overview-chart-canvas");
    await plot.scrollIntoViewIfNeeded();
    await plot.press("End");
    const bar = chart.locator("[data-active] > .overview-chart-bar");
    await expect(bar).toHaveCSS("background-color", overviewPalette[tone][theme]);
    await expect(bar).toHaveCSS("border-radius", "3px 3px 0px 0px");
    await expect(chart.getByRole("tooltip")).toBeVisible();
    await expect(chart.getByRole("tooltip")).toHaveCSS("border-radius", "6px");
    await plot.press("Escape");
    await expect(chart.getByRole("tooltip")).toHaveCount(0);
  }
}
