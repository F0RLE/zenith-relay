import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";

async function openSources(page: Page) {
  await page.goto("/admin/connections");
  await page.getByRole("button", { name: "Источники API", exact: true }).click();
}

async function fits(page: Page) {
  await page.evaluate(() => document.fonts.ready);
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  for (const card of await page.locator('.owner-resource-card:visible[data-kind="api"]').all()) {
    expect(await card.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    const { width, widths } = await card.locator(".owner-resource-footer").evaluate(footer => ({
      width: footer.getBoundingClientRect().width,
      widths: Array.from(footer.children, cell => cell.getBoundingClientRect().width),
    }));
    expect(widths).toHaveLength(3);
    expect(Math.max(...widths) - Math.min(...widths)).toBeLessThan(1);
    expect(Math.abs(widths.reduce((sum, cell) => sum + cell, 0) - width)).toBeLessThan(1);
  }
}

test("API cards show endpoint, provider amounts and a compact model count in both workspaces", async ({ page }, testInfo) => {
  await openSources(page);
  const card = page.getByRole("article", { name: "Primary API", exact: true });
  const backup = page.getByRole("article", { name: "Backup API", exact: true });
  const indicator = (source: typeof card) => source.getByRole("img", { name: "Список моделей получен", exact: true });
  await expect(card).toHaveAttribute("data-in-pool", "true");
  await expect(backup).toHaveAttribute("data-in-pool", "false");
  await expect(backup).toHaveAttribute("data-status", "ready");
  await expect(indicator(backup)).toHaveCSS("color", await indicator(card).evaluate(element => getComputedStyle(element).color));
  await expect(card.locator(".owner-source-endpoint")).toHaveText("https://api.example.com/v1");
  await expect(card.locator(".owner-source-values dt")).toHaveText(["Баланс", "Потрачено"]);
  await expect(card.locator(".owner-source-values dd").first()).toContainText("125,80");
  await expect(card.locator(".owner-source-values dd").last()).toContainText("15,40");
  await expect(backup.locator(".owner-source-values dd")).toHaveText(["—", "—"]);
  await expect(card.locator(".owner-source-models strong")).toHaveText("3");
  expect((await card.boundingBox())!.height).toBeLessThan(240);
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("api-connections.png"), animations: "disabled", fullPage: true });
  await expect(card.getByRole("button", { name: /^(Приостановить|Возобновить)$/ })).toHaveCount(0);
  const actions = card.getByRole("button", { name: "Действия: Primary API", exact: true });
  await actions.press("ArrowDown");
  await expect(page.getByRole("menu", { name: "Действия: Primary API", exact: true }).getByRole("menuitem"))
    .toHaveText(["Приостановить", "В корзину"]);
  const pause = page.getByRole("menuitem", { name: "Приостановить", exact: true });
  await expect(pause).toBeFocused();
  await pause.press("Enter");
  await expect(card).toHaveAttribute("data-status", "disabled");
  await expect(card.getByRole("img", { name: "На паузе", exact: true })).toBeVisible();
  await actions.click();
  await page.getByRole("menuitem", { name: "Возобновить", exact: true }).click();
  await expect(card).toHaveAttribute("data-status", "ready");
  await expect(card.getByRole("button", { name: "Обновить источник", exact: true })).toBeDisabled();
  await page.goto("/admin/pools");
  const field = card.locator(".owner-source-models");
  const footer = card.locator("footer");
  await expect(indicator(card)).toBeVisible();
  await expect(field.getByText("Модели у провайдера", { exact: true })).toBeVisible();
  await expect(field.locator("strong")).toHaveText("3");
  await expect(field).not.toHaveAttribute("data-relay-tooltip");
  await expect(footer.getByRole("button", { name: /^(Приостановить|Возобновить)$/ })).toHaveCount(0);
  const background = await field.evaluate(element => getComputedStyle(element).backgroundColor);
  await field.hover();
  await expect(field).toHaveCSS("background-color", background);
  await expect(field).not.toHaveCSS("cursor", "pointer");
  await field.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await card.getByRole("checkbox").focus();
  await page.keyboard.press("Tab");
  await expect(footer.getByRole("button", { name: "Убрать из пула", exact: true })).toBeFocused();
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("api-pool.png"), animations: "disabled", fullPage: true });
});

test("the editor groups model switches and keeps Settings limited to the form", async ({ page }, testInfo) => {
  await page.goto("/admin/pools");
  const card = page.getByRole("article", { name: "Primary API", exact: true });
  await card.getByRole("button", { name: "Редактировать API-подключение: Primary API", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("tablist")).toHaveCSS("border-bottom-width", "0px");
  await expect(dialog.getByRole("tab", { name: "Модели", exact: true })).toBeFocused();
  const models = dialog.getByRole("region", { name: "Разрешённые модели", exact: true });
  await expect(models.locator("summary > strong")).toHaveText(["Anthropic", "Google", "OpenAI"]);
  await expect(models.getByRole("switch")).toHaveCount(3);
  await expect(models).not.toContainText(/Messages|Chat Completions|Responses/);
  await expect(dialog.locator("time")).toHaveCount(0);
  const firstGroup = models.locator("summary").filter({ hasText: "Anthropic" });
  await firstGroup.press("Enter");
  await expect(models.getByRole("switch", { name: "Разрешить demo-claude", exact: true })).toBeHidden();
  await firstGroup.press("Enter");
  await expect(models.getByRole("switch", { name: "Разрешить demo-claude", exact: true })).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath("api-models.png"), animations: "disabled" });
  await expect(dialog.getByRole("textbox", { name: "ID модели", exact: true })).toHaveCount(0);
  await dialog.getByRole("tab", { name: "Настройки", exact: true }).click();
  await expect(dialog.getByRole("region", { name: "Модели у провайдера", exact: true })).toHaveCount(0);
  await expect(dialog.getByRole("tabpanel").locator("time, details")).toHaveCount(0);
  await dialog.getByRole("textbox", { name: "Имя", exact: true }).fill("Renamed API");
  await page.screenshot({ path: testInfo.outputPath("api-editor.png"), animations: "disabled" });
  await dialog.getByRole("button", { name: "Сохранить", exact: true }).click();
  await expect(page.getByRole("article", { name: "Renamed API", exact: true })).toBeVisible();
  await fits(page);
});

test("adding an API source accepts configuration only, never keys or provider requests", async ({ page }, testInfo) => {
  const external: string[] = [];
  page.on("request", request => { if (/^https?:/.test(request.url()) && new URL(request.url()).hostname !== "127.0.0.1") external.push(request.url()); });
  await openSources(page);
  await page.getByRole("button", { name: "Добавить источник", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Добавить API-подключение", exact: true })).toBeVisible();
  await expect(dialog.locator('input[type="password"]')).toHaveCount(0);
  await expect(dialog).toContainText("ключи провайдеров не принимаются");
  await dialog.getByRole("textbox", { name: "Имя", exact: true }).fill("Team API");
  const endpoint = dialog.getByRole("textbox", { name: "Адрес API", exact: true });
  await endpoint.fill("https://user:synthetic@example.com/v1?key=synthetic");
  await endpoint.press("Tab");
  await expect(endpoint).toHaveAttribute("aria-invalid", "true");
  await expect(dialog.getByRole("button", { name: "Добавить", exact: true })).toBeDisabled();
  await endpoint.fill("https://team.example.com/v1");
  await dialog.getByRole("combobox", { name: "Протокол подключения", exact: true }).click();
  const menu = dialog.getByRole("listbox", { name: "Протокол подключения", exact: true });
  await expect(menu).toBeVisible();
  const bounds = (await menu.boundingBox())!;
  expect(bounds.x).toBeGreaterThanOrEqual(0);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  expect(bounds.y).toBeGreaterThanOrEqual(0);
  expect(bounds.y + bounds.height).toBeLessThanOrEqual(page.viewportSize()!.height);
  await page.screenshot({ path: testInfo.outputPath("api-protocol-menu.png"), animations: "disabled" });
  await page.getByRole("option", { name: "Messages", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Модели", exact: true })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Добавить", exact: true }).click();
  const card = page.getByRole("article", { name: "Team API", exact: true });
  await expect(card.getByRole("img", { name: "Не проверено", exact: true })).toBeVisible();
  await expect(card.locator(".owner-source-values dd")).toHaveText(["—", "—"]);
  await expect(card.locator(".owner-source-models strong")).toHaveText("—");
  await card.getByRole("button", { name: "Редактировать API-подключение: Team API", exact: true }).click();
  await expect(dialog.getByRole("status")).toHaveText("Список моделей ещё не получен");
  await page.keyboard.press("Escape");
  await card.getByRole("button", { name: "Добавить в пул", exact: true }).click();
  await expect(card).toHaveAttribute("data-in-pool", "true");
  await expect(card.getByRole("img", { name: "Не проверено", exact: true })).toBeVisible();
  await expect(card).toHaveAttribute("data-status", "disabled");
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("api-added.png"), animations: "disabled", fullPage: true });
  expect(external).toEqual([]);
});

test("source editing cancels without mutations and restores keyboard focus", async ({ page }) => {
  await page.goto("/admin/pools");
  const card = page.getByRole("article", { name: "Primary API", exact: true });
  const edit = card.getByRole("button", { name: "Редактировать API-подключение: Primary API", exact: true });
  await edit.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("tab", { name: "Настройки", exact: true }).click();
  await dialog.getByRole("textbox", { name: "Имя", exact: true }).fill("Unsaved name");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(edit).toBeFocused();
  await expect(card.locator("h2")).toHaveText("Primary API");
  await fits(page);
});

test("provider pencil opens model switches and saves flags only on that source", async ({ page }, info) => {
  await page.goto("/admin/pools");
  const pencil = (name: string) => page.getByRole("button", { name: `Редактировать API-подключение: ${name}`, exact: true });
  await pencil("Primary API").click();
  const dialog = page.getByRole("dialog", { name: "Редактировать API-подключение", exact: true });
  const models = dialog.getByRole("tab", { name: "Модели", exact: true });
  const gemini = dialog.getByRole("switch", { name: "Разрешить demo-gemini", exact: true });
  const save = dialog.getByRole("button", { name: "Сохранить", exact: true });
  await expect(models).toBeFocused();
  await expect(save).toBeDisabled();
  await gemini.press("Space");
  await expect(gemini).not.toBeChecked();
  await expect(dialog.locator(".owner-member-model-heading > span")).toHaveText("2 / 3");
  await dialog.getByRole("tab", { name: "Настройки", exact: true }).click();
  await models.click();
  await expect(gemini).not.toBeChecked();
  await expect(dialog.getByRole("switch", { name: "Разрешить demo-gpt", exact: true })).toBeChecked();
  await dialog.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(pencil("Primary API")).toBeFocused();
  await pencil("Primary API").click();
  await expect(gemini).toBeChecked();
  await gemini.uncheck();
  await page.screenshot({ path: info.outputPath("provider-model-switches.png"), animations: "disabled" });
  await save.click();
  await expect(dialog).toBeHidden();
  const nav = page.locator(".relay-sidebar");
  if (!await nav.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await nav.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("button", { name: "Источники API", exact: true }).click();
  await pencil("Backup API").click();
  await expect(gemini).toBeChecked();
  await page.keyboard.press("Escape");
  await pencil("Primary API").click();
  await expect(gemini).not.toBeChecked();
  await gemini.check();
  await save.click();
  await pencil("Primary API").click();
  await expect(gemini).toBeChecked();
});

test("large provider catalogs search and scroll without moving the action bar", async ({ page }) => {
  const ids = Array.from({ length: 32 }, (_, i) => `fixture/provider-${String(i).padStart(2, "0")}-${"long-model".repeat(8)}`);
  await page.route("**/src/preview/snapshot.ts", async route => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${await response.text()}\npreviewSnapshot.owner.connections.find(item => item.id === 'demo_provider_1').source.observedCatalog.models = ${JSON.stringify(ids)};` });
  });
  await page.goto("/admin/pools");
  await page.getByRole("button", { name: "Редактировать API-подключение: Primary API", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const panel = dialog.getByRole("tabpanel");
  const footer = await dialog.locator("footer").boundingBox();
  await expect(dialog.getByRole("switch")).toHaveCount(ids.length + 3);
  await dialog.getByRole("switch", { name: `Разрешить ${ids.at(-1)}`, exact: true }).scrollIntoViewIfNeeded();
  expect(await panel.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
  expect(await dialog.locator("footer").boundingBox()).toEqual(footer);
  expect(await panel.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  const search = dialog.getByRole("searchbox", { name: "Найти модель", exact: true });
  await search.fill("provider-31");
  await expect(dialog.getByRole("switch")).toHaveCount(1);
  await expect(dialog.getByRole("switch", { name: `Разрешить ${ids.at(-1)}`, exact: true })).toBeVisible();
  await search.fill("DEMO-CLAUDE");
  await expect(dialog.getByRole("switch")).toHaveCount(1);
  await expect(dialog.getByRole("switch", { name: "Разрешить demo-claude", exact: true })).toBeVisible();
  await search.fill("no-such-model");
  await expect(dialog.getByRole("status")).toHaveText("Модели не найдены");
});
