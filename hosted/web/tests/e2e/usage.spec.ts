import { expect, test, type Page } from "@playwright/test";
import { readFile } from "node:fs/promises";

test.beforeEach(async ({ page }) => { await page.goto("/preview.html?page=usage"); });

const phoneFilters = (page: Page) => page.viewportSize()!.width < 640;

test("request history keeps reasoning next to the model and uses readable values and status icons", async ({ page }, testInfo) => {
  const table = page.locator(".request-table");
  const row = table.locator("tbody tr").first();
  const reasoning = row.locator('td[data-column="reasoning"] > span');
  await expect(table.locator('th[data-column="model"] + th')).toHaveText("Рассуждения");
  await expect(row.locator('td[data-column="model"]')).toHaveText("demo-gpt");
  await expect(row.locator('td[data-column="model"]')).toHaveCSS("text-align", "start");
  const compact = await table.locator("thead").isHidden();
  const settled = table.getByRole("row").filter({ has: page.getByRole("button", { name: "Подробнее: demo_request_0003", exact: true }) });
  const timing = settled.locator('[data-column="timing"]');
  await expect(timing).toHaveText(/0,60\s*с \/ 8,40\s*с/);
  if (await timing.isVisible()) await expect(timing).toHaveCSS("text-align", "end");
  await expect(reasoning).toHaveText("Высокое");
  await expect(reasoning).toHaveCSS("font-size", compact ? "12px" : "14px");
  const status = row.getByRole("img", { name: "В работе", exact: true });
  await expect(status.locator("svg")).toHaveCSS("width", compact ? "16px" : "20px");
  if (compact) {
    await expect(row.locator('[data-column="cost"]')).toHaveText("Удержание");
    await expect(settled.locator('[data-column="cost"]')).toHaveText("$0,001251");
    await expect(settled.locator('[data-column="reasoning"]')).toBeHidden();
    await page.evaluate(() => document.fonts.ready);
    expect(await table.locator("tbody tr").evaluateAll(elements => elements.map(element => {
      const box = (column: string) => element.querySelector(`[data-column="${column}"]`)!.getBoundingClientRect();
      const model = box("model"), cost = box("cost");
      const status = element.querySelector(".table-status svg")!.getBoundingClientRect();
      const time = element.querySelector("time")!.getBoundingClientRect();
      const reasoning = box("reasoning");
      const details = element.querySelector(".request-details-trigger")!.getBoundingClientRect();
      const row = element.getBoundingClientRect();
      const centered = (left: number, right: number) => Math.abs((left + right - model.left - cost.right) / 2) < 1;
      const inline = reasoning.height > 0 && element.closest(".usage-page")!.clientWidth >= 384;
      const metadataAligned = inline
        ? reasoning.top === time.top && reasoning.left > time.right && centered(time.left, reasoning.right)
        : centered(time.left, time.right) && (!reasoning.height || (
          reasoning.top >= time.bottom && centered(reasoning.left, reasoning.right)
          && getComputedStyle(element.querySelector('[data-column="reasoning"]')!).textAlign === "center"
        ));
      return {
        identity: status.right < model.left && status.top >= model.top && status.bottom <= model.bottom,
        charge: model.right <= cost.left && cost.top === model.top,
        metadata: time.top >= model.bottom && metadataAligned,
        details: cost.right < details.left && details.width === 44 && details.height === 44
          && Math.abs(details.top + details.height / 2 - row.top - row.height / 2) < 1,
      };
    }).filter(result => Object.values(result).some(passed => !passed)))).toEqual([]);
  } else await expect(settled.locator('[data-column="reasoning"]')).toHaveText("Не запрашивалось");
  await reasoning.scrollIntoViewIfNeeded();
  await reasoning.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Запрошено: Среднее · Применено: Высокое");
  await page.keyboard.press("Escape");
  expect(await table.locator("tbody td:visible").evaluateAll(cells =>
    cells.every(cell => cell.scrollWidth <= cell.clientWidth + 1))).toBe(true);
  await page.locator(".table-shell").screenshot({ path: testInfo.outputPath("usage-request-list.png") });
});

test("compact desktop keeps dates, status labels and API key names intact", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Explicit viewport coverage runs once.");
  for (const width of [1024, 1180]) {
    await page.setViewportSize({ width, height: 1000 });
    const table = page.locator(".request-table");
    await expect(table.locator("thead")).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
    const firstRow = table.locator("tbody tr").first();
    const cells = [
      table.locator('th[data-column="status"]'),
      table.locator('th[data-column="key"]'),
      firstRow.locator('td[data-column="key"]'),
      firstRow.locator("time > span").first(),
    ];
    for (const cell of cells) expect(await cell.evaluate(element => {
      const range = document.createRange();
      range.selectNodeContents(element);
      const text = range.getBoundingClientRect(), box = element.getBoundingClientRect();
      return range.getClientRects().length === 1 && text.left >= box.left && text.right <= box.right;
    })).toBe(true);
  }
});

test("usage views fit beside the title or fill the row below it", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Explicit viewport coverage runs once.");
  const header = page.locator(".usage-page .relay-workspace-header");
  await expect(header.getByRole("heading", { name: "Использование", exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);

  async function checkLayout(width: number, inline: boolean) {
    await page.setViewportSize({ width, height: 900 });
    await expect.poll(() => header.evaluate(element => {
      const heading = document.createRange();
      heading.selectNodeContents(element.querySelector("h1")!);
      const title = heading.getBoundingClientRect();
      const tools = document.querySelector(".hosted-tools")!.getBoundingClientRect();
      const frame = element.getBoundingClientRect();
      const tabs = [...element.querySelectorAll(".relay-tabs button")].map(button => button.getBoundingClientRect());
      const onTitleRow = tabs.every(tab => tab.top < title.bottom && tab.left >= title.right);
      const clearOfTools = [title, ...tabs].every(box => box.right <= tools.left || box.top >= tools.bottom);
      const fullRow = tabs[0]!.left === frame.left && tabs.at(-1)!.right === frame.right;
      return { onTitleRow, clearOfTools, fits: onTitleRow || fullRow, overflow: element.scrollWidth > element.clientWidth };
    })).toEqual({ onTitleRow: inline, clearOfTools: true, fits: true, overflow: false });
  }

  await checkLayout(1180, true);
  await checkLayout(1024, false);
  const grip = page.locator(".hosted-sidebar-grip");
  await grip.press("Enter");
  await expect(grip).toHaveAttribute("aria-expanded", "false");
  await checkLayout(1024, true);
  await checkLayout(768, false);
  await checkLayout(320, false);
});

test("secondary filters open without shifting rows and show only the applied secondary count", async ({ page }, testInfo) => {
  const toolbar = page.locator(".usage-filters");
  const phone = phoneFilters(page);
  await expect(toolbar.getByRole("combobox")).toHaveCount(phone ? 1 : 4);
  await expect(toolbar.getByRole("searchbox")).toBeVisible();
  await expect(toolbar.getByRole("button", { name: "Обновить использование" })).toHaveCount(0);
  const more = toolbar.getByRole("button", { name: "Дополнительные фильтры" });
  const panel = page.getByRole("group", { name: "Дополнительные фильтры" });
  const table = page.locator(".table-shell");
  const before = await table.boundingBox();
  const selectedTab = page.getByRole("group", { name: "Представление использования", exact: true }).getByRole("button", { pressed: true });
  const selectedFill = await selectedTab.evaluate(button => getComputedStyle(button).backgroundColor);
  await expect(panel).toBeHidden();
  await more.hover();
  await expect(more).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  await expect(more).toHaveCSS("background-color", selectedFill);
  await toolbar.getByRole("searchbox").press("Tab");
  await expect(more).toBeFocused();
  await expect(more).toHaveCSS("text-decoration-line", "underline");
  await expect(more).toHaveCSS("outline-width", "0px");
  await page.keyboard.press("Enter");
  await expect(panel).toBeVisible();
  await expect(more).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  expect(await table.boundingBox()).toEqual(before);
  const protocol = panel.getByRole("combobox", { name: "Протокол", exact: true });
  await expect(phone ? panel.getByRole("combobox", { name: "Выполнение", exact: true }) : protocol).toBeFocused();
  await expect(panel.getByRole("combobox")).toHaveCount(phone ? 6 : 3);
  if (phone) await expect(panel.getByRole("combobox")).toHaveText(Array(6).fill("Все"));
  await protocol.press("Space");
  await expect(panel.getByRole("listbox")).toBeVisible();
  await expect(panel.getByRole("option", { name: "Все протоколы", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(panel.getByRole("listbox")).toHaveCount(0);
  await expect(panel).toBeVisible();
  await protocol.click();
  await panel.getByRole("option", { name: "Responses", exact: true }).click();
  await expect(more).toHaveAccessibleDescription("Активных дополнительных фильтров: 1");
  await expect(more.locator(".usage-filter-count")).toHaveText("1");
  await expect(protocol).toHaveText("Responses");
  await page.keyboard.press("Escape");
  await expect(panel).toBeHidden();
  await expect(more).toBeFocused();
  await more.click();
  await page.getByRole("heading", { name: "Использование", exact: true }).click();
  await expect(panel).toBeHidden();
  await expect(more.locator(".usage-filter-count")).toHaveText("1");
  await expect(more).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  await expect(more).toHaveCSS("background-color", selectedFill);
  await toolbar.screenshot({ path: testInfo.outputPath("active-filters-no-border.png") });
});

test("usage summary centers every label and value without overflow", async ({ page }, testInfo) => {
  const summary = page.getByRole("region", { name: "Сводка использования", exact: true });
  const cells = summary.locator(".usage-metrics > .usage-metric, .usage-token-totals > div, .usage-secondary-metrics > .usage-metric");
  await expect(cells).toHaveCount(10);
  const issues = await cells.evaluateAll(elements => elements.flatMap(cell => {
    const bounds = cell.getBoundingClientRect();
    return Array.from(cell.querySelectorAll(".usage-metric-copy > span, .usage-metric-copy > strong, :scope > dt, :scope > dd")).flatMap(item => {
      const rect = item.getBoundingClientRect();
      const centered = Math.abs(rect.x + rect.width / 2 - bounds.x - bounds.width / 2) <= 1;
      const fits = item.scrollWidth <= item.clientWidth + 1 && rect.left >= bounds.left && rect.right <= bounds.right;
      return centered && fits && getComputedStyle(item).textAlign === "center" ? [] : [{ text: item.textContent, centered, fits, alignment: getComputedStyle(item).textAlign }];
    });
  }));
  expect(issues).toEqual([]);
  if (await summary.evaluate(element => element.closest(".usage-page")!.clientWidth <= 560)) {
    expect(await cells.evaluateAll(elements => {
      const centers = elements.map(element => {
        const { x, width } = element.getBoundingClientRect();
        return x + width / 2;
      });
      return centers.every((center, index) => Math.abs(center - centers[index % 2]!) < 1);
    })).toBe(true);
    const tokens = summary.locator(".usage-token-totals > div");
    await expect(tokens.nth(1)).toHaveCSS("border-block-start-width", "0px");
    await expect(tokens.nth(2)).toHaveCSS("border-block-start-width", "1px");
    await expect(tokens.nth(3)).toHaveCSS("border-block-start-width", "1px");
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await summary.screenshot({ path: testInfo.outputPath("usage-summary-centered.png") });
});

async function showExtraFilters(page: Page) {
  const more = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  await expect(more).toBeVisible();
  if (await more.getAttribute("aria-expanded") !== "true") await more.click();
  await expect(page.getByRole("group", { name: "Дополнительные фильтры", exact: true })).toBeVisible();
}

test("hosted request window uses a compact charge-first layout with customer-only network details", async ({ page }, testInfo) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  const action = page.getByRole("button", { name: "Подробнее: demo_request_0003", exact: true });
  await expect(page.locator('.request-table th[data-column="request"]')).toHaveText("Сведения");
  await expect(action.locator('[data-icon="chevron-right"]')).toHaveCount(1);
  await expect(action).toHaveText("");
  await expect(action).toHaveCSS("height", "44px");
  await expect(action).not.toHaveAttribute("data-relay-tooltip");
  await action.press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Сведения о запросе" })).toBeVisible();
  const tokens = dialog.getByRole("region", { name: "Токены" });
  await expect(tokens).toBeVisible();
  await expect(tokens.locator(".token-charge")).toHaveCount(5);
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,001251");
  await expect(dialog.getByText("Списано", { exact: true })).toHaveCount(1);
  await expect(dialog.getByRole("img", { name: "Завершён", exact: true })).toBeVisible();
  await expect(dialog.locator(".request-details-subtitle")).toContainText("API-ключ");
  await expect(dialog.locator(".request-details-metrics dt")).toHaveText(["Списано", "Первый вывод", "Время ответа", "Скорость генерации"]);
  for (const metric of await dialog.locator(".request-details-metrics :is(dt, dd)").all()) {
    await expect(metric).toHaveCSS("text-align", "center");
  }
  await expect(dialog.locator(".request-details-identity .request-details-subtitle")).toBeVisible();
  await expect(dialog.locator(".request-token-total > div")).toHaveCSS("justify-content", /^(flex|flow)-start$/);
  await expect(tokens.locator(".request-token-header > span")).toHaveText(["Количество", "Стоимость"]);
  await expect(dialog.locator(".request-details-export")).toHaveCSS("min-height", testInfo.project.use.viewport!.width < 640 ? "44px" : "40px");
  const identity = (await dialog.locator(".request-details-model").boundingBox())!;
  const subtitle = (await dialog.locator(".request-details-subtitle").boundingBox())!;
  expect(subtitle.y).toBeGreaterThanOrEqual(identity.y + identity.height);
  const header = (await dialog.locator(".request-details-header").boundingBox())!;
  const metricsStrip = (await dialog.locator(".request-details-metrics").boundingBox())!;
  expect(metricsStrip.y - header.y - header.height).toBeCloseTo(16);
  const close = (await dialog.getByRole("button", { name: "Закрыть", exact: true }).boundingBox())!;
  const downloadButton = (await dialog.locator(".request-details-export").boundingBox())!;
  expect(close.x + close.width / 2).toBeCloseTo(downloadButton.x + downloadButton.width / 2);
  await expect(dialog.locator(".request-parameters-section")).toHaveCount(0);
  await expect(dialog).not.toContainText("Эквивалент API");
  const technical = dialog.locator(".request-technical-details");
  await expect(technical).not.toHaveAttribute("open");
  await expect(dialog.locator(".request-id code")).not.toBeVisible();
  const sections = await dialog.locator(".dialog-body > *").evaluateAll(elements => elements.map(element => ({ name: element.className, top: element.getBoundingClientRect().top })));
  expect(sections.map(section => section.name)).toEqual(["request-overview", "request-token-details", "request-technical-details"]);
  expect(sections.every((section, index) => index === 0 || section.top > sections[index - 1]!.top)).toBe(true);
  const metrics = await dialog.locator(".request-details-metrics > div").evaluateAll(elements => elements.map(element => Math.round(element.getBoundingClientRect().top)));
  expect(new Set(metrics).size).toBe(testInfo.project.use.viewport!.width < 640 ? 2 : 1);
  const tokenRows = await tokens.locator(".token-heading, .token-row").evaluateAll(elements => elements.map(element => {
    const values = [...element.querySelectorAll("dd")].map(value => value.getBoundingClientRect());
    return { countCenter: values[0]!.top + values[0]!.height / 2, chargeCenter: values[1]!.top + values[1]!.height / 2, countRight: values[0]!.right, chargeRight: values[1]!.right, overflow: element.scrollWidth > element.clientWidth };
  }));
  for (const row of tokenRows) {
    expect(Math.abs(row.countCenter - row.chargeCenter)).toBeLessThanOrEqual(1);
    expect(Math.abs(row.countRight - tokenRows[0]!.countRight)).toBeLessThanOrEqual(1);
    expect(Math.abs(row.chargeRight - tokenRows[0]!.chargeRight)).toBeLessThanOrEqual(1);
    expect(row.overflow).toBe(false);
  }
  const subtotalLines = await tokens.locator(".token-heading dd").evaluateAll(elements =>
    elements.map(element => {
      const range = document.createRange();
      range.selectNodeContents(element);
      return range.getClientRects().length;
    }));
  expect(subtotalLines).toEqual([1, 1, 1, 1]);
  await expect(technical).toHaveCSS("margin-top", "0px");
  await expect(page.locator(".relay-app")).toHaveJSProperty("scrollWidth", await page.locator(".relay-app").evaluate(element => element.clientWidth));
  await expect(dialog).toHaveJSProperty("scrollWidth", await dialog.evaluate(element => element.clientWidth));
  await dialog.screenshot({ path: testInfo.outputPath("request-details-hosted.png") });
  await technical.locator("summary").click();
  await expect(technical).toHaveAttribute("open", "");
  await expect(dialog.locator(".request-id code")).toHaveText("demo_request_0003");
  await expect(dialog.locator(".request-id code")).toBeVisible();
  await expect(dialog.locator(".request-id code")).toHaveCSS("user-select", "all");
  await expect(dialog.getByRole("region", { name: "Тариф на момент запроса" })).toHaveCount(0);
  await expect(dialog.getByRole("region", { name: "Размер запроса" })).toHaveCount(0);
  await expect(dialog.getByRole("region", { name: "Инструменты", exact: true })).toHaveCount(0);
  await expect(technical.locator("dt")).toHaveText(["ID запроса", "Модель", "Протокол", "Транспорт приложения", "Режим обслуживания", "Рассуждения"]);
  await expect(technical).toContainText("demo-gemini");
  await expect(technical).toContainText("HTTP");
  await expect(technical).toContainText("Обычная");
  await expect(technical).toContainText("Не запрашивалось");
  await expect(dialog.getByRole("button", { name: "Скопировать ID запроса", exact: true })).toBeVisible();
  await expect(dialog).not.toContainText("Локальный");
  await expect(dialog).not.toContainText("Участник пула");
  await expect(dialog).toHaveJSProperty("scrollWidth", await dialog.evaluate(element => element.clientWidth));
  await technical.locator("summary").click();
  const downloadEvent = page.waitForEvent("download");
  await dialog.getByRole("button", { name: "Скачать диагностику запроса", exact: true }).click();
  const download = await downloadEvent;
  expect(download.suggestedFilename()).toBe("relay-request-demo_request_0003.txt");
  const diagnostic = await readFile((await download.path())!, "utf8");
  expect(diagnostic).toContain("ID: demo_request_0003");
  expect(diagnostic).toContain("Списано: 0,001251 USD");
  expect(diagnostic).toContain("API-ключ: Bot · demo_…3B8");
  expect(diagnostic).not.toMatch(/authorization|apiKey|userAgent|providerCredential|bodyBytes|tauri/i);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(action).toBeFocused();
  expect(errors).toEqual([]);
});

test.describe("request dialog pointer interactions", () => {
  test.use({ hasTouch: true });

  test("request dialog dismisses only from the backdrop with mouse and touch", async ({ page }) => {
    const action = page.getByRole("button", { name: "Подробнее: demo_request_0003", exact: true });
    const dialog = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
    await action.click();
    await dialog.locator(".dialog-body").click({ position: { x: 4, y: 4 } });
    await expect(dialog).toBeVisible();
    const box = (await dialog.boundingBox())!;
    const y = box.y + 96;
    await page.mouse.move(box.x + 20, y);
    await page.mouse.down();
    await page.mouse.move(box.x / 2, y, { steps: 4 });
    await page.mouse.up();
    await expect(dialog).toBeVisible();
    await page.mouse.click(box.x / 2, y);
    await expect(dialog).toHaveCount(0);
    await expect(action).toBeFocused();

    await action.tap();
    await expect(dialog).toBeVisible();
    const touchBox = (await dialog.boundingBox())!;
    await page.touchscreen.tap(touchBox.x / 2, touchBox.y + 96);
    await expect(dialog).toHaveCount(0);
  });
});

test("long model and key labels keep request context below the identity without clipping", async ({ page }) => {
  await page.getByRole("button", { name: "Подробнее: demo_request_0003", exact: true }).click();
  const dialog = page.getByRole("dialog");
  // Synthetic text extremes exercise the layout without changing accounting fixtures.
  await dialog.locator(".request-details-model h3").evaluate(element => { element.textContent = "Gemini long model name / experimental reasoning edition"; });
  await dialog.locator(".request-details-subtitle dd").first().evaluate(element => { element.textContent = "Ключ для рабочего приложения с длинным названием"; });
  const identity = (await dialog.locator(".request-details-model").boundingBox())!;
  const context = (await dialog.locator(".request-details-subtitle").boundingBox())!;
  const exportButton = (await dialog.locator(".request-details-export").boundingBox())!;
  expect(context.y).toBeGreaterThanOrEqual(identity.y + identity.height);
  expect(identity.x + identity.width).toBeLessThanOrEqual(exportButton.x);
  expect(await dialog.locator(".request-details-header, .request-details-identity, .request-details-subtitle").evaluateAll(elements => elements.every(element => element.scrollWidth <= element.clientWidth))).toBe(true);
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,001251");
  await expect(dialog).toHaveJSProperty("scrollWidth", await dialog.evaluate(element => element.clientWidth));
});

test("running and completed-but-pending requests never look free", async ({ page }) => {
  await page.getByRole("button", { name: "Подробнее: demo_request_0001", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Запрос выполняется" })).toBeVisible();
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("—");
  await expect(dialog).not.toContainText("Удержано");
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await page.getByRole("button", { name: "Подробнее: demo_request_0002", exact: true }).click();
  await expect(dialog).toContainText("Ответ завершён, расчёт ожидается");
  await expect(dialog).toContainText("Ожидаются итоговые счётчики и сумма");
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("—");
  await dialog.locator(".request-technical-details > summary").click();
  await expect(dialog.locator(".request-technical-body")).toContainText("Ожидает данных");
});

test("usage keeps the same KPI grid and drills down by exact model ID", async ({ page }) => {
  const tabs = page.getByRole("group", { name: "Представление использования", exact: true });
  const metrics = page.locator(".usage-metrics > .usage-metric");
  const positions = () => metrics.evaluateAll(nodes => nodes.map(node => {
    const { x, y, width, height } = node.getBoundingClientRect();
    const parent = node.parentElement!.getBoundingClientRect();
    return [x - parent.x, y - parent.y, width, height];
  }));
  await expect(metrics.locator(".usage-metric-copy > span")).toHaveText(["Запросы", "Успешно", "Всего токенов", "Списано"]);
  await page.evaluate(() => document.fonts.ready);
  const before = await positions();
  const values = await metrics.locator("strong").allTextContents();
  const pager = page.getByRole("navigation", { name: "Страницы использования", exact: true });
  await pager.getByRole("button", { name: "Следующая страница", exact: true }).click();
  await expect(metrics.locator("strong")).toHaveText(values);
  await tabs.getByRole("button", { name: "API-ключи", exact: true }).click();
  await expect(metrics.locator("strong")).toHaveText(values);
  expect(await positions()).toEqual(before);
  await tabs.getByRole("button", { name: "Модели", exact: true }).click();
  await expect(metrics.locator("strong")).toHaveText(values);
  expect(await positions()).toEqual(before);

  const groups = page.locator(".aggregate-table");
  await expect(groups.getByRole("button")).toHaveText(["demo-gpt", "demo-claude", "demo-gemini"]);
  await groups.getByRole("button", { name: "demo-claude", exact: true }).click();
  await expect(tabs.getByRole("button", { name: "Запросы", exact: true })).toHaveAttribute("aria-pressed", "true");
  if (phoneFilters(page)) await showExtraFilters(page);
  await expect(page.getByRole("combobox", { name: "Модель", exact: true })).toHaveText("demo-claude");
  const models = page.locator('.request-table td[data-column="model"]');
  await expect(models.first()).toHaveText("demo-claude");
  expect(new Set(await models.allTextContents())).toEqual(new Set(["demo-claude"]));
});

test("filters survive detail close; key groups drill into requests", async ({ page }) => {
  const phone = phoneFilters(page);
  const key = page.getByRole("combobox", { name: "API-ключ", exact: true });
  if (phone) await showExtraFilters(page);
  await key.click();
  await page.getByRole("option", { name: "Editor", exact: true }).click();
  if (phone) await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Подробнее: demo_request_0001", exact: true }).click();
  await page.getByRole("button", { name: "Закрыть", exact: true }).click();
  await showExtraFilters(page);
  await expect(key).toHaveText("Editor");
  const more = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  if (phone) await expect(more).toHaveAccessibleDescription("Активных дополнительных фильтров: 1");
  else await expect(more).not.toHaveAttribute("data-active", "true");
  await page.getByRole("button", { name: "Сбросить фильтры", exact: true }).click();
  await page.getByRole("group", { name: "Представление использования" }).getByRole("button", { name: "API-ключи", exact: true }).click();
  await page.getByRole("button", { name: "My project", exact: true }).click();
  if (phone) await showExtraFilters(page);
  await expect(key).toHaveText("My project");
  if (phone) await page.keyboard.press("Escape");
  await page.getByLabel("ID запроса или клиент").fill("not-a-real-request");
  await expect(page.getByText("Запросов не найдено", { exact: true })).toBeVisible();
});

test("usage shows only the full key name and reveals the mask in a tooltip", async ({ page }) => {
  const row = page.locator(".request-table tbody tr").first();
  const cell = row.locator('td[data-column="key"]');
  const tooltip = page.getByRole("tooltip");
  await expect(cell).toHaveText("Editor");
  if (await cell.isVisible()) {
    await cell.hover();
    await expect(tooltip).toHaveText("demo_…7P2");
    await page.keyboard.press("Escape");
    await expect(tooltip).toHaveCount(0);
  }

  await row.getByRole("button", { name: "Подробнее: demo_request_0001", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const name = dialog.getByText("Editor", { exact: true });
  await expect(name).toBeVisible();
  await name.hover();
  await expect(tooltip).toHaveText("demo_…7P2");
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();

  await page.getByRole("group", { name: "Представление использования" }).getByRole("button", { name: "API-ключи", exact: true }).click();
  const key = page.getByRole("button", { name: "My project", exact: true });
  await key.scrollIntoViewIfNeeded();
  await key.hover();
  await expect(tooltip).toHaveText("demo_…9K4");
  await key.click();
  if (phoneFilters(page)) await showExtraFilters(page);
  const filter = page.getByRole("combobox", { name: "API-ключ", exact: true });
  await expect(filter).toHaveText("My project");
  await page.mouse.move(0, 0);
  await filter.scrollIntoViewIfNeeded();
  await filter.hover();
  await expect(tooltip).toHaveText("demo_…9K4");
});

test("failed request preserves consumed charge and network failure details", async ({ page }) => {
  await page.getByRole("group", { name: "Представление использования" }).getByRole("button", { name: "Ошибки", exact: true }).click();
  await page.getByRole("button", { name: "Подробнее: demo_request_0008", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("Перед повтором проверьте результат");
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,001431");
  const costs = dialog.locator(".token-heading .token-charge");
  await expect(costs).toHaveText(["$0,000825", "$0,000606"]);
  expect(await costs.evaluateAll(elements => elements.map(element => {
    const range = document.createRange();
    range.selectNodeContents(element);
    return range.getClientRects().length;
  }))).toEqual([1, 1]);
  await expect(dialog).toHaveJSProperty("scrollWidth", await dialog.evaluate(element => element.clientWidth));
  await expect(dialog.locator(".request-technical-details")).not.toHaveAttribute("open");
  await dialog.locator("summary").filter({ hasText: "Технические детали" }).click();
  await expect(dialog).toContainText("HTTP-статус");
  await expect(dialog).toContainText("response_interrupted");
  await expect(dialog.locator(".request-id code")).toBeVisible();
});

test("normal technical details stay compact and keyboard accessible even for tool requests", async ({ page }) => {
  const phone = phoneFilters(page);
  if (phone) await showExtraFilters(page);
  await page.getByRole("combobox", { name: "API-ключ", exact: true }).click();
  await page.getByRole("option", { name: "Editor", exact: true }).click();
  if (phone) await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Подробнее: demo_request_0010", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const summary = dialog.locator(".request-technical-details > summary");
  await summary.focus();
  await page.keyboard.press("Enter");
  await expect(dialog.locator(".request-technical-body dt")).toHaveText(["ID запроса", "Модель", "Протокол", "Транспорт приложения", "Режим обслуживания", "Рассуждения"]);
  await expect(dialog.getByRole("region", { name: "Инструменты", exact: true })).toHaveCount(0);
  await expect(dialog.getByRole("region", { name: "Размер запроса", exact: true })).toHaveCount(0);
  await expect(dialog).not.toContainText("Сессия кэша");
  expect(await page.evaluate(() => "__TAURI_INTERNALS__" in window)).toBe(false);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});

test("real entry is not the synthetic cabinet", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Нейросети. В ваших приложениях.");
  await expect(page.locator(".request-weave[role='img']")).toBeVisible();
  await expect(page.locator(".relay-shell, .request-table")).toHaveCount(0);
  await page.goto("/login");
  await expect(page.getByRole("heading", { name: "Не удалось подключиться к серверу.", exact: true })).toBeVisible();
  await expect(page.locator(".hosted-entry-header .landing-brand")).toHaveText("Relay Hosted");
  await expect(page.locator(".request-table")).toHaveCount(0);
});

test("compact desktop filters and outlined fields retain their theme borders", async ({ page }, testInfo) => {
  const border = await page.locator(".usage-page .table-shell").evaluate(element => getComputedStyle(element).borderTopColor);
  const controls = page.locator(".usage-page .pagination .icon-button");
  expect(await controls.count()).toBe(2);
  // Action buttons use the shared control edge, while input fields use the panel border.
  const controlBorder = await controls.first().evaluate(element => {
    const probe = document.createElement("span");
    probe.style.borderColor = "var(--control-edge)";
    element.parentElement!.append(probe);
    const color = getComputedStyle(probe).borderTopColor;
    probe.remove();
    return color;
  });
  expect(await controls.evaluateAll((elements, expected) => elements.every(element => getComputedStyle(element).borderTopColor === expected), controlBorder)).toBe(true);
  const filters = page.locator(".usage-filters .option-trigger:visible");
  const more = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  await expect(filters).toHaveCount(phoneFilters(page) ? 1 : 4);
  expect(await filters.evaluateAll((elements, expected) => elements.every(element => getComputedStyle(element).borderTopColor === expected), border)).toBe(true);
  await expect(more).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  const search = page.getByRole("searchbox", { name: "ID запроса или клиент", exact: true });
  await expect(search).toHaveCSS("border-top-color", border);
  await page.screenshot({ path: testInfo.outputPath("soft-control-borders.png") });
  await page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true }).click();
  await expect(page.getByRole("spinbutton", { name: "Сумма, USD", exact: true })).toHaveCSS("border-top-color", "rgba(204, 222, 198, 0.4)");
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("filters use available width and expose reset only for changed filters", async ({ page }, testInfo) => {
  const toolbar = page.locator(".usage-filters");
  const more = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  const reset = page.getByRole("button", { name: "Сбросить фильтры", exact: true });
  await expect(toolbar).toBeVisible();
  await expect(toolbar.locator('[data-icon="close"]')).toHaveCount(0);
  await expect(reset).toHaveCount(0);
  const checkLayout = async () => {
    const phone = phoneFilters(page);
    await expect(toolbar.getByRole("combobox")).toHaveCount(phone ? 1 : 4);
    const layout = await toolbar.evaluate(element => {
      const bounds = [...element.querySelectorAll(":scope > .option-menu > .option-trigger, :scope > .usage-filter-search, :scope > .usage-filter-trigger")]
        .map(field => field.getBoundingClientRect());
      const labels = [...element.querySelectorAll(":scope > .option-menu > .option-trigger > span")];
      return { width: element.clientWidth, rows: new Set(bounds.map(field => Math.round(field.top))).size,
        searchTop: bounds.at(-2)!.top, actionTop: bounds.at(-1)!.top, overflow: element.scrollWidth > element.clientWidth,
        labelsFit: labels.every(label => label.scrollWidth <= label.clientWidth + 1) };
    });
    expect(layout.rows).toBe(phone || layout.width > 820 ? 1 : layout.width > 560 ? 2 : 3);
    expect(layout.labelsFit).toBe(true);
    expect(Math.abs(layout.actionTop - layout.searchTop)).toBeLessThanOrEqual(1);
    expect(layout.overflow).toBe(false);
  };
  await checkLayout();
  if (phoneFilters(page)) await expect(page.locator(".request-table tbody tr").first()).toBeInViewport({ ratio: 0.8 });
  if (testInfo.project.name === "desktop-light") {
    await page.setViewportSize({ width: 1024, height: 1000 });
    await expect(page.locator(".relay-sidebar")).toHaveCSS("width", "232px");
    await checkLayout();
    await page.setViewportSize({ width: 940, height: 1000 });
    await expect(page.locator(".relay-sidebar")).toHaveCSS("width", "56px");
    await checkLayout();
  }
  await page.getByRole("searchbox", { name: "ID запроса или клиент", exact: true }).fill("not-a-real-request");
  await expect(page.getByText("Запросов не найдено", { exact: true })).toBeVisible();
  await more.click();
  await expect(reset).toBeVisible();
  await expect(more).not.toHaveAttribute("data-active", "true");
  await reset.focus();
  await page.keyboard.press("Enter");
  await expect(more).toBeFocused();
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("searchbox")).toHaveValue("");
  await expect(reset).toHaveCount(0);
  await expect(page.locator(".usage-page .pagination")).toContainText("1–8 из 28");
  await page.screenshot({ path: testInfo.outputPath("compact-usage-filters.png") });
});

test("the filter popover stays in view and retains its values as the toolbar wraps", async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  const expand = page.getByRole("button", { name: "Развернуть меню", exact: true });
  if (await expand.isVisible()) await expand.click();
  const toolbar = page.locator(".usage-filters");
  const more = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  const panel = page.getByRole("group", { name: "Дополнительные фильтры" });
  const protocol = panel.getByRole("combobox", { name: "Протокол", exact: true });
  const search = page.getByRole("searchbox", { name: "ID запроса или клиент", exact: true });
  const reset = page.getByRole("button", { name: "Сбросить фильтры", exact: true });
  const assertOneRow = async () => {
    expect(await toolbar.evaluate(element => {
      const controls = [...element.querySelectorAll(':scope > .option-menu, :scope > input, :scope > .usage-filter-trigger')];
      return new Set(controls.map(field => Math.round(field.getBoundingClientRect().top))).size === 1 && element.scrollWidth <= element.clientWidth;
    })).toBe(true);
  };
  await expect(more).toBeVisible();
  await expect(toolbar.getByRole("combobox")).toHaveCount(4);
  await expect(search).toBeVisible();
  await assertOneRow();
  await search.fill("demo_request");
  await more.click();
  await protocol.click();
  await panel.getByRole("option", { name: "Responses", exact: true }).click();
  await expect(reset).toBeVisible();
  await assertOneRow();
  await page.setViewportSize({ width: 320, height: 740 });
  await expect(protocol).toHaveText("Responses");
  await expect(search).toHaveValue("demo_request");
  await expect.poll(() => panel.evaluate(element => {
    const box = element.getBoundingClientRect();
    return box.left >= 12 && box.top >= 12 && box.right <= innerWidth - 12 && box.bottom <= innerHeight - 12;
  })).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("usage-filter-popover.png") });
  await reset.click();
  await expect(reset).toHaveCount(0);
  await expect(search).toHaveValue("");
  await expect(more).toBeFocused();
  await more.click();
  await expect(protocol).toHaveText("Все");
  await expect(page.locator(".usage-page .pagination")).toContainText("1–8 из 28");
});
