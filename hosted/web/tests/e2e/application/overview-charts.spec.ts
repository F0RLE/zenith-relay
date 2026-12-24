import { expect, test } from "@playwright/test";
import { checkOverviewCharts, trackOverviewRefresh } from "@shared/test-fixtures/overviewPalette";
import { ownerOverviewFixture } from "../../fixtures/ownerReports";
import { hold } from "../support/hold";
import { envelope, report } from "../support/usage";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => {
  await workspace(page);
  // Compare both roles on identical activity, using the customer API's numeric counters.
  let hours: 24 | 168 | 720 = 24;
  await page.route("**/api/hosted/v1/usage/reports", route => {
    hours = route.request().postDataJSON().hours;
    return route.fulfill({ json: envelope({ report_id: report, reuse_for_ms: 0 }) });
  });
  await page.route("**/api/hosted/v1/usage/reports/" + report, route => {
    const { finance: _private, ...data } = ownerOverviewFixture({ hours });
    const counters = (m: typeof data.totals) => ({
      ...m, requests: Number(m.requests), token_samples: Number(m.token_samples),
      partial_tokens: Number(m.partial_tokens), unsettled: Number(m.unsettled),
    });
    return route.fulfill({ json: envelope({
      ...data, report_id: report, to_ms: data.as_of_ms, coverage: "complete", bucket: null, key_id: null,
      execution: null, keys: [], totals: counters(data.totals), buckets: data.buckets.map(counters),
    }) });
  });
  await page.goto("/app/overview");
  await expect(page.locator(".tokens .overview-chart-canvas")).toBeVisible();
});

test("overview plots and legend use the shared palette", async ({ page, colorScheme }) => {
  const theme = colorScheme === "dark" ? "dark" : "light";
  await checkOverviewCharts(page, theme, expect);
});

test("both roles use the compact overview", async ({ page }) => {
  const overview = page.getByRole("region", { name: "Обзор", exact: true });
  async function checkOverview(owner = false) {
    await expect(overview.getByRole("heading", { level: 1 })).toHaveCount(1);
    const charts = overview.locator(".overview-chart-stack > .overview-chart");
    await expect(charts.getByRole("heading", { level: 2 }))
      .toHaveText(["Использование токенов", "Производительность", "Запросы", owner ? "Прибыль" : "Списано за API"]);
    await expect(charts.locator(".overview-chart-total")).toHaveText([
      /^94,3\sтыс\.\s*Попадания в кэш: 31,9\s*%$/, "64,8 ток/с", "28", owner ? "+$0,020773" : "$0,041544",
    ]);
    await expect(overview.getByRole("button", { name: "С учётом ожидания", exact: true })).toHaveAttribute("aria-pressed", "true");
    return overview.locator(".overview-heading").evaluate(el => {
      const rect = el.getBoundingClientRect();
      const title = el.querySelector("h1")!;
      return { titleTop: title.getBoundingClientRect().top - rect.top, height: rect.height,
        color: getComputedStyle(title).color, divider: getComputedStyle(el).borderBlockEndWidth };
    });
  }
  const customer = await checkOverview();
  await page.goto("/admin/overview");
  const owner = await checkOverview(true);
  // On phones the owner's server switcher shares the title row; the model needs its own row.
  const phone = page.viewportSize()!.width < 640;
  expect(owner).toEqual({ ...customer, height: customer.height + (phone ? 52 : 0) });
  expect(customer.divider).toBe("1px");
});

test("an owner chart interval opens Usage without replacing the workspace", async ({ page }) => {
  await page.goto("/admin/overview");
  const sidebar = await page.locator("#hosted-sidebar").elementHandle();
  const plot = page.getByRole("link", { name: "Запросы: график по времени", exact: true });
  await plot.scrollIntoViewIfNeeded();
  await plot.focus();
  await plot.press("End");
  const bucket = plot.locator('.overview-chart-points li[data-active="true"]');
  await expect(bucket.locator(".overview-chart-bar")).toHaveCount(1);
  await plot.press("Enter");
  await expect(page).toHaveURL(/\/admin\/usage\?from_ms=\d+&to_ms=\d+$/);
  await expect(page.getByRole("heading", { name: "Использование", level: 1, exact: true })).toBeVisible();
  expect(await sidebar?.evaluate(element => element === document.getElementById("hosted-sidebar"))).toBe(true);
  await sidebar?.dispose();
  await page.goBack();
  await expect(plot).toBeVisible();
});

test("owner period changes preserve chart geometry and hidden series, not stale totals", async ({ page }) => {
  await page.goto("/admin/overview");
  const charts = await trackOverviewRefresh(page, expect);
  const pending = hold();
  await page.route("**/admin/overview/usage?hours=168", async route => {
    await pending.wait;
    await route.fallback();
  });
  try {
    await page.getByRole("button", { name: "7 дней", exact: true }).click();
    await charts.pending();
  } finally {
    pending.release();
  }
  await expect(page.locator(".requests .overview-chart-points li")).toHaveCount(7);
  await charts.ready();
});

test("the wait-time hint explains the measured interval in both overviews", async ({ page }) => {
  const chart = page.getByRole("article", { name: "Производительность", exact: true });
  const toggle = chart.getByRole("button", { name: "С учётом ожидания", exact: true });
  const tooltip = page.getByRole("tooltip");
  const description = /от начала выполнения запроса в Relay до получения полного ответа от провайдера, включая ожидание\. Время доставки до вашего приложения не учитывается\./i;

  await page.evaluate(() => document.fonts.ready);
  await toggle.scrollIntoViewIfNeeded();
  await page.mouse.move(0, 0);
  await toggle.hover();
  await expect(tooltip).toHaveText(description);

  await page.goto("/admin/overview");
  await expect(toggle).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  await toggle.evaluate(element => element.scrollIntoView({ block: "center", behavior: "instant" }));
  await chart.getByRole("button", { name: "Скорость генерации", exact: true }).focus();
  await page.keyboard.press("Tab");
  await expect(toggle).toBeFocused();
  await expect(tooltip).toHaveText(description);
  await expect(toggle).toHaveAccessibleDescription(description);
  const bounds = (await tooltip.boundingBox())!;
  expect(bounds.x).toBeGreaterThanOrEqual(0);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(page.viewportSize()!.width);
});

for (const [locale, label] of [["en", "All time"], ["zh-CN", "全部时间"]] as const) {
  test(`admin all-time controls fit in ${locale}`, async ({ page }) => {
    await page.addInitScript(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.goto("/admin/overview");
    const period = page.locator(".overview-period .relay-tabs");
    await expect(period.getByRole("button")).toHaveCount(4);
    await period.getByRole("button", { name: label, exact: true }).click();
    await expect(period.getByRole("button", { name: label, exact: true })).toHaveAttribute("aria-pressed", "true");
    expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    const periodBounds = await period.boundingBox();
    expect(await period.evaluate(element => element.scrollHeight <= element.clientHeight)).toBe(true);
    for (const button of await period.getByRole("button").all()) {
      const bounds = await button.boundingBox();
      expect(bounds!.x).toBeGreaterThanOrEqual(0);
      expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(page.viewportSize()!.width + 1);
      expect(bounds!.y).toBeGreaterThanOrEqual(periodBounds!.y - 1);
      expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(periodBounds!.y + periodBounds!.height + 1);
      expect(await button.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    }
  });
}

test("charts show compact times and exact metrics in one interval tooltip", async ({ page }) => {
  const tokens = page.locator(".tokens.overview-chart");
  const total = tokens.locator(".overview-chart-total");
  await expect(total.locator(":scope > *")).toHaveText(["94,3 тыс.", /^Попадания в кэш: 31,9\s*%$/]);
  await total.locator(".overview-chart-summary").focus();
  await expect(page.getByRole("tooltip")).toHaveText(/24 из 28 запросов с данными · Частично: 2$/);
  await page.keyboard.press("Escape");
  await expect(tokens.locator(".overview-chart-y-axis span")).toHaveText(["20 тыс.", "10 тыс.", "0"]);
  await expect(page.locator(".overview-chart-rate-axis")).toHaveCount(1);
  await expect(page.locator(".overview-chart-y-axis-right")).toHaveCount(0);
  for (const tone of ["cost", "requests", "performance"]) await expect(page.locator(`.${tone}.overview-chart .overview-chart-y-axis`)).toHaveCount(1);
  const plot = tokens.locator(".overview-chart-canvas");
  await plot.focus();
  const tooltip = tokens.getByRole("tooltip");
  await expect(tooltip).toBeVisible();
  const heading = tooltip.locator(".hosted-tooltip-heading");
  await expect(heading).toHaveText("13:32–14:32");
  await expect(tooltip.locator(".sr-only")).toHaveText("20 окт. 2026 г., 13:32:00,000 – 14:32:00,000 UTC");
  await expect(tooltip).not.toContainText("Неполный интервал");
  await expect(tooltip.locator("dt")).toHaveText(["Вход", "Выход", "Создание кэша", "Чтение кэша", "Попадания в кэш"]);
  await expect(tooltip.locator(".is-cache-write")).toHaveCSS("border-block-start-width", "1px");
  await expect(tooltip.locator(".is-cache-read")).toHaveCSS("border-block-start-width", "0px");
  await expect(tooltip.locator(".is-cache-rate")).toHaveCSS("border-block-start-width", "0px");
  const input = Number(await tokens.locator(".overview-chart-dot.is-input").last().getAttribute("data-value"));
  await expect(tooltip.locator(".is-input dd")).toHaveText(input.toLocaleString("ru-RU", { maximumFractionDigits: 6 }));
  await plot.press("ArrowLeft");
  await expect(heading).toHaveText("12:32–13:32");
  await expect(tooltip).not.toContainText("Неполный интервал");
  await plot.press("Home");
  await expect(tooltip.locator("dd")).toHaveText(["—", "—", "—", "—", "—"]);
  await plot.press("Escape");
  await expect(tooltip).toHaveCount(0);
});

test("focusing a chart during scroll keeps the newly positioned tooltip open", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 740 });
  const chart = page.locator(".requests.overview-chart");
  const plot = chart.locator(".overview-chart-canvas");
  const tooltip = chart.getByRole("tooltip");
  await expect(plot).not.toBeInViewport();
  await plot.evaluate(async element => {
    const scrolled = new Promise(resolve => element.closest(".relay-content")!
      .addEventListener("scroll", resolve, { once: true }));
    element.scrollIntoView({ block: "center", behavior: "instant" });
    element.focus({ preventScroll: true });
    await scrolled;
  });
  await expect(plot).toBeFocused();
  await expect(tooltip).toBeVisible();
  await plot.press("End");
  await expect(chart.locator(".overview-chart-points li").last()).toHaveAttribute("data-active", "true");
  await expect(tooltip).toBeVisible();
});

test("the speed chart shows both series by default and lets users hide wait time", async ({ page }) => {
  const chart = page.getByRole("article", { name: "Производительность", exact: true });
  await expect(chart.locator(".overview-chart-total")).toHaveText(/^\d+(,\d+)? ток\/с$/);
  await expect(page.locator(".hosted-overview")).not.toContainText(/до первого токена/i);
  const toggle = chart.getByRole("button", { name: "С учётом ожидания", exact: true });
  await expect(toggle).toHaveText("С учётом ожидания");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(chart.locator("path.is-e2e-speed")).toHaveCount(1);
  const plot = chart.locator(".overview-chart-canvas");
  await plot.scrollIntoViewIfNeeded();
  await plot.focus();
  await plot.press("End");
  const tooltip = chart.getByRole("tooltip");
  await expect(tooltip.locator("dl > div")).toHaveCount(2);
  await expect(tooltip.locator(".is-e2e-speed dd")).toHaveText(/^\d+(,\d+)? ток\/с$/);
  await toggle.press("Space");
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await expect(chart.locator("path.is-e2e-speed")).toHaveCount(0);
  await toggle.press("Space");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(chart.locator("path.is-e2e-speed")).toHaveCount(1);
});

test("legend toggles only rendered series, preserves totals and restores empty selection", async ({ page }) => {
  const chart = page.locator(".tokens.overview-chart");
  const total = chart.locator(".overview-chart-summary");
  const legend = chart.getByRole("group", { name: "Показатели токенов" });
  const input = legend.getByRole("button", { name: "Вход", exact: true });
  await input.click();
  await expect(input).toHaveAttribute("aria-pressed", "false");
  await expect(chart.locator("path.is-input")).toHaveCount(0);
  await expect(total).toHaveText("94,3 тыс.");
  for (const label of ["Выход", "Создание кэша", "Чтение кэша", "Попадания в кэш"]) await legend.getByRole("button", { name: label, exact: true }).click();
  await expect(chart.locator(".overview-chart-empty")).toHaveText("Выберите показатель");
  await expect(chart.locator(".overview-chart-rate-axis")).toHaveCount(0);
  await input.click();
  await expect(chart.locator(".overview-chart-empty")).toHaveCount(0);
  await expect(chart.locator("path.is-input")).toHaveCount(1);
  await expect(total).toHaveText("94,3 тыс.");
});

test("customer legend keeps markers and labels inset in every interaction state", async ({ page }, testInfo) => {
    const chart = page.locator(".tokens.overview-chart");
    const legend = chart.getByRole("group", { name: "Показатели токенов" });
    const output = legend.getByRole("button", { name: "Выход", exact: true });
    await expect(output).toBeVisible();
    await page.evaluate(() => document.fonts.ready);

    async function expectInsetContent() {
      const items = await legend.getByRole("button").evaluateAll(buttons => buttons.map(button => {
        const bounds = button.getBoundingClientRect();
        const marker = button.querySelector("i")!.getBoundingClientRect();
        const label = [...button.childNodes].find(node => node.nodeType === Node.TEXT_NODE && node.textContent?.trim())!;
        const range = document.createRange();
        range.selectNode(label);
        const text = range.getBoundingClientRect();
        const group = button.parentElement!.getBoundingClientRect();
        return {
          label: button.textContent!.trim(),
          startInset: marker.left - bounds.left,
          endInset: bounds.right - text.right,
          lineCount: range.getClientRects().length,
          row: Math.round(bounds.top),
          fits: button.scrollWidth <= button.clientWidth && bounds.left >= group.left && bounds.right <= group.right + 1,
          height: bounds.height,
        };
      }));
      expect(items).toHaveLength(5);
      if (page.viewportSize()!.width <= 639) expect(new Set(items.map(item => item.row)).size).toBeLessThanOrEqual(3);
      for (const item of items) {
        expect(item.startInset, item.label).toBeCloseTo(8, 1);
        expect(item.endInset, item.label).toBeCloseTo(8, 1);
        expect(item.lineCount, item.label).toBe(1);
        expect(item.fits, item.label).toBe(true);
        expect(item.height, item.label).toBeGreaterThanOrEqual(page.viewportSize()!.width <= 639 ? 44 : 32);
      }
    }

    await expectInsetContent();
    await output.hover();
    await expect(output).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    await expectInsetContent();
    await page.screenshot({ path: testInfo.outputPath("customer-legend-hover.png") });
    await page.mouse.move(1, 1);
    await legend.getByRole("button", { name: "Вход", exact: true }).focus();
    await page.keyboard.press("Tab");
    await expect(output).toBeFocused();
    await expectInsetContent();
    await output.press("Space");
    await expect(output).toHaveAttribute("aria-pressed", "false");
    await expect(chart.locator("path.is-output")).toHaveCount(0);
    await expectInsetContent();
    await output.press("Space");
    await expect(output).toHaveAttribute("aria-pressed", "true");
    await expect(chart.locator("path.is-output")).toHaveCount(1);
});

test("all four charts label the actual rolling UTC range without overlapping", async ({ page }) => {
  for (const [period, count] of [["24 часа", 24], ["7 дней", 7], ["30 дней", 30]] as const) {
    await page.getByRole("button", { name: period, exact: true }).click();
    const charts = page.locator(".overview-chart");
    await expect(charts).toHaveCount(4);
    for (const chart of await charts.all()) {
      const scale = chart.locator(".overview-chart-time-axis");
      const ticks = scale.locator("time");
      await expect(ticks).toHaveCount(5);
      await expect(ticks.last()).toHaveText(/ UTC$/);
      const span = Date.parse((await ticks.last().getAttribute("datetime"))!) - Date.parse((await ticks.first().getAttribute("datetime"))!);
      expect(span).toBe((count === 24 ? 24 : count * 24) * 3_600_000);
      expect(await scale.evaluate(element => {
        const axis = element.getBoundingClientRect();
        const visible = Array.from(element.querySelectorAll("time")).filter(tick => getComputedStyle(tick).visibility === "visible");
        const labels = visible.map(tick => tick.getBoundingClientRect());
        const count = axis.width <= 180 ? 2 : axis.width <= 340 ? 3 : 5;
        return labels.length === count && labels.every((label, index) => label.left >= axis.left - 1
          && label.right <= axis.right + 1 && (!index || label.left >= labels[index - 1]!.right));
      })).toBe(true);
      await expect(chart.locator(".overview-chart-points > li")).toHaveCount(count);
      expect(await chart.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    }
    await expect(page.getByRole("table", { name: "Данные графиков", exact: true }).locator("tbody tr")).toHaveCount(count);
  }
});

test("month tooltip works across the plot, respects the viewport and has one keyboard stop", async ({ page }, testInfo) => {
  await page.getByRole("button", { name: "30 дней", exact: true }).click();
  const chart = page.locator(".tokens.overview-chart");
  const plot = chart.locator(".overview-chart-canvas");
  await expect(chart.locator(".overview-chart-points > li")).toHaveCount(30);
  await plot.hover({ position: { x: 2, y: 40 } });
  const tooltip = chart.getByRole("tooltip");
  const heading = tooltip.locator(".hosted-tooltip-heading");
  await expect(heading).toContainText("20 сент.");
  await plot.focus();
  await plot.press("End");
  await expect(heading).toContainText("20 окт.");
  const bounds = (await tooltip.boundingBox())!;
  expect(bounds.x).toBeGreaterThanOrEqual(0);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  expect(await tooltip.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await expect(chart.locator(".overview-chart-points [tabindex]")).toHaveCount(0);
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("overview-month-tooltip.png") });
});

test.describe("chart tooltip on touch", () => {
  test.use({ hasTouch: true });
  test("only a second tap on the same populated interval opens Usage and Back restores owner context", async ({ page }) => {
    await page.route("**/admin/overview/usage?hours=168&model=demo-claude", route =>
      route.fulfill({ json: envelope(ownerOverviewFixture({ hours: 168, model: "demo-claude" })) }));
    await page.goto("/admin/overview");
    const week = page.getByRole("button", { name: "7 дней", exact: true });
    const model = page.getByRole("combobox", { name: "Модель статистики" });
    await week.tap();
    await expect(page.locator(".requests .overview-chart-points li")).toHaveCount(7);
    await model.tap();
    await page.getByRole("option", { name: "demo-claude" }).tap();
    const input = page.locator(".tokens button.is-input");
    await input.tap();
    await expect(input).toHaveAttribute("aria-pressed", "false");
    const plot = page.locator(".requests .overview-chart-canvas");
    const pane = page.locator(".relay-content");
    await plot.evaluate(node => node.scrollIntoView({ block: "center", behavior: "instant" }));
    const top = await pane.evaluate(node => node.scrollTop);
    const bounds = (await plot.boundingBox())!;
    const tap = (i: number) => page.touchscreen.tap(bounds.x + bounds.width * (i + .5) / 7, bounds.y + 40);
    await tap(6);
    await expect(page.locator(".requests").getByRole("tooltip")).toBeVisible();
    await tap(0);
    await expect(plot.locator("li").first()).toHaveAttribute("data-active", "true");
    await tap(0);
    await expect(page).toHaveURL(/\/admin\/overview$/);
    await tap(6);
    await expect(plot.locator("li").last()).toHaveAttribute("data-active", "true");
    await expect(page).toHaveURL(/\/admin\/overview$/);
    await tap(6);
    await expect(page).toHaveURL(/\/admin\/usage\?from_ms=\d+&to_ms=\d+&model=demo-claude$/);
    await expect(page.locator(".usage-overview")).toBeVisible();
    await page.goBack();
    await expect(plot).toBeVisible();
    await expect(week).toHaveAttribute("aria-pressed", "true");
    await expect(model).toContainText("demo-claude");
    await expect(input).toHaveAttribute("aria-pressed", "false");
    await expect.poll(() => pane.evaluate(node => node.scrollTop)).toBe(top);
  });

  test("tap shows the selected interval, outside taps and scrolling dismiss it", async ({ page }) => {
    const viewport = page.viewportSize()!;
    await page.setViewportSize({ width: viewport.width, height: 680 });
    expect(await page.locator(".relay-content").evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(60);
    const chart = page.locator(".tokens.overview-chart");
    const plot = chart.locator(".overview-chart-canvas");
    const tooltip = chart.getByRole("tooltip");
    await plot.tap({ position: { x: 2, y: 40 } });
    await expect(tooltip).toBeVisible();
    await expect(chart.locator(".overview-chart-points li").first()).toHaveAttribute("data-active", "true");
    await chart.getByRole("heading").tap();
    await expect(tooltip).toHaveCount(0);
    await plot.tap({ position: { x: 2, y: 40 } });
    await expect(tooltip).toBeVisible();
    await page.locator(".relay-content").evaluate(element => element.scrollBy(0, 60));
    await expect(tooltip).toHaveCount(0);
  });
});
