import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";

import { workspace } from "../support/workspace";
import { envelope } from "../support/usage";

test.beforeEach(async ({ page }) => workspace(page));

function fixtures() {
  const base = { revision: 2, published_at_ms: Date.parse("2026-12-15T09:00:00+03:00"), recipient_count: 12 };
  const rates = { input: "0.016000000000", output: "0.096000000000", cached: "0.001600000000" };
  const draft = { id: crypto.randomUUID(), revision: 1, title: "Обновление каталога", message: "В каталоге появились новые модели.",
    published_at_ms: null, recipient_count: null, draft_at_ms: base.published_at_ms + 3600000 };
  const plan = { ...base, id: crypto.randomUUID(), title: "Price", message: "Price change", pending_plan: { id: crypto.randomUUID(), revision: "4" },
    model_change: { model: "gpt-5.6-luna", action: "price", effective_at_s: base.published_at_ms / 1000 + 90000, protocol: "responses",
      applied: false, rates, terms: { ...rates, short: "0.02" }, previous_terms: { input: "0.005", output: "0.03", cached: "0.0005", short: "0.01" } } };
  const sent = { ...base, id: crypto.randomUUID(), title: "Обновление кабинета", published_at_ms: base.published_at_ms - 7200000,
    message: "Теперь в разделе **Использование** можно открыть детали запроса." };
  return { draft, plan, sent };
}

test("draft actions are reachable at 320px and sending requires the reviewed revision", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 650 });
  const { draft } = fixtures();
  const writes: unknown[] = [];
  await page.route("**/api/hosted/v1/admin/notifications", route => route.fulfill({ json: envelope({
    items: writes.length ? [{ ...draft, published_at_ms: draft.draft_at_ms, recipient_count: 2, revision: 2 }] : [draft],
  }) }));
  await page.route(`**/api/hosted/v1/admin/notifications/${draft.id}`, route => {
    const command = route.request().postDataJSON();
    writes.push(command);
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/notifications");
  const main = page.getByRole("main");
  await main.getByRole("button", { name: "Черновики", exact: true }).click();
  await fits(page);
  const trigger = main.locator(".resource-menu-trigger");
  await trigger.click();
  await page.getByRole("menuitem", { name: "Отправить" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText(draft.message);
  await dialog.getByRole("button", { name: "Отмена" }).click();
  await expect(trigger).toBeFocused();
  await main.locator(".owner-notice-open").click();
  await dialog.getByRole("button", { name: "Отправить" }).click();
  expect(writes).toEqual([]);
  await dialog.getByRole("button", { name: "Подтвердить отправку" }).click();
  await expect(main.getByRole("button", { name: "Отправленные", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(main.getByRole("article")).toContainText("Получателей: 2");
  await fits(page);
  expect(writes).toEqual([{ operation_id: expect.any(String), expected_revision: draft.revision, command: { action: "publish" } }]);
});

test("owner filters the inbox, previews customer pricing and cancels only the reviewed plan", async ({ page }, info) => {
  const { draft, plan, sent } = fixtures();
  const history = { ...plan, id: crypto.randomUUID(), pending_plan: undefined, published_at_ms: plan.published_at_ms - 259200000,
    model_change: { ...plan.model_change, model: "gpt-6.2-astra", applied: true, effective_at_s: plan.published_at_ms / 1000 - 86400,
      rates: { input: "0.005000000000", output: "0.030000000000", cached: "0.000500000000" },
      terms: plan.model_change.previous_terms, previous_terms: plan.model_change.terms } };
  const writes: unknown[] = [];
  await page.route("**/api/hosted/v1/admin/notifications", route => route.fulfill({
    json: envelope({ items: writes.length ? [draft, sent, history] : [draft, plan, sent, history] }),
  }));
  await page.route("**/api/hosted/v1/admin/pools/model-publications", route => {
    const command = route.request().postDataJSON();
    writes.push(command);
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/notifications");
  const main = page.getByRole("main");
  await expect(main.getByRole("article")).toHaveCount(4);
  await fits(page);
  expect(await main.locator(".owner-notice-toolbar .relay-tabs").evaluate(el =>
    el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth)).toBe(true);
  await main.screenshot({ path: info.outputPath("owner-center.png"), animations: "disabled" });
  await main.getByRole("button", { name: "Системные", exact: true }).click();
  await expect(main.getByRole("article")).toHaveCount(2);
  await expect(main.getByRole("article").last().locator(".resource-menu-trigger")).toHaveCount(0);
  await main.getByRole("searchbox").fill("LUNA");
  const row = main.getByRole("article");
  await expect(row).toHaveCount(1);
  await row.locator(".owner-notice-open").click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.locator(".price-change")).toContainText("Чтение кэша");
  await expect(dialog.getByRole("link")).toHaveCount(0);
  await dialog.screenshot({ path: info.outputPath("owner-preview.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await row.locator(".resource-menu-trigger").click();
  await expect(page.getByRole("menuitem", { name: "Удалить" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Изменить цену" })).toBeVisible();
  expect(writes).toHaveLength(0);
  await page.getByRole("menuitem", { name: "Отменить изменение" }).click();
  await dialog.getByRole("button", { name: "Отменить изменение" }).click();
  await expect(main.getByText("Уведомления не найдены")).toBeVisible();
  expect(writes).toEqual([{ operation_id: expect.any(String), model: plan.model_change.model, expected_revision: "4",
    change: { action: "cancel", plan_id: plan.pending_plan.id } }]);
});

test("changing a planned price opens the matching tariff without cancelling anything", async ({ page }) => {
  const { plan } = fixtures();
  const model = plan.model_change.model;
  const posts: unknown[] = [];
  await page.route("**/api/hosted/v1/admin/notifications", route => route.fulfill({ json: envelope({ items: [plan] }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-publications", route => {
    if (route.request().method() === "GET") return route.fulfill({ json: envelope({ earliest_effective_at_s: 1800000000,
      items: [{ model, revision: "4", enabled: true, scope_id: null, rates: plan.model_change.rates, pending: null,
        impact: { workspaces: 1, keys: 1, reserved: 0, holds: 0 } }] }) });
    const command = route.request().postDataJSON();
    posts.push(command);
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.route("**/api/hosted/v1/admin/pools/model-display-order", route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, items: [{ model, publisher: "openai" }],
  }) }));
  await page.goto("/admin/notifications");
  await page.locator(".owner-notice-open").click();
  await page.getByRole("button", { name: "Изменить цену" }).click();
  expect(posts).toEqual([]);
  await expect(page).toHaveURL(`/admin/pools?tab=models&model=${model}`);
  await expect(page.locator(".owner-catalog-detail h2")).toHaveText(model);
  expect(posts).toHaveLength(0);
});

test("duplicate is a draft, corrections retry the same operation, retraction needs confirmation", async ({ page }, info) => {
  const { sent } = fixtures();
  const writes: unknown[] = [];
  await page.route("**/api/hosted/v1/admin/notifications", route => route.fulfill({
    json: envelope({ items: writes.length > 2 ? [] : [sent] }),
  }));
  await page.route(`**/api/hosted/v1/admin/notifications/${sent.id}`, route => {
    const command = route.request().postDataJSON();
    writes.push(command);
    if (writes.length === 1) return route.abort();
    if (command.command.action === "amend") { sent.title = command.command.title; sent.revision++; }
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/notifications");
  const main = page.getByRole("main");
  const menu = main.locator(".resource-menu-trigger");
  await menu.click();
  await page.getByRole("menuitem", { name: "Дублировать" }).click();
  await expect(main.getByLabel("Сообщение", { exact: true })).toHaveValue(sent.message);
  await expect(main.getByRole("button", { name: "Сохранить черновик" })).toBeVisible();
  await main.getByRole("button", { name: "Отмена" }).click();
  await menu.click();
  await page.getByRole("menuitem", { name: "Изменить" }).click();
  await main.getByLabel("Заголовок", { exact: true }).fill("Новое в кабинете");
  await main.getByRole("button", { name: "Предпросмотр" }).click();
  await main.screenshot({ path: info.outputPath("owner-edit.png"), animations: "disabled" });
  await main.getByRole("button", { name: "Обновить у получателей" }).click();
  await expect(main.getByRole("alert")).toBeVisible();
  await main.getByRole("button", { name: "Повторить" }).click();
  await expect(main.getByRole("article", { name: "Новое в кабинете" })).toBeVisible();
  expect(writes[0]).toEqual(writes[1]);
  expect(writes[0]).toMatchObject({ expected_revision: 2, command: { action: "amend", message: sent.message } });
  await menu.click();
  await page.getByRole("menuitem", { name: "Удалить" }).click();
  await expect(page.getByRole("dialog")).toContainText("исчезнет у всех получателей");
  expect(writes).toHaveLength(2);
  await page.getByRole("dialog").getByRole("button", { name: "Удалить" }).click();
  await expect(main.getByText("Уведомлений пока нет")).toBeVisible();
  expect(writes[2]).toMatchObject({ expected_revision: 3, command: { action: "retract" } });
});

async function fits(page: Page) {
  await page.evaluate(() => document.fonts.ready);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  for (const element of await page.locator(".owner-notices-surface :is(input, textarea, select, button)").all()) {
    const bounds = await element.boundingBox();
    expect(bounds!.x).toBeGreaterThanOrEqual(0);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(page.viewportSize()!.width + 1);
  }
}

test("owner formats selected text and reviews a draft without navigation or sending", async ({ page }, testInfo) => {
  const posts: string[] = [];
  page.on("request", request => { if (request.method() === "POST" && new URL(request.url()).pathname.includes("/admin/notifications")) posts.push(request.url()); });
  await page.goto("/admin/notifications");
  const surface = page.getByRole("main");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  const title = surface.getByLabel("Заголовок", { exact: true });
  const message = surface.getByLabel("Сообщение", { exact: true });
  const menu = page.getByRole("menu", { name: "Формат", exact: true });
  const bold = menu.getByRole("menuitem", { name: "Жирный", exact: true });
  const link = menu.getByRole("menuitem", { name: "Ссылка", exact: true });
  const destination = surface.getByRole("combobox", { name: "Раздел кабинета", exact: true });
  const previewButton = surface.getByRole("button", { name: "Предпросмотр", exact: true });
  const preview = surface.getByRole("region", { name: "Предпросмотр", exact: true });
  const text = "15% дешевле для всей группы Claude.\nМодели и тарифы";
  const formatted = "**15%** дешевле для всей группы Claude.\n[Модели и тарифы](/app/models)";
  const select = (word: string) => message.evaluate((el: HTMLTextAreaElement, phrase) => {
    const start = el.value.indexOf(phrase);
    el.focus();
    el.setSelectionRange(start, start + phrase.length);
  }, word);

  await title.fill("Цены на модели Claude снижены");
  await message.fill(text);
  await message.press("Control+Home");
  for (let i = 0; i < 3; i++) await message.press("Shift+ArrowRight");
  await message.click({ button: "right", position: { x: 17, y: 22 } });
  await expect(menu).toBeVisible();
  await expect(bold).toBeFocused();
  expect(await menu.evaluate(el => {
    const { top, left, right, bottom } = el.getBoundingClientRect();
    return top >= 8 && left >= 8 && right <= innerWidth - 8 && bottom <= innerHeight - 8;
  })).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("notification-selection-menu.png") });
  await page.keyboard.press("ArrowDown");
  await expect(link).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(message).toBeFocused();
  await message.press("Shift+F10");
  await expect(bold).toBeFocused();
  await bold.click();
  await expect(message).toHaveValue(text.replace("15%", "**15%**"));
  await expect(message).toBeFocused();
  expect(await message.evaluate((el: HTMLTextAreaElement) => el.value.slice(el.selectionStart, el.selectionEnd))).toBe("15%");
  await message.press("Control+b");
  await expect(message).toHaveValue(text);
  await message.press("Control+b");
  await select("Модели и тарифы");
  await message.press("Control+k");
  await expect(destination).toBeFocused();
  const insert = surface.getByRole("button", { name: "Вставить", exact: true });
  await expect(insert).toBeDisabled();
  await expect(destination.locator("option[value^='/app/']")).toHaveCount(6);
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("notification-link-picker.png"), fullPage: true });
  await destination.selectOption("/app/models");
  await insert.click();
  await expect(message).toHaveValue(formatted);
  await expect(message).toBeFocused();

  await previewButton.click();
  await expect(previewButton).toHaveAttribute("aria-pressed", "true");
  await expect(preview.locator("strong")).toHaveText("15%");
  await expect(preview.locator(".notice-link")).toHaveText("Модели и тарифы");
  await expect(preview.getByRole("link")).toHaveCount(0);
  expect(await preview.locator(".notice-message").textContent()).toBe(text);
  await fits(page);
  await preview.screenshot({ path: testInfo.outputPath("notification-formatted-preview.png") });
  await previewButton.click();
  await expect(preview).toHaveCount(0);
  await expect(message).toHaveValue(formatted);
  await select("Модели и тарифы");
  const format = surface.getByRole("button", { name: "Формат", exact: true });
  await format.click();
  await link.click();
  await expect(destination).toHaveValue("/app/models");
  await surface.getByRole("button", { name: "Убрать ссылку", exact: true }).click();
  await expect(message).toHaveValue(text.replace("15%", "**15%**"));
  await expect(message).toBeFocused();
  expect(posts).toEqual([]);
});

test("notice preview keeps title, HTML and off-site links as text and respects the message limit", async ({ page }) => {
  await page.goto("/admin/notifications");
  const surface = page.getByRole("main");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  const message = surface.getByLabel("Сообщение", { exact: true });
  const text = "<b>Просто текст</b>\n[Внешний адрес](https://example.invalid)\n[Скрипт](javascript:alert(1))";
  await surface.getByLabel("Заголовок", { exact: true }).fill("**Заголовок**");
  await message.fill(text);
  const toggle = surface.getByRole("button", { name: "Предпросмотр", exact: true });
  await toggle.click();
  const preview = surface.getByRole("region", { name: "Предпросмотр", exact: true });
  await expect(preview.getByRole("heading")).toHaveText("**Заголовок**");
  expect(await preview.locator(".notice-message").textContent()).toBe(text);
  await expect(preview.locator("b, a")).toHaveCount(0);
  await toggle.click();

  const atLimit = "X".repeat(3998);
  await message.fill(atLimit);
  await message.press("Control+a");
  await message.press("Control+b");
  await expect(surface.getByRole("alert")).toHaveText("Максимум 4000 символов.");
  await expect(message).toHaveValue(atLimit);
});

test("the context menu preserves native editing with no selection and can copy a selected phrase", async ({ page }) => {
  await page.addInitScript(() => Object.defineProperty(navigator, "clipboard", {
    value: { writeText: (text: string) => { sessionStorage.setItem("clipboard-check", text); return Promise.resolve(); } },
  }));
  await page.goto("/admin/notifications");
  const surface = page.getByRole("main");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  const message = surface.getByLabel("Сообщение", { exact: true });
  const menu = page.getByRole("menu", { name: "Формат", exact: true });
  await message.fill("15% дешевле");
  expect(await message.evaluate(el => el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })))).toBe(true);
  await expect(menu).toHaveCount(0);
  await message.press("Control+a");
  await message.click({ button: "right", position: { x: 17, y: 22 } });
  await menu.getByRole("menuitem", { name: "Копировать", exact: true }).click();
  await expect(menu).toHaveCount(0);
  await expect(message).toBeFocused();
  expect(await page.evaluate(() => sessionStorage.getItem("clipboard-check"))).toBe("15% дешевле");
  await message.dispatchEvent("keydown", { key: "и", code: "KeyB", ctrlKey: true });
  await expect(message).toHaveValue("**15% дешевле**");
});

for (const [locale, heading, create, title, message, showPreview] of [
  ["en", "Notifications", "New notification", "Title", "Message", "Preview"],
  ["zh-CN", "通知", "新建通知", "标题", "消息", "预览"],
] as const) {
  test(`notification controls and long content fit in ${locale}`, async ({ page }, testInfo) => {
    await page.addInitScript(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.goto("/admin/notifications");
    const surface = page.getByRole("main");
    await expect(surface.getByRole("heading", { name: heading, exact: true })).toBeVisible();
    await surface.getByRole("button", { name: create, exact: true }).click();
    await surface.getByLabel(title, { exact: true }).fill("A".repeat(120));
    await surface.getByLabel(message, { exact: true }).fill("Message".repeat(100));
    await fits(page);
    await surface.getByRole("button", { name: showPreview, exact: true }).click();
    await expect(surface.getByRole("region", { name: showPreview, exact: true })).toContainText("Message".repeat(100));
    await fits(page);
    await page.screenshot({ path: testInfo.outputPath(`notifications-${locale}.png`), fullPage: true });
    await page.reload();
    await expect(surface.getByRole("article")).toHaveCount(0);
  });
}
