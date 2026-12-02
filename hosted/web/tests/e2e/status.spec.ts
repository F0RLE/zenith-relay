import { expect, test, type Page } from "@playwright/test";
import { sampleStatusModels } from "../../src/preview/modelStatus";
import { previewSnapshot } from "../../src/preview/snapshot";

const companyMenu = (page: Page) => page.getByRole("combobox", { name: "Компания моделей" });
async function chooseCompany(page: Page, name: string) {
  await companyMenu(page).click();
  await page.getByRole("option", { name, exact: true }).click();
}

test("preview status routes show sample monitoring for the catalog", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  for (const path of ["/app/status", "/preview.html?page=status"]) {
    await page.goto(path);
    const status = page.locator(".status-page");
    await expect(status.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
    await chooseCompany(page, "Все компании");
    await expect(status.locator(".model-status-summary dd")).toHaveCount(4);
    await expect(status.locator(".model-status-monitor, .model-status-state")).toHaveCount(0);
    await expect(status).not.toContainText("Ожидаем данные мониторинга");
    for (const metric of await status.locator(".model-status-summary > div").all()) await expect(metric).toHaveCSS("text-align", "center");
    const metricPositions = await status.locator(".model-status-summary > div").evaluateAll(elements => elements.map(element => ({ row: element.getBoundingClientRect().top, value: element.querySelector("dd")!.getBoundingClientRect().top })));
    const width = (await status.boundingBox())!.width;
    expect(new Set(metricPositions.map(metric => metric.row)).size).toBe(width <= 420 ? 2 : 1);
    for (const left of metricPositions) for (const right of metricPositions) if (Math.abs(left.row - right.row) < 1) expect(Math.abs(left.value - right.value)).toBeLessThanOrEqual(1);
    for (const metric of await status.locator(".model-status-summary dd").all()) await expect(metric).toContainText(/\d/);
    const catalog = path === "/app/status" ? sampleStatusModels : previewSnapshot.models;
    await expect(status.locator(".model-status-row")).toHaveCount(catalog.length);
    await expect(status.locator(".model-status-row th")).toHaveText(catalog.map(model => model.name));
    if (path.startsWith("/preview.html")) {
      const gemini = status.locator(".model-status-row").filter({ has: page.getByText("Gemini", { exact: true }) });
      await expect(gemini.locator('[data-metric="availability"] > span:not(.model-status-cell-label)')).toHaveText(/^99,64\s*%$/);
    }
    await expect(status.locator('.model-status-summary dd small:not(.sr-only), [data-metric="availability"] small:not(.sr-only)')).toHaveCount(0);
    const firstRow = status.locator(".model-status-row").first();
    await expect(firstRow.locator("th")).toHaveCSS("text-align", "start");
    const table = status.locator(".model-status-table");
    const desktopTable = await table.evaluate(element => getComputedStyle(element).display === "table");
    await expect(firstRow.locator('[data-metric="cache"]')).toHaveCSS("text-align", desktopTable ? "end" : "center");
    if (desktopTable) {
      await expect(table.locator("thead th").first()).toHaveCSS("text-align", "start");
      await expect(table.locator("thead th").last()).toHaveCSS("text-align", "end");
      const [name, history, availability, , requests] = await firstRow.locator(":scope > *").evaluateAll(cells =>
        cells.map(cell => cell.getBoundingClientRect().width));
      expect(history! / (await table.boundingBox())!.width).toBeGreaterThan(0.40);
      expect(history!).toBeGreaterThan(name!);
      expect(requests!).toBeGreaterThan(availability!);
    }
    for (const state of ["operational", "degraded", "unavailable", "unknown"])
      await expect(status.locator(`.model-status-history > [data-state='${state}']`).first()).toBeVisible();
    await expect(status.locator(".model-status-history").first().locator(":scope > span")).toHaveCount(48);
    await expect(status).not.toContainText(/Primary API|Backup API|Настройки маршрутизации|Источники/);
    await expect(page.locator(".sidebar-main-nav button[aria-current='page']")).toHaveAttribute("aria-label", "Статус");
    await expect(page.locator(".hosted-empty:visible")).toHaveCount(0);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  }
  expect(errors).toEqual([]);
});

test("company menu scopes the totals and history without resetting the period", async ({ page }, testInfo) => {
  await page.goto("/app/status");
  const companies = companyMenu(page);
  const rows = page.locator(".model-status-row");
  const totals = page.locator(".model-status-summary dd > span:not(.sr-only)");
  const search = page.getByRole("searchbox", { name: "Поиск моделей" });
  await expect(companies).toContainText("OpenAI");
  const expected = sampleStatusModels.filter(model => model.publisher === "OpenAI").map(model => model.name);
  expect(expected.length).toBeGreaterThan(1);
  await expect(rows.locator("th")).toHaveText(expected);
  await expect(totals).toHaveCount(3);
  const openAIRequests = await totals.nth(1).innerText();
  const requestsByModel = await rows.locator('[data-metric="requests"] > span:not(.sr-only, .model-status-cell-label)').allInnerTexts();
  expect(Number(openAIRequests.replace(/\s/g, ""))).toBe(requestsByModel.reduce((sum, count) => sum + Number(count.replace(/\s/g, "")), 0));
  await expect(rows.first().locator('[data-metric="cache"]')).toContainText(/\d+,\d{2}\s*%/);
  const latency = page.locator(".model-status-summary").getByRole("button", { name: "Задержка", exact: true });
  await latency.focus();
  await expect(page.getByRole("tooltip")).toHaveText("Среднее время выполнения запроса.");
  await page.keyboard.press("Escape");
  await search.fill(expected[0]!);
  await expect(rows.first().locator("th")).toHaveText(expected[0]!);
  await expect(totals.nth(1)).toHaveText(openAIRequests);
  await search.clear();
  await page.getByRole("button", { name: "7 дней", exact: true }).click();
  await expect(companies).toContainText("OpenAI");
  await expect(rows.first().locator(".model-status-history > span")).toHaveCount(28);
  await expect(totals.nth(1)).not.toHaveText(openAIRequests);
  const weeklyOpenAIRequests = await totals.nth(1).innerText();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("status-company.png") });
  await companies.click();
  const choices = page.getByRole("listbox", { name: "Компания моделей" });
  await expect(choices.getByRole("option")).toHaveText(["OpenAI", "Anthropic", "Google", "xAI", "Все компании"]);
  await expect(choices.getByRole("option", { name: "OpenAI", exact: true })).toHaveAttribute("aria-selected", "true");
  const menu = (await choices.boundingBox())!;
  const viewport = page.viewportSize()!;
  expect(menu.x).toBeGreaterThanOrEqual(7);
  expect(menu.y).toBeGreaterThanOrEqual(7);
  expect(menu.x + menu.width).toBeLessThanOrEqual(viewport.width - 7);
  expect(menu.y + menu.height).toBeLessThanOrEqual(viewport.height - 7);
  await page.screenshot({ path: testInfo.outputPath("status-company-menu.png") });
  await choices.getByRole("option", { name: "Anthropic", exact: true }).click();
  await expect(companies).toContainText("Anthropic");
  await expect(rows.locator("th")).toHaveText(sampleStatusModels.filter(model => model.publisher === "Anthropic").map(model => model.name));
  await expect(companies).toBeFocused();
  await companies.press("End");
  await companies.press("Enter");
  await expect(companies).toContainText("Все компании");
  await expect(choices).toHaveCount(0);
  await expect(rows).toHaveCount(sampleStatusModels.length);
  expect(Number((await totals.nth(1).innerText()).replace(/\s/g, ""))).toBeGreaterThan(Number(weeklyOpenAIRequests.replace(/\s/g, "")));
  await chooseCompany(page, "xAI");
  await expect(companies).toContainText("xAI");
});

for (const locale of ["en", "ru", "zh-CN"] as const) {
  test(`status periods and legend stay compact in ${locale}`, async ({ page }, testInfo) => {
    await page.addInitScript(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.goto("/app/status");
    const headingBar = page.locator(".status-heading");
    const period = headingBar.locator(".model-status-period");
    await expect(period).toHaveClass("relay-tabs model-status-period");
    await expect(period.getByRole("button")).toHaveCount(2);
    await expect(period.getByRole("button").first()).toHaveClass("active");
    await expect(period.getByRole("button").first()).toHaveAttribute("aria-pressed", "true");
    await expect(page.locator(".model-status-controls")).toHaveCount(0);
    await page.evaluate(() => document.fonts.ready);
    const titleBox = (await headingBar.getByRole("heading", { level: 1 }).boundingBox())!;
    const periodBox = (await period.boundingBox())!;
    const toolsBox = (await page.locator(".hosted-tools:visible").boundingBox())!;
    const headingSpace = await headingBar.evaluate(element => {
      const style = getComputedStyle(element);
      return { width: element.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight), gap: parseFloat(style.columnGap) };
    });
    if (headingSpace.width >= titleBox.width + periodBox.width + headingSpace.gap) {
      expect(Math.abs(periodBox.x - titleBox.x - titleBox.width - headingSpace.gap)).toBeLessThan(1);
      expect(Math.abs(titleBox.y + titleBox.height / 2 - periodBox.y - periodBox.height / 2)).toBeLessThan(1);
    } else {
      expect(periodBox.y).toBeGreaterThanOrEqual(titleBox.y + titleBox.height);
    }
    await expect(headingBar.getByRole("combobox")).toHaveCount(0);
    for (const box of [titleBox, periodBox]) {
      expect(box.x + box.width <= toolsBox.x || box.x >= toolsBox.x + toolsBox.width
        || box.y + box.height <= toolsBox.y || box.y >= toolsBox.y + toolsBox.height).toBe(true);
    }
    const toolbar = page.locator(".model-status-toolbar");
    await expect(toolbar.getByRole("combobox")).toHaveText("OpenAI");
    await expect(toolbar.locator(".model-status-scope > :not(.sr-only)")).toHaveText(["OpenAI"]);
    const legend = toolbar.locator(".model-status-legend");
    await expect(legend).toBeVisible();
    await expect(legend).toHaveCSS("font-size", "12px");
    await expect(legend.locator("li")).toHaveCount(4);
    await expect(page.locator(".model-status-models > .model-status-legend")).toHaveCount(0);
    await page.evaluate(() => document.fonts.ready);
    await toolbar.scrollIntoViewIfNeeded();
    const legendOffset = await legend.evaluate(element => {
      const { left, right } = element.getBoundingClientRect();
      const items = Array.from(element.children, item => item.getBoundingClientRect());
      const firstEdge = Math.min(...items.map(item => item.left));
      const lastEdge = Math.max(...items.map(item => item.right));
      return (firstEdge + lastEdge - left - right) / 2;
    });
    expect(Math.abs(legendOffset)).toBeLessThan(1);
    const layout = await toolbar.evaluate(element => ({
      width: element.getBoundingClientRect().width,
      fits: element.scrollWidth <= element.clientWidth,
      items: Array.from(element.children).map(child => {
        const bounds = child.getBoundingClientRect();
        return { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height, fits: child.scrollWidth <= child.clientWidth + 1 };
      }),
    }));
    expect(layout.fits).toBe(true);
    expect(layout.items).toHaveLength(3);
    for (const item of layout.items) expect(item.fits).toBe(true);
    const [heading, states, search] = layout.items;
    if (layout.width > 820) {
      expect(heading!.x + heading!.width).toBeLessThanOrEqual(states!.x);
      expect(states!.x + states!.width).toBeLessThanOrEqual(search!.x);
      expect(Math.abs(heading!.y + heading!.height / 2 - search!.y - search!.height / 2)).toBeLessThan(1);
      expect(Math.abs(states!.y + states!.height / 2 - search!.y - search!.height / 2)).toBeLessThan(1);
    } else if (layout.width >= 272) {
      expect(heading!.x + heading!.width).toBeLessThanOrEqual(search!.x);
      expect(Math.abs(heading!.y + heading!.height / 2 - search!.y - search!.height / 2)).toBeLessThan(1);
      expect(states!.y).toBeGreaterThanOrEqual(Math.max(heading!.y + heading!.height, search!.y + search!.height));
    } else {
      expect(heading!.y + heading!.height).toBeLessThanOrEqual(search!.y);
      expect(search!.y + search!.height).toBeLessThanOrEqual(states!.y);
    }
    if (layout.width <= 560) {
      const summary = page.locator(".model-status-summary");
      await expect(summary.locator("dd")).toHaveCount(3);
      const metricTops = await summary.locator(":scope > div").evaluateAll(cells => cells.map(cell => cell.getBoundingClientRect().top));
      expect(new Set(metricTops).size).toBe(1);
      const legendTops = await legend.locator("li").evaluateAll(items => items.map(item => item.getBoundingClientRect().top));
      expect(new Set(legendTops).size).toBe(layout.width > 344 ? 1 : 2);
    }
    const frame = await page.locator(".model-status-frame").boundingBox();
    expect(frame!.y).toBeGreaterThanOrEqual(Math.max(...layout.items.map(item => item.y + item.height)));
    await expect(page.locator(".model-status-name").first()).toHaveCSS("font-size", "14px");
    await expect(page.locator(".model-status-value").first()).toHaveCSS("font-size", "13px");
    await expect(page.locator(".model-status-axis:visible").first()).toHaveCSS("font-size", "12px");
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath(`status-controls-${locale}.png`) });
    await toolbar.getByRole("searchbox").fill("missing-model");
    await expect(page.locator(".model-status-row")).toHaveCount(0);
    await expect(legend).toBeVisible();
  });
}

test("interval details work with hover and keyboard, stay on-screen and follow filters", async ({ page }, testInfo) => {
  await page.goto("/preview.html?page=status");
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
  await chooseCompany(page, "Все компании");
  const history = page.locator(".model-status-history").first();
  const tooltip = page.locator(".model-status-tooltip");
  await history.scrollIntoViewIfNeeded();
  await history.hover({ position: { x: 4, y: 20 } });
  await expect(tooltip).toBeVisible();
  await expect(tooltip.locator("dl > div:not(.sr-only) > dt")).toHaveText(["Запрошено", "Завершено", "Задержка"]);
  await expect(tooltip.locator("dl > div:not(.sr-only) > dd")).toHaveText([/^\d+$/, /^\d+$/, /\d+\s*мс$/]);
  await expect(tooltip.locator("strong")).toContainText("UTC");
  await expect(tooltip.locator(".hosted-tooltip-heading")).toHaveCSS("text-align", "center");
  const first = await tooltip.locator("strong").innerText();
  const bounds = await history.boundingBox();
  await history.hover({ position: { x: bounds!.width - 4, y: 20 } });
  await expect(tooltip.locator("strong")).not.toHaveText(first);
  const rect = await tooltip.boundingBox();
  const viewport = page.viewportSize()!;
  expect(rect!.x).toBeGreaterThanOrEqual(7);
  expect(rect!.y).toBeGreaterThanOrEqual(7);
  expect(rect!.x + rect!.width).toBeLessThanOrEqual(viewport.width - 7);
  expect(rect!.y + rect!.height).toBeLessThanOrEqual(viewport.height - 7);
  await page.screenshot({ path: testInfo.outputPath("status-tooltip.png") });
  await page.keyboard.press("Escape");
  await expect(tooltip).toHaveCount(0);
  await history.focus();
  await history.press("Home");
  await expect(history.locator(":scope > span").first()).toHaveAttribute("data-active", "true");
  await history.press("ArrowRight");
  await expect(history.locator(":scope > span").nth(1)).toHaveAttribute("data-active", "true");
  await history.press("End");
  await expect(history.locator(":scope > span").last()).toHaveAttribute("data-active", "true");
  for (let i = 0; i < 13; i++) await history.press("ArrowLeft");
  await expect(tooltip.locator("dl > div:not(.sr-only) > dd")).toHaveText(["12", "10", /\d+\s*мс$/]);
  await history.press("Escape");
  await expect(tooltip).toHaveCount(0);
  const gemini = page.getByRole("group", { name: "История доступности: Gemini", exact: true });
  await gemini.focus();
  await gemini.press("Home");
  for (let i = 0; i < 8; i++) await gemini.press("ArrowRight");
  await expect(tooltip.locator("dl > div:not(.sr-only) > dd > [aria-hidden]")).toHaveText(["—", "—", "—"]);
  await gemini.press("Escape");
  const requests = page.locator(".model-status-summary dd").nth(1);
  const dayRequests = await requests.innerText();
  await page.getByRole("button", { name: "7 дней", exact: true }).click();
  await expect(page.locator(".status-heading").getByRole("button", { name: "7 дней", exact: true })).toHaveClass("active");
  await expect(page.locator(".status-heading").getByRole("button", { name: "24 часа", exact: true })).toHaveAttribute("aria-pressed", "false");
  await expect(history.locator(":scope > span")).toHaveCount(28);
  await expect(requests).not.toHaveText(dayRequests);
  await page.getByRole("searchbox", { name: "Поиск моделей" }).fill("cLaUdE");
  await expect(page.locator(".model-status-row")).toHaveCount(1);
  await expect(page.locator(".model-status-name")).toHaveText("Claude");
  await page.getByRole("searchbox", { name: "Поиск моделей" }).fill("missing-model");
  await expect(page.locator(".model-status-row")).toHaveCount(0);
  await expect(page.getByRole("status")).toHaveText("Модели не найдены");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test.describe("touch history", () => {
  test.use({ hasTouch: true });
  test("tap opens interval details and tapping outside dismisses them", async ({ page }) => {
    await page.goto("/app/status");
    await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
    const history = page.locator(".model-status-history").first();
    await history.tap({ position: { x: 4, y: 20 } });
    await expect(page.locator(".model-status-tooltip")).toBeVisible();
    await page.getByRole("heading", { name: "Статус", level: 1, exact: true }).tap();
    await expect(page.locator(".model-status-tooltip")).toHaveCount(0);
  });
});

test("status navigation supports desktop, mobile, reload and browser history", async ({ page }, testInfo) => {
  await page.goto("/app/models");
  await expect(page.getByRole("table", { name: "Модели", exact: true })).toBeVisible();
  const status = page.locator(".sidebar-main-nav").getByRole("button", { name: "Статус", exact: true, includeHidden: true });
  if (!await status.isVisible()) {
    await page.getByRole("button", { name: "Меню", exact: true }).click();
    await expect(status).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath("status-sidebar.png") });
  }
  await status.click();
  await expect(page).toHaveURL(/\/app\/status$/);
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
  await expect(status).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".relay-sidebar")).toHaveAttribute("data-open", "false");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("status-page.png") });
  await page.reload();
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
  await page.goBack();
  await expect(page.getByRole("table", { name: "Модели", exact: true })).toBeVisible();
  await page.goForward();
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
});
