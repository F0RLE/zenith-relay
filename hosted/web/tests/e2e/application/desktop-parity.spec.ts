import { expect, test } from "@playwright/test";
import { phoneFilters } from "../support/usage-filters";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => {
  await workspace(page);
  await page.goto("/app/overview");
  await expect(page.locator(".overview-chart-stack")).toBeVisible();
});

test("overview charts follow the command header without a counter strip or utility overlap", async ({ page }, testInfo) => {
  const header = page.locator(".overview-heading");
  const title = header.locator(".overview-title");
  const width = page.viewportSize()!.width;
  const wide = width >= 1024;
  const currentLabel = page.locator('.relay-sidebar [aria-current="page"] > span');
  await expect(header.getByRole("heading", { name: "Обзор", level: 1, exact: true })).toHaveCount(1);
  await expect(title).toHaveCSS("clip-path", wide ? "inset(50%)" : "none");
  if (wide) await expect(currentLabel).toBeVisible();
  else await expect(currentLabel).toBeHidden();
  await expect(page.locator(".overview-heading").getByRole("combobox", { name: "Модель статистики" })).toBeVisible();
  await expect(page.locator(".overview-heading").getByRole("group", { name: "Период статистики" })).toBeVisible();
  await expect(page.locator(".overview-analytics-header, .overview-metrics, [aria-label='Сводка запросов']")).toHaveCount(0);
  await expect(page.locator(".overview-heading + .overview-chart-stack")).toHaveCount(1);
  const checkHeader = async () => {
    const layout = await page.locator(".hosted-overview").evaluate(element => {
      const tools = document.querySelector(".hosted-tools")!.getBoundingClientRect();
      const header = element.querySelector(".overview-heading")!.getBoundingClientRect();
      const charts = element.querySelector(".overview-chart-stack")!.getBoundingClientRect();
      const parts = Array.from(element.querySelectorAll(".overview-filters > .option-menu, .overview-period"));
      const title = element.querySelector(".overview-title")!;
      if (getComputedStyle(title).clipPath === "none") parts.unshift(title);
      const bounds = parts.map(part => part.getBoundingClientRect());
      const apart = (a: DOMRect, b: DOMRect) => a.bottom <= b.top + 1 || a.top >= b.bottom - 1 || a.right <= b.left + 1 || a.left >= b.right - 1;
      return {
        noOverlap: bounds.every((part, i) => apart(part, tools) && bounds.slice(i + 1).every(next => apart(part, next))),
        within: bounds.every(part => part.left >= header.left && part.right <= header.right + 1),
        onOneRow: bounds.every(part => Math.abs(part.top + part.height / 2 - (bounds[0]!.top + bounds[0]!.height / 2)) <= 2),
        gap: charts.top - header.bottom,
        chartTop: charts.top,
        overflow: element.scrollWidth > element.clientWidth,
      };
    });
    expect(layout.noOverlap).toBe(true);
    expect(layout.within).toBe(true);
    if (wide) expect(layout.onOneRow).toBe(true);
    expect(layout.gap).toBeCloseTo(width < 640 ? 16 : 20, 0);
    expect(layout.chartTop).toBeLessThan(340);
    expect(layout.overflow).toBe(false);
  };
  await checkHeader();
  if (wide) {
    await page.getByRole("button", { name: "Свернуть меню", exact: true }).click();
    await expect(currentLabel).toBeHidden();
    await expect(title).toHaveCSS("clip-path", "none");
    await checkHeader();
    await page.screenshot({ path: testInfo.outputPath("overview-collapsed-sidebar.png"), animations: "disabled" });
    await page.getByRole("button", { name: "Развернуть меню", exact: true }).click();
    await expect(currentLabel).toBeVisible();
    await expect(title).toHaveCSS("clip-path", "inset(50%)");
  } else if (width < 640) {
    const menu = page.getByRole("button", { name: "Меню", exact: true });
    await menu.click();
    await expect(currentLabel).toBeVisible();
    await page.getByRole("button", { name: "Закрыть меню", exact: true }).click();
    await expect(currentLabel).toBeHidden();
    await expect(header.getByRole("heading", { name: "Обзор", level: 1, exact: true })).toBeVisible();
    await expect(title).toHaveCSS("clip-path", "none");
  }
  await page.screenshot({ path: testInfo.outputPath("overview-compact-header.png") });
});

test("charts use available desktop width without the old dashboard cap", async ({ page }, testInfo) => {
  test.skip(!testInfo.project.name.startsWith("desktop"), "Desktop layout width");
  await page.setViewportSize({ width: 2560, height: 1200 });
  const content = (await page.locator(".hosted-overview").boundingBox())!;
  expect(content.width).toBeGreaterThan(2000);
  expect(content.x).toBe(264);
  const charts = await page.locator(".overview-chart-stack > article").evaluateAll(items => items.map(item => item.getBoundingClientRect().width));
  expect(charts[0]).toBe(charts[3]);
  expect(charts[1]).toBe(charts[2]);
  expect(Math.abs(charts[0]! - charts[2]! * 2 - 12)).toBeLessThanOrEqual(1);
  await page.getByRole("button", { name: "7 дней", exact: true }).click();
  await expect(page.getByRole("table", { name: "Данные графиков", exact: true }).locator("tbody tr")).toHaveCount(7);
  await page.screenshot({ path: testInfo.outputPath("desktop-parity-wide.png") });
});

test("header theme remains interactive and persists without a settings page", async ({ page }) => {
  const root = page.locator(".hosted-app");
  const original = await root.getAttribute("data-theme");
  const next = original === "light" ? "dark" : "light";
  await page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ }).click();
  await expect(root).toHaveAttribute("data-theme", next);
  await page.reload();
  await expect(root).toHaveAttribute("data-theme", next);
  await expect(page.getByRole("button", { name: "Настройки", exact: true, includeHidden: true })).toHaveCount(0);
  await expect(page.locator(".language-switcher").getByRole("combobox")).toBeVisible();
});

test("responsive sidebar and focused chart tooltips stay within the browser", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  await expect(page.locator(".relay-sidebar")).toHaveCSS("width", "232px");
  await page.setViewportSize({ width: 768, height: 1000 });
  await expect(page.locator(".relay-sidebar")).toHaveCSS("width", "56px");
  await expect(page.locator(".sidebar-grip")).toHaveCount(0);
  await page.setViewportSize({ width: 1440, height: 1000 });
  await expect(page.locator(".relay-sidebar")).toHaveCSS("width", "232px");
  await page.setViewportSize({ width: 320, height: 740 });
  const plot = page.locator(".tokens .overview-chart-canvas");
  await page.keyboard.press("Tab");
  await plot.focus();
  const tooltip = page.locator(".tokens").getByRole("tooltip");
  await expect(tooltip).toBeVisible();
  const bounds = (await tooltip.boundingBox())!;
  expect(bounds.x).toBeGreaterThanOrEqual(0);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(320);
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await expect(page.locator(".tokens .overview-chart-x-axis")).toHaveCount(0);
  await expect(page.locator(".tokens .overview-chart-time-axis time").last()).toHaveText(/UTC$/);
});

test("usage title and filters stay clear of shell tools", async ({ page }, testInfo) => {
  await page.goto("/app/usage");
  await expect(page.locator(".usage-overview")).toBeVisible();
  const header = page.locator(".customer-page-heading");
  await expect(header.locator(".relay-page-navigation")).toHaveCount(0);
  const more = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  await expect(more).toBeVisible();
  const checkHeader = async () => {
    const layout = await header.evaluate(element => {
      const bounds = (selector: string) => document.querySelector(selector)!.getBoundingClientRect().toJSON();
      const controls = [...document.querySelectorAll(".usage-filters > :is(.option-menu, input), .usage-toolbar-actions > button, .usage-toolbar-search > :is(input, button)")]
        .map(control => control.getBoundingClientRect().toJSON());
      return { header: element.getBoundingClientRect().toJSON(),
        filters: bounds(".usage-filters"), controls, tools: bounds(".hosted-tools") };
    });
    expect(layout.filters.top).toBeGreaterThanOrEqual(layout.header.bottom - 1);
    expect(layout.controls).toHaveLength(phoneFilters(page) ? 5 : 8);
    expect(layout.controls.every(control => control.left >= layout.filters.left && control.right <= layout.filters.right + 1)).toBe(true);
    expect(layout.controls.every(control =>
      control.top >= layout.tools.bottom || control.right <= layout.tools.left)).toBe(true);
    expect(await header.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  };
  await checkHeader();
  if (page.viewportSize()!.width >= 1024) {
    await page.getByRole("button", { name: "Свернуть меню", exact: true }).click();
    await checkHeader();
  }
  await more.click();
  const filters = page.getByRole("group", { name: "Дополнительные фильтры", exact: true });
  await expect(filters.getByRole("combobox")).toHaveCount(phoneFilters(page) ? 6 : 3);
  await page.keyboard.press("Escape");
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await page.screenshot({ path: testInfo.outputPath("usage-header.png") });
});
